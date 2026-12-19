//! HTTP listener behind the reverse proxy (`docs/spec/03-protocol.md`, "HTTP"): health check,
//! invitation page and redemption, download and source links.

mod invite;
mod page;

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use axum::Router;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use tokio::net::TcpListener;
use tokio::sync::{Semaphore, oneshot};

use crate::config::IpNet;
use crate::db::Db;
use crate::limits::LoginLimiter;

/// Requests to redeem an invitation accepted per client IP in any minute.
pub(crate) const MAX_REDEEMS_PER_MINUTE: usize = 10;
/// Largest request body: a token, a username and a password fit easily.
const BODY_LIMIT: usize = 16 * 1024;

/// Everything the handlers need.
pub(crate) struct HttpState {
    pub db: Db,
    pub data_dir: PathBuf,
    pub download_url: String,
    pub trusted_proxies: Vec<IpNet>,
    /// What to type in the application: host of `public_url` and the QUIC port.
    pub server_address: String,
    /// Shown with a self-signed certificate.
    pub fingerprint: Option<String>,
    /// Shared with QUIC logins: at most two password hashes at once.
    pub hashing: Arc<Semaphore>,
    pub redeem_limiter: Mutex<LoginLimiter>,
}

impl HttpState {
    fn redeem_limiter(&self) -> MutexGuard<'_, LoginLimiter> {
        self.redeem_limiter
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

fn router(state: Arc<HttpState>) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/invite/{token}", get(invite::page))
        .route("/api/v1/invites/redeem", post(invite::redeem))
        .route("/download", get(download))
        .route("/source", get(source))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .layer(axum::middleware::map_response(security_headers))
        .with_state(state)
}

/// Serves until `shutdown` fires or its sender is dropped.
pub(crate) async fn serve(
    listener: TcpListener,
    state: Arc<HttpState>,
    shutdown: oneshot::Receiver<()>,
) -> std::io::Result<()> {
    axum::serve(
        listener,
        router(state).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async {
        let _ = shutdown.await;
    })
    .await
}

async fn security_headers(mut response: Response) -> Response {
    let headers = response.headers_mut();
    let set = |headers: &mut HeaderMap, name, value: &'static str| {
        headers.insert(name, HeaderValue::from_static(value));
    };
    if let Ok(csp) = HeaderValue::from_str(page::content_security_policy()) {
        headers.insert(header::CONTENT_SECURITY_POLICY, csp);
    }
    set(headers, header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    // Invitation links carry their token: never send them on.
    set(headers, header::REFERRER_POLICY, "no-referrer");
    set(headers, header::X_FRAME_OPTIONS, "DENY");
    set(headers, header::CACHE_CONTROL, "no-store");
    response
}

/// `200` while the database answers, `503` otherwise.
async fn healthz(State(state): State<Arc<HttpState>>) -> StatusCode {
    match state.db.ping().await {
        Ok(()) => StatusCode::OK,
        Err(_) => StatusCode::SERVICE_UNAVAILABLE,
    }
}

/// Redirects to the releases page, `404` when none is configured.
async fn download(State(state): State<Arc<HttpState>>) -> Response {
    if state.download_url.is_empty() {
        StatusCode::NOT_FOUND.into_response()
    } else {
        Redirect::to(&state.download_url).into_response()
    }
}

/// The source code of the running version (AGPL-3.0, section 13): the release's tag when the
/// build set `VOCAL_SOURCE_REF` (release workflow and image), otherwise the repository.
pub(crate) fn source_url() -> String {
    let repository = env!("CARGO_PKG_REPOSITORY");
    match option_env!("VOCAL_SOURCE_REF") {
        Some(reference) if !reference.is_empty() => format!("{repository}/tree/{reference}"),
        _ => repository.to_owned(),
    }
}

async fn source() -> Redirect {
    Redirect::to(&source_url())
}

/// The client's address: the connection's, or from `X-Forwarded-For` when the connection
/// comes from a trusted proxy. The header is read from the right, skipping trusted proxies,
/// so a client cannot choose its own address by adding entries.
pub(crate) fn client_ip(peer: SocketAddr, headers: &HeaderMap, trusted: &[IpNet]) -> IpAddr {
    let is_trusted = |ip: IpAddr| trusted.iter().any(|net| net.contains(ip));
    let peer = peer.ip();
    if !is_trusted(peer) {
        return peer;
    }
    let forwarded = headers
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .filter_map(|entry| entry.trim().parse::<IpAddr>().ok())
        .collect::<Vec<_>>();
    forwarded
        .into_iter()
        .rev()
        .find(|&ip| !is_trusted(ip))
        .unwrap_or(peer)
}

/// What to type in the application: the host of `public_url` with the QUIC port, or the
/// QUIC address itself when `public_url` is empty.
pub(crate) fn server_address(public_url: &str, quic: SocketAddr) -> String {
    let rest = public_url
        .split_once("://")
        .map_or(public_url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = if authority.starts_with('[') {
        authority
            .split_once(']')
            .map_or(authority.to_owned(), |(h, _)| format!("{h}]"))
    } else {
        authority.split(':').next().unwrap_or("").to_owned()
    };
    if host.is_empty() {
        quic.to_string()
    } else {
        format!("{host}:{}", quic.port())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(values: &[&str]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for v in values {
            map.append("x-forwarded-for", HeaderValue::from_str(v).unwrap());
        }
        map
    }

    #[test]
    fn forwarded_for_used_only_from_trusted_proxy() {
        let proxy: SocketAddr = "127.0.0.1:40000".parse().unwrap();
        let outsider: SocketAddr = "198.51.100.7:40000".parse().unwrap();
        let trusted = [IpNet::parse("127.0.0.1").unwrap()];
        let h = headers(&["203.0.113.5"]);
        assert_eq!(
            client_ip(proxy, &h, &trusted),
            "203.0.113.5".parse::<IpAddr>().unwrap()
        );
        assert_eq!(client_ip(outsider, &h, &trusted), outsider.ip());
        assert_eq!(client_ip(proxy, &h, &[]), proxy.ip());
        // A forged first entry is ignored: the proxy appends the real address last.
        let forged = headers(&["192.0.2.1, 203.0.113.5"]);
        assert_eq!(
            client_ip(proxy, &forged, &trusted),
            "203.0.113.5".parse::<IpAddr>().unwrap()
        );
        // No usable header: the proxy itself.
        assert_eq!(
            client_ip(proxy, &headers(&["garbage"]), &trusted),
            proxy.ip()
        );
    }

    #[test]
    fn server_address_uses_the_public_host() {
        let quic: SocketAddr = "0.0.0.0:4433".parse().unwrap();
        assert_eq!(
            server_address("https://vocal.example.org", quic),
            "vocal.example.org:4433"
        );
        assert_eq!(
            server_address("https://vocal.example.org:8443/x", quic),
            "vocal.example.org:4433"
        );
        assert_eq!(
            server_address("https://[2001:db8::1]/", quic),
            "[2001:db8::1]:4433"
        );
        assert_eq!(server_address("", quic), "0.0.0.0:4433");
    }

    #[test]
    fn source_points_at_the_release_or_the_repository() {
        let url = source_url();
        match option_env!("VOCAL_SOURCE_REF") {
            Some(reference) if !reference.is_empty() => assert_eq!(
                url,
                format!("https://github.com/Amileni/vocal/tree/{reference}")
            ),
            _ => assert_eq!(url, "https://github.com/Amileni/vocal"),
        }
    }
}
