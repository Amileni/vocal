//! vocal server: QUIC endpoint, sessions and voice relay.

pub mod accounts;
pub mod auth;
mod config;
pub mod db;
pub mod limits;
mod net;
pub mod perm;
mod rate;
mod relay;
mod router;
mod session;
mod tls;

pub use config::Config;
pub use db::{Db, DbError};
pub use relay::RelayCounters;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use quinn::Endpoint;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tracing::info;

/// Settings that are not in the configuration file.
#[derive(Debug, Clone)]
pub struct ServerOptions {
    /// Time allowed from the first packet to a successful authentication.
    pub auth_timeout: Duration,
}

impl Default for ServerOptions {
    fn default() -> Self {
        Self {
            auth_timeout: Duration::from_secs(10),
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
    accept_task: JoinHandle<()>,
    log_task: JoinHandle<()>,
}

/// Loads or creates the certificate, binds the QUIC endpoint and starts accepting connections.
pub async fn start(config: Config, options: ServerOptions) -> anyhow::Result<ServerHandle> {
    std::fs::create_dir_all(&config.data_dir)
        .with_context(|| format!("cannot create data_dir {}", config.data_dir.display()))?;
    let db = Db::open(&db::path_in(&config.data_dir))
        .with_context(|| format!("cannot open the database in {}", config.data_dir.display()))?;
    // Unknown usernames are checked against this hash; without it they would answer faster.
    tokio::task::spawn_blocking(auth::dummy_hash)
        .await
        .context("cannot prepare the dummy password hash")?
        .context("cannot prepare the dummy password hash")?;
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

    let shared = Arc::new(session::Shared::new(db.clone(), options));
    let accept_task = tokio::spawn(net::accept_loop(endpoint.clone(), shared.clone()));
    let log_task = tokio::spawn(relay::log_relay_times(shared.clone(), RELAY_LOG_PERIOD));
    Ok(ServerHandle {
        endpoint,
        local_addr,
        fingerprint,
        shared,
        db,
        accept_task,
        log_task,
    })
}

impl ServerHandle {
    /// Address the QUIC endpoint is bound to.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// The server database.
    pub fn db(&self) -> &Db {
        &self.db
    }

    /// SHA-256 of the server certificate (DER).
    pub fn cert_fingerprint(&self) -> [u8; 32] {
        self.fingerprint
    }

    /// Relay counters, updated after each datagram; also lets callers wait for one to change.
    pub fn relay_counters(&self) -> watch::Receiver<RelayCounters> {
        self.shared.relay_stats.subscribe()
    }

    /// Closes every connection and waits until the endpoint is idle.
    pub async fn shutdown(self) {
        self.log_task.abort();
        self.endpoint
            .close(session::CLOSE_SHUTDOWN, b"server shutting down");
        self.endpoint.wait_idle().await;
        // The accept loop ends once the endpoint is closed.
        let _ = self.accept_task.await;
    }
}
