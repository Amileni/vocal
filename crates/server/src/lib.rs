//! vocal server: QUIC endpoint, sessions and voice relay.

pub mod accounts;
pub mod auth;
pub mod backup;
mod backups;
pub mod channels;
pub mod chat;
mod config;
pub mod db;
mod devices;
mod events;
mod files;
mod http;
pub mod invites;
pub mod limits;
mod mls;
mod net;
pub mod perm;
mod profiles;
mod rate;
mod relay;
mod router;
mod session;
mod tls;

pub use config::{Config, IpNet};
pub use db::{Db, DbError};
pub use relay::RelayCounters;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use quinn::Endpoint;
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;
use tracing::info;

/// Settings that are not in the configuration file.
#[derive(Debug, Clone)]
pub struct ServerOptions {
    /// Time allowed from the first packet to a successful authentication.
    pub auth_timeout: Duration,
    /// Tests only: pauses each login between reading its permissions and registering.
    #[doc(hidden)]
    pub login_gate: Option<Arc<LoginGate>>,
}

impl Default for ServerOptions {
    fn default() -> Self {
        Self {
            auth_timeout: Duration::from_secs(10),
            login_gate: None,
        }
    }
}

/// Tests only: lets a test run something while a login is paused before registering.
#[doc(hidden)]
#[derive(Debug, Default)]
pub struct LoginGate {
    /// Notified when a login reaches the gate.
    pub reached: tokio::sync::Notify,
    /// The login waits for this.
    pub release: tokio::sync::Notify,
}

/// How often uploads that no message uses are looked for.
const SWEEP_PERIOD: Duration = Duration::from_secs(60 * 60);

/// Erases, every [`SWEEP_PERIOD`], the uploads no message used within 24 hours.
async fn sweep_files(files: Arc<files::FileStore>) {
    let mut ticks = tokio::time::interval(SWEEP_PERIOD);
    ticks.tick().await;
    loop {
        ticks.tick().await;
        if let Err(error) = files.sweep(accounts::now_ms()).await {
            tracing::warn!(%error, "cannot erase unused files");
        }
    }
}

/// How often the relay times are logged.
const RELAY_LOG_PERIOD: Duration = Duration::from_secs(60);

/// A running server.
pub struct ServerHandle {
    endpoint: Endpoint,
    local_addr: SocketAddr,
    fingerprint: [u8; 32],
    shared: Arc<session::Shared>,
    db: Db,
    _lock: channels::DataDirLock,
    http_addr: SocketAddr,
    http_shutdown: oneshot::Sender<()>,
    http_task: JoinHandle<()>,
    accept_task: JoinHandle<()>,
    log_task: JoinHandle<()>,
    sweep_task: JoinHandle<()>,
}

/// Loads or creates the certificate, binds the QUIC endpoint and starts accepting connections.
pub async fn start(config: Config, options: ServerOptions) -> anyhow::Result<ServerHandle> {
    std::fs::create_dir_all(&config.data_dir)
        .with_context(|| format!("cannot create data_dir {}", config.data_dir.display()))?;
    let lock = channels::lock_data_dir(&config.data_dir)?;
    let db = Db::open(&db::path_in(&config.data_dir))
        .with_context(|| format!("cannot open the database in {}", config.data_dir.display()))?;
    // Unknown usernames are checked against this hash; without it they would answer faster.
    tokio::task::spawn_blocking(auth::dummy_hash)
        .await
        .context("cannot prepare the dummy password hash")?
        .context("cannot prepare the dummy password hash")?;
    let base_url = if config.public_url.is_empty() {
        tracing::warn!(
            "public_url is empty: invitation links use http_listen and only work on this machine"
        );
        format!("http://{}", config.http_listen)
    } else {
        config.public_url.trim_end_matches('/').to_owned()
    };
    invites::ensure_first_admin(&db, &config.data_dir, &base_url).await?;
    let cert = tls::load_or_create(&config)?;
    let fingerprint = cert.fingerprint;

    let endpoint = Endpoint::server(net::server_config(cert)?, config.quic_listen)
        .with_context(|| format!("cannot listen on {}", config.quic_listen))?;
    let local_addr = endpoint.local_addr()?;
    info!(
        %local_addr,
        fingerprint = %tls::fingerprint_hex(&fingerprint),
        "vocal-server listening"
    );

    let sender = Arc::new(mls::ServerSender::load_or_create(&config.data_dir)?);
    let files = Arc::new(
        files::FileStore::open(
            db.clone(),
            &config.data_dir,
            config.max_upload_mib,
            config.storage_quota_gib,
            config.max_transfer_mib_per_s,
        )
        .context("cannot prepare the files directory")?,
    );
    files.sweep(accounts::now_ms()).await?;
    let channel_list = db.call(|conn| channels::list(conn)).await?;
    let history_id = db.call(|conn| events::history_id(conn)).await?;
    let shared = Arc::new(session::Shared::new(
        db.clone(),
        base_url,
        channel_list,
        history_id,
        sender,
        files.clone(),
        options,
    ));
    // Permissions may have changed while the server was stopped (`vocal-server channel`).
    shared.propose_removals().await?;

    let http_listener = tokio::net::TcpListener::bind(config.http_listen)
        .await
        .with_context(|| format!("cannot listen on {}", config.http_listen))?;
    let http_addr = http_listener.local_addr()?;
    let http_state = Arc::new(http::HttpState {
        db: db.clone(),
        data_dir: config.data_dir.clone(),
        download_url: config.download_url.clone(),
        trusted_proxies: config.trusted_proxies.clone(),
        server_address: http::server_address(&config.public_url, local_addr),
        fingerprint: config
            .tls_cert
            .is_none()
            .then(|| tls::fingerprint_hex(&fingerprint)),
        hashing: shared.hashing.clone(),
        redeem_limiter: std::sync::Mutex::new(limits::LoginLimiter::with_max(
            http::MAX_REDEEMS_PER_MINUTE,
        )),
    });
    let (http_shutdown, http_stop) = oneshot::channel();
    let http_task = tokio::spawn(async move {
        if let Err(error) = http::serve(http_listener, http_state, http_stop).await {
            tracing::error!(%error, "HTTP listener stopped");
        }
    });
    info!(%http_addr, "HTTP listening");

    let accept_task = tokio::spawn(net::accept_loop(endpoint.clone(), shared.clone()));
    let log_task = tokio::spawn(relay::log_relay_times(shared.clone(), RELAY_LOG_PERIOD));
    let sweep_task = tokio::spawn(sweep_files(files.clone()));
    Ok(ServerHandle {
        endpoint,
        local_addr,
        fingerprint,
        shared,
        db,
        _lock: lock,
        http_addr,
        http_shutdown,
        http_task,
        accept_task,
        log_task,
        sweep_task,
    })
}

impl ServerHandle {
    /// Address the QUIC endpoint is bound to.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Reads channels, permissions, disabled accounts and revoked tokens again: members who
    /// lost access to their channel leave it, sessions that ended are closed, and everyone
    /// gets a new `ServerState`.
    pub async fn reload_permissions(&self) -> Result<(), DbError> {
        self.shared.reload_permissions().await
    }

    /// Address the HTTP listener is bound to.
    pub fn http_addr(&self) -> SocketAddr {
        self.http_addr
    }

    /// The server database.
    pub fn db(&self) -> &Db {
        &self.db
    }

    /// SHA-256 of the server certificate (DER).
    pub fn cert_fingerprint(&self) -> [u8; 32] {
        self.fingerprint
    }

    /// Tests only: erases the uploads no message used within 24 hours of `now_ms`, as the
    /// hourly sweep does. Returns how many files went.
    #[doc(hidden)]
    pub async fn sweep_files(&self, now_ms: i64) -> usize {
        match self.shared.files.sweep(now_ms).await {
            Ok(count) => count,
            Err(error) => {
                tracing::warn!(%error, "cannot erase unused files");
                0
            }
        }
    }

    /// Relay counters, updated after each datagram; also lets callers wait for one to change.
    pub fn relay_counters(&self) -> watch::Receiver<RelayCounters> {
        self.shared.relay_stats.subscribe()
    }

    /// Closes every connection and waits until the endpoint is idle.
    pub async fn shutdown(self) {
        self.log_task.abort();
        self.sweep_task.abort();
        let _ = self.http_shutdown.send(());
        self.endpoint
            .close(session::CLOSE_SHUTDOWN, b"server shutting down");
        self.endpoint.wait_idle().await;
        // The accept loop ends once the endpoint is closed.
        let _ = self.accept_task.await;
        let _ = self.http_task.await;
    }
}
