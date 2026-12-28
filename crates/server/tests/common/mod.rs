//! Test client and server helpers shared by the integration tests.

// Each test file uses a different subset of these helpers.
#![allow(dead_code)]

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use quinn::crypto::rustls::QuicClientConfig;
use quinn::{ClientConfig, Connection, ConnectionError, Endpoint, RecvStream, SendStream};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use tempfile::TempDir;
use tokio::sync::watch;
use vocal_protocol::pb::{client_message, server_message};
use vocal_protocol::{
    ALPN, FrameDecoder, PROTOCOL_VERSION, VoiceHeader, decode_server_voice, encode_client_voice,
    encode_frame, pb,
};
use vocal_server::perm::MEMBER;
use vocal_server::{Config, RelayCounters, ServerHandle, ServerOptions};

pub mod e2e;
pub mod files;

/// Upper bound for any single wait in these tests.
pub const STEP: Duration = Duration::from_secs(5);
/// Password of every test account.
pub const PASSWORD: &str = "correct horse battery";

// ---------------------------------------------------------------- server side

pub fn write_config(dir: &Path) -> PathBuf {
    let path = dir.join("config.toml");
    std::fs::write(
        &path,
        "data_dir = \"data\"\nquic_listen = \"127.0.0.1:0\"\nhttp_listen = \"127.0.0.1:0\"\n",
    )
    .unwrap();
    path
}

pub async fn start_in(dir: &Path, auth_timeout: Duration) -> ServerHandle {
    let config = Config::load(&write_config(dir)).unwrap();
    vocal_server::start(
        config,
        ServerOptions {
            auth_timeout,
            ..ServerOptions::default()
        },
    )
    .await
    .unwrap()
}

pub async fn start_server() -> (TempDir, ServerHandle) {
    let dir = tempfile::tempdir().unwrap();
    let server = start_in(dir.path(), Duration::from_secs(10)).await;
    (dir, server)
}

/// Creates a Member account with [`PASSWORD`]; returns its user id.
pub async fn create_user(server: &ServerHandle, username: &str) -> u64 {
    vocal_server::accounts::create_user(server.db(), username, PASSWORD, &[MEMBER])
        .await
        .unwrap()
}

/// Sets a channel override for a permission group.
pub async fn set_channel_override(
    server: &ServerHandle,
    channel: u64,
    group: u64,
    allow: u32,
    deny: u32,
) {
    server
        .db()
        .call(move |conn| {
            conn.execute(
                "INSERT OR REPLACE INTO channel_overrides (channel_id, group_id, allow, deny)
                 VALUES (?1, ?2, ?3, ?4)",
                [
                    i64::try_from(channel).unwrap(),
                    i64::try_from(group).unwrap(),
                    i64::from(allow),
                    i64::from(deny),
                ],
            )?;
            Ok(())
        })
        .await
        .unwrap();
}

/// Adds a user to a permission group.
pub async fn add_to_group(server: &ServerHandle, user_id: u64, group: u64) {
    server
        .db()
        .call(move |conn| {
            conn.execute(
                "INSERT INTO user_groups (user_id, group_id) VALUES (?1, ?2)",
                [
                    i64::try_from(user_id).unwrap(),
                    i64::try_from(group).unwrap(),
                ],
            )?;
            Ok(())
        })
        .await
        .unwrap();
}

/// A permission group with no permission of its own, for per-channel overrides.
pub async fn new_permission_group(server: &ServerHandle, name: &str) -> u64 {
    let name = name.to_owned();
    server
        .db()
        .call(move |conn| {
            conn.execute(
                "INSERT INTO groups (name, position, permissions) VALUES (?1, 10, 0)",
                [name],
            )?;
            Ok(u64::try_from(conn.last_insert_rowid()).unwrap())
        })
        .await
        .unwrap()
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

pub fn client_endpoint(server: &ServerHandle) -> Endpoint {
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

pub async fn connect(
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

pub struct Control {
    pub send: SendStream,
    recv: RecvStream,
    decoder: FrameDecoder,
}

impl Control {
    pub async fn open(conn: &Connection) -> Self {
        let (mut send, recv) = conn.open_bi().await.unwrap();
        send.write_all(&[0x01]).await.unwrap();
        Self {
            send,
            recv,
            decoder: FrameDecoder::new(),
        }
    }

    pub async fn send(&mut self, request_id: u64, body: client_message::Body) {
        let mut out = Vec::new();
        let msg = pb::ClientMessage {
            request_id,
            body: Some(body),
        };
        encode_frame(&msg, &mut out).unwrap();
        self.send.write_all(&out).await.unwrap();
    }

    /// Next server message, or `None` once the stream or the connection is closed.
    pub async fn recv(&mut self) -> Option<pb::ServerMessage> {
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

    pub async fn hello(&mut self, version: u32) {
        self.send(
            1,
            client_message::Body::Hello(pb::Hello {
                protocol_version: version,
                client_version: "test".to_owned(),
            }),
        )
        .await;
    }

    pub async fn password_auth(&mut self, username: &str, password: &str) {
        self.send(
            2,
            client_message::Body::PasswordAuth(pb::PasswordAuth {
                username: username.to_owned(),
                password: password.to_owned(),
                device_name: "test".to_owned(),
            }),
        )
        .await;
    }

    pub async fn token_auth(&mut self, token: &[u8]) {
        self.send(
            2,
            client_message::Body::TokenAuth(pb::TokenAuth {
                token: token.to_vec(),
            }),
        )
        .await;
    }

    /// Sends `Hello` and returns `HelloOk`.
    pub async fn hello_ok(&mut self) -> pb::HelloOk {
        self.hello(PROTOCOL_VERSION).await;
        match self.recv().await.and_then(|m| m.body) {
            Some(server_message::Body::HelloOk(ok)) => ok,
            other => panic!("expected HelloOk, got {other:?}"),
        }
    }

    /// `Hello` then a password authentication; returns the reply to the authentication.
    pub async fn hello_and_login(&mut self, username: &str, password: &str) -> pb::ServerMessage {
        self.hello(PROTOCOL_VERSION).await;
        self.recv().await.unwrap();
        self.password_auth(username, password).await;
        self.recv().await.expect("no reply to the authentication")
    }
}

pub async fn assert_closed_by_server(conn: &Connection) {
    let reason = tokio::time::timeout(STEP, conn.closed())
        .await
        .expect("the server did not close the connection");
    assert!(
        matches!(reason, ConnectionError::ApplicationClosed(_)),
        "unexpected close reason: {reason:?}"
    );
}

pub fn expect_error(msg: Option<pb::ServerMessage>, request_id: u64, code: pb::ErrorCode) {
    let msg = msg.expect("expected an error message");
    assert_eq!(msg.request_id, request_id);
    match msg.body {
        Some(server_message::Body::Error(e)) => assert_eq!(e.code(), code),
        other => panic!("expected Error, got {other:?}"),
    }
}

/// An authenticated client: control stream plus datagrams.
pub struct Client {
    pub conn: Connection,
    pub control: Control,
    pub session_id: u32,
    pub user_id: u64,
    /// Session token from `AuthOk` (password logins only).
    pub token: Vec<u8>,
    /// `AuthOk.mls_external_sender`.
    pub external_sender: Vec<u8>,
    next_request_id: u64,
    events: VecDeque<pb::ServerMessage>,
}

impl Client {
    /// Creates the account `username`, then logs in with its password.
    pub async fn login(endpoint: &Endpoint, server: &ServerHandle, username: &str) -> Client {
        create_user(server, username).await;
        Client::login_existing(endpoint, server, username).await
    }

    /// Connects, sends `Hello` and `PasswordAuth`, and consumes the initial `ServerState`.
    pub async fn login_existing(
        endpoint: &Endpoint,
        server: &ServerHandle,
        username: &str,
    ) -> Client {
        let conn = connect(endpoint, server).await.unwrap();
        let mut control = Control::open(&conn).await;
        let msg = control.hello_and_login(username, PASSWORD).await;
        let Some(server_message::Body::AuthOk(auth_ok)) = msg.body else {
            panic!("expected AuthOk, got {msg:?}");
        };
        let msg = control.recv().await.unwrap();
        assert!(matches!(
            msg.body,
            Some(server_message::Body::ServerState(_))
        ));
        Client {
            conn,
            control,
            session_id: auth_ok.session_id,
            user_id: auth_ok.user_id,
            token: auth_ok.token,
            external_sender: auth_ok.mls_external_sender,
            next_request_id: 100,
            events: VecDeque::new(),
        }
    }

    /// Sends a request and returns the matching reply; server events met meanwhile are kept.
    pub async fn request(&mut self, body: client_message::Body) -> server_message::Body {
        self.next_request_id += 1;
        let request_id = self.next_request_id;
        self.control.send(request_id, body).await;
        loop {
            let msg = self.control.recv().await.expect("connection closed");
            if msg.request_id == request_id {
                return msg.body.expect("empty reply");
            }
            assert_eq!(msg.request_id, 0, "reply to another request: {msg:?}");
            self.events.push_back(msg);
        }
    }

    /// Next server event (`request_id = 0`).
    pub async fn next_event(&mut self) -> pb::ServerMessage {
        if let Some(event) = self.events.pop_front() {
            return event;
        }
        let msg = self.control.recv().await.expect("connection closed");
        assert_eq!(msg.request_id, 0, "unexpected reply: {msg:?}");
        msg
    }

    /// Waits for the `VoiceState` of `session_id` that satisfies `pred`.
    pub async fn wait_voice_state(
        &mut self,
        session_id: u32,
        pred: impl Fn(&pb::VoiceState) -> bool,
    ) -> pb::VoiceState {
        loop {
            if let Some(server_message::Body::VoiceState(state)) = self.next_event().await.body
                && state.session_id == session_id
                && pred(&state)
            {
                return state;
            }
        }
    }

    pub async fn join(&mut self, channel_id: u64) {
        let reply = self
            .request(client_message::Body::JoinVoice(pb::JoinVoice {
                channel_id,
            }))
            .await;
        assert_eq!(reply, server_message::Body::Ok(pb::Ok {}));
    }

    pub async fn set_voice_state(&mut self, muted: bool, deafened: bool) {
        let reply = self
            .request(client_message::Body::SetVoiceState(pb::SetVoiceState {
                muted,
                deafened,
            }))
            .await;
        assert_eq!(reply, server_message::Body::Ok(pb::Ok {}));
    }

    /// Sends one voice datagram with sequence number `seq`.
    pub fn send_voice(&self, seq: u16, payload: &[u8]) {
        let header = VoiceHeader {
            flags: 0,
            seq,
            timestamp: u32::from(seq) * 480,
        };
        let mut out = Vec::new();
        encode_client_voice(header, payload, &mut out).unwrap();
        self.conn.send_datagram(Bytes::from(out)).unwrap();
    }

    /// Next relayed voice datagram, raw.
    pub async fn recv_datagram(&self) -> Bytes {
        tokio::time::timeout(STEP, self.conn.read_datagram())
            .await
            .expect("timed out waiting for a voice datagram")
            .unwrap()
    }

    /// Next relayed voice datagram: header, speaker and payload.
    pub async fn recv_voice(&self) -> (VoiceHeader, u32, Vec<u8>) {
        let datagram = self.recv_datagram().await;
        let (header, speaker, payload) = decode_server_voice(&datagram).unwrap();
        (header, speaker, payload.to_vec())
    }
}

/// Waits until the server's relay counters satisfy `pred`.
pub async fn wait_counters(
    counters: &mut watch::Receiver<RelayCounters>,
    pred: impl FnMut(&RelayCounters) -> bool,
) {
    tokio::time::timeout(STEP, counters.wait_for(pred))
        .await
        .expect("timed out waiting for the relay counters")
        .unwrap();
}
