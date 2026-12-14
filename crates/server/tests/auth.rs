//! Connection and development authentication against a real server on 127.0.0.1.

// `clippy.toml` allows these in `#[test]` functions only; the helpers below are test code too.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use quinn::crypto::rustls::QuicClientConfig;
use quinn::{ClientConfig, Connection, ConnectionError, Endpoint, RecvStream, SendStream};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use tempfile::TempDir;
use vocal_protocol::pb::{client_message, server_message};
use vocal_protocol::{ALPN, FrameDecoder, PROTOCOL_VERSION, encode_frame, pb};
use vocal_server::{Config, ServerHandle, ServerOptions};

/// Upper bound for any single wait in these tests.
const STEP: Duration = Duration::from_secs(5);
const DEV_KEY: &str = "test-dev-key";

// ---------------------------------------------------------------- server side

fn write_config(dir: &Path, dev_key: &str) -> PathBuf {
    let path = dir.join("config.toml");
    std::fs::write(
        &path,
        format!("data_dir = \"data\"\nquic_listen = \"127.0.0.1:0\"\ndev_key = \"{dev_key}\"\n"),
    )
    .unwrap();
    path
}

async fn start_in(dir: &Path, dev_key: &str, auth_timeout: Duration) -> ServerHandle {
    let config = Config::load(&write_config(dir, dev_key)).unwrap();
    vocal_server::start(config, ServerOptions { auth_timeout })
        .await
        .unwrap()
}

async fn start_server(dev_key: &str) -> (TempDir, ServerHandle) {
    let dir = tempfile::tempdir().unwrap();
    let server = start_in(dir.path(), dev_key, Duration::from_secs(10)).await;
    (dir, server)
}

// ---------------------------------------------------------------- client side

/// Trusts exactly one certificate, identified by its SHA-256 fingerprint.
#[derive(Debug)]
struct PinnedFingerprint {
    expected: [u8; 32],
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for PinnedFingerprint {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, end_entity);
        if digest.as_ref() == self.expected {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General("fingerprint mismatch".into()))
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("TLS 1.2 is not used".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

fn client_endpoint(server: &ServerHandle) -> Endpoint {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut tls = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(PinnedFingerprint {
            expected: server.cert_fingerprint(),
            provider,
        }))
        .with_no_client_auth();
    tls.alpn_protocols = vec![ALPN.to_vec()];

    let mut endpoint = Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();
    endpoint.set_default_client_config(ClientConfig::new(Arc::new(
        QuicClientConfig::try_from(tls).unwrap(),
    )));
    endpoint
}

async fn connect(
    endpoint: &Endpoint,
    server: &ServerHandle,
) -> Result<Connection, ConnectionError> {
    tokio::time::timeout(
        STEP,
        endpoint.connect(server.local_addr(), "localhost").unwrap(),
    )
    .await
    .expect("connection attempt timed out")
}

struct Control {
    send: SendStream,
    recv: RecvStream,
    decoder: FrameDecoder,
}

impl Control {
    async fn open(conn: &Connection) -> Self {
        let (mut send, recv) = conn.open_bi().await.unwrap();
        send.write_all(&[0x01]).await.unwrap();
        Self {
            send,
            recv,
            decoder: FrameDecoder::new(),
        }
    }

    async fn send(&mut self, request_id: u64, body: client_message::Body) {
        let mut out = Vec::new();
        let msg = pb::ClientMessage {
            request_id,
            body: Some(body),
        };
        encode_frame(&msg, &mut out).unwrap();
        self.send.write_all(&out).await.unwrap();
    }

    /// Next server message, or `None` once the stream or the connection is closed.
    async fn recv(&mut self) -> Option<pb::ServerMessage> {
        let read = async {
            let mut buf = [0u8; 4096];
            loop {
                if let Some(msg) = self.decoder.next::<pb::ServerMessage>().unwrap() {
                    return Some(msg);
                }
                match self.recv.read(&mut buf).await {
                    Ok(Some(n)) => self.decoder.push(&buf[..n]),
                    Ok(None) | Err(_) => return None,
                }
            }
        };
        tokio::time::timeout(STEP, read)
            .await
            .expect("timed out waiting for a server message")
    }

    async fn hello(&mut self, version: u32) {
        self.send(
            1,
            client_message::Body::Hello(pb::Hello {
                protocol_version: version,
                client_version: "test".to_owned(),
            }),
        )
        .await;
    }

    async fn dev_auth(&mut self, key: &str, name: &str) {
        self.send(
            2,
            client_message::Body::DevAuth(pb::DevAuth {
                dev_key: key.to_owned(),
                display_name: name.to_owned(),
            }),
        )
        .await;
    }
}

async fn assert_closed_by_server(conn: &Connection) {
    let reason = tokio::time::timeout(STEP, conn.closed())
        .await
        .expect("the server did not close the connection");
    assert!(
        matches!(reason, ConnectionError::ApplicationClosed(_)),
        "unexpected close reason: {reason:?}"
    );
}

fn expect_error(msg: Option<pb::ServerMessage>, request_id: u64, code: pb::ErrorCode) {
    let msg = msg.expect("expected an error message");
    assert_eq!(msg.request_id, request_id);
    match msg.body {
        Some(server_message::Body::Error(e)) => assert_eq!(e.code(), code),
        other => panic!("expected Error, got {other:?}"),
    }
}

// ---------------------------------------------------------------- tests

#[tokio::test]
async fn dev_auth_succeeds() {
    let (_dir, server) = start_server(DEV_KEY).await;
    let endpoint = client_endpoint(&server);
    let conn = connect(&endpoint, &server).await.unwrap();
    let mut control = Control::open(&conn).await;

    control.hello(PROTOCOL_VERSION).await;
    let msg = control.recv().await.unwrap();
    assert_eq!(msg.request_id, 1);
    let Some(server_message::Body::HelloOk(hello_ok)) = msg.body else {
        panic!("expected HelloOk, got {msg:?}");
    };
    assert_eq!(hello_ok.protocol_version, PROTOCOL_VERSION);

    control.dev_auth(DEV_KEY, "Alice").await;
    let msg = control.recv().await.unwrap();
    assert_eq!(msg.request_id, 2);
    let Some(server_message::Body::AuthOk(auth_ok)) = msg.body else {
        panic!("expected AuthOk, got {msg:?}");
    };
    assert_ne!(auth_ok.session_id, 0);
    assert_eq!(auth_ok.user_id, u64::from(auth_ok.session_id));

    let msg = control.recv().await.unwrap();
    assert_eq!(msg.request_id, 0);
    let Some(server_message::Body::ServerState(state)) = msg.body else {
        panic!("expected ServerState, got {msg:?}");
    };
    let channels: Vec<_> = state
        .channels
        .iter()
        .map(|c| (c.id, c.parent_id, c.name.as_str(), c.profile()))
        .collect();
    assert_eq!(
        channels,
        [
            (1, 0, "Voice", pb::AudioProfile::Voice),
            (2, 0, "LowLatency", pb::AudioProfile::LowLatency),
            (3, 0, "Eco", pb::AudioProfile::Eco),
            (4, 0, "Music", pb::AudioProfile::Music),
            (5, 0, "Lossy", pb::AudioProfile::Lossy),
        ]
    );
    let me = state
        .members
        .iter()
        .find(|m| m.session_id == auth_ok.session_id)
        .expect("the new session is listed");
    assert_eq!(me.display_name, "Alice");
    assert_eq!(me.channel_id, 0);
    assert!(me.connected);

    control
        .send(
            3,
            client_message::Body::Ping(pb::Ping { client_time_ms: 42 }),
        )
        .await;
    let msg = control.recv().await.unwrap();
    assert_eq!(msg.request_id, 3);
    assert_eq!(
        msg.body,
        Some(server_message::Body::Pong(pb::Pong { client_time_ms: 42 }))
    );

    server.shutdown().await;
}

#[tokio::test]
async fn wrong_or_empty_dev_key_is_rejected() {
    // Wrong key.
    let (_dir, server) = start_server(DEV_KEY).await;
    let endpoint = client_endpoint(&server);
    let conn = connect(&endpoint, &server).await.unwrap();
    let mut control = Control::open(&conn).await;
    control.hello(PROTOCOL_VERSION).await;
    control.recv().await.unwrap();
    control.dev_auth("wrong-key", "Mallory").await;
    expect_error(control.recv().await, 2, pb::ErrorCode::AuthFailed);
    assert_closed_by_server(&conn).await;
    server.shutdown().await;

    // Empty key on the server: development authentication is disabled.
    let (_dir, server) = start_server("").await;
    let endpoint = client_endpoint(&server);
    let conn = connect(&endpoint, &server).await.unwrap();
    let mut control = Control::open(&conn).await;
    control.hello(PROTOCOL_VERSION).await;
    control.recv().await.unwrap();
    control.dev_auth("", "Mallory").await;
    expect_error(control.recv().await, 2, pb::ErrorCode::AuthFailed);
    assert_closed_by_server(&conn).await;
    server.shutdown().await;
}

#[tokio::test]
async fn wrong_protocol_version() {
    let (_dir, server) = start_server(DEV_KEY).await;
    let endpoint = client_endpoint(&server);
    let conn = connect(&endpoint, &server).await.unwrap();
    let mut control = Control::open(&conn).await;

    control.hello(PROTOCOL_VERSION + 1).await;
    expect_error(control.recv().await, 1, pb::ErrorCode::UnsupportedVersion);
    assert_closed_by_server(&conn).await;
    server.shutdown().await;
}

#[tokio::test]
async fn message_before_hello_closes_connection() {
    let (_dir, server) = start_server(DEV_KEY).await;
    let endpoint = client_endpoint(&server);
    let conn = connect(&endpoint, &server).await.unwrap();
    let mut control = Control::open(&conn).await;

    control
        .send(
            1,
            client_message::Body::Ping(pb::Ping { client_time_ms: 1 }),
        )
        .await;
    assert_closed_by_server(&conn).await;
    server.shutdown().await;
}

#[tokio::test]
async fn dev_auth_before_hello_closes_connection() {
    let (_dir, server) = start_server(DEV_KEY).await;
    let endpoint = client_endpoint(&server);
    let conn = connect(&endpoint, &server).await.unwrap();
    let mut control = Control::open(&conn).await;

    control.dev_auth(DEV_KEY, "Alice").await;
    assert_closed_by_server(&conn).await;
    server.shutdown().await;
}

#[tokio::test]
async fn silent_connection_is_closed() {
    let dir = tempfile::tempdir().unwrap();
    let server = start_in(dir.path(), DEV_KEY, Duration::from_millis(200)).await;
    let endpoint = client_endpoint(&server);
    let conn = connect(&endpoint, &server).await.unwrap();

    assert_closed_by_server(&conn).await;
    server.shutdown().await;
}

#[tokio::test]
async fn twenty_first_unauthenticated_connection_is_refused() {
    let (_dir, server) = start_server(DEV_KEY).await;
    let endpoint = client_endpoint(&server);

    let mut held = Vec::new();
    for _ in 0..20 {
        held.push(connect(&endpoint, &server).await.unwrap());
    }
    assert!(connect(&endpoint, &server).await.is_err());

    // An authenticated session frees its slot.
    let mut control = Control::open(&held[0]).await;
    control.hello(PROTOCOL_VERSION).await;
    control.recv().await.unwrap();
    control.dev_auth(DEV_KEY, "Alice").await;
    control.recv().await.unwrap();
    assert!(connect(&endpoint, &server).await.is_ok());

    server.shutdown().await;
}

#[tokio::test]
async fn self_signed_cert_is_reused() {
    let dir = tempfile::tempdir().unwrap();
    let first = start_in(dir.path(), DEV_KEY, Duration::from_secs(10)).await;
    let fingerprint = first.cert_fingerprint();
    first.shutdown().await;

    let second = start_in(dir.path(), DEV_KEY, Duration::from_secs(10)).await;
    assert_eq!(second.cert_fingerprint(), fingerprint);

    // The pinned fingerprint is accepted by a client.
    let endpoint = client_endpoint(&second);
    connect(&endpoint, &second).await.unwrap();
    second.shutdown().await;
}
