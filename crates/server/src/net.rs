//! QUIC endpoint configuration and connection intake.

use std::sync::Arc;
use std::time::Duration;

use quinn::crypto::rustls::QuicServerConfig;
use quinn::{Endpoint, TransportConfig, VarInt};
use tracing::debug;
use vocal_protocol::ALPN;

use crate::session::{self, Shared};
use crate::tls::ServerCert;

const KEEP_ALIVE: Duration = Duration::from_secs(5);
const IDLE_TIMEOUT: Duration = Duration::from_secs(15);
/// Voice datagrams waiting to be sent; the oldest are dropped first (`03-protocol.md`).
const DATAGRAM_SEND_BUFFER: usize = 16 * 1024;
/// Voice datagrams received but not yet read by the relay.
const DATAGRAM_RECEIVE_BUFFER: usize = 64 * 1024;
/// Control stream plus later file streams (phase 3).
const MAX_BIDI_STREAMS: u32 = 16;

pub(crate) fn server_config(cert: ServerCert) -> anyhow::Result<quinn::ServerConfig> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut tls = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_single_cert(cert.chain, cert.key)?;
    tls.alpn_protocols = vec![ALPN.to_vec()];

    let mut transport = TransportConfig::default();
    transport
        .keep_alive_interval(Some(KEEP_ALIVE))
        .max_idle_timeout(Some(IDLE_TIMEOUT.try_into()?))
        .max_concurrent_bidi_streams(VarInt::from_u32(MAX_BIDI_STREAMS))
        .max_concurrent_uni_streams(VarInt::from_u32(0))
        .datagram_send_buffer_size(DATAGRAM_SEND_BUFFER)
        .datagram_receive_buffer_size(Some(DATAGRAM_RECEIVE_BUFFER));

    let mut config = quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls)?));
    config.transport_config(Arc::new(transport));
    Ok(config)
}

/// Accepts connections until the endpoint is closed. Each one gets its own task, and holds an
/// unauthenticated slot until it authenticates or ends.
pub(crate) async fn accept_loop(endpoint: Endpoint, shared: Arc<Shared>) {
    while let Some(incoming) = endpoint.accept().await {
        let Ok(slot) = shared.unauthenticated.clone().try_acquire_owned() else {
            debug!(remote = %incoming.remote_address(), "refused: too many unauthenticated connections");
            incoming.refuse();
            continue;
        };
        tokio::spawn(session::run(incoming, slot, shared.clone()));
    }
}
