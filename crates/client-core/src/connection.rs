//! QUIC connection, handshake, requests and reconnection (`docs/spec/03-protocol.md`).

use std::collections::BTreeSet;
use std::collections::HashMap;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use quinn::crypto::rustls::QuicClientConfig;
use quinn::{
    Connection, ConnectionError, Endpoint, RecvStream, SendStream, TransportConfig, VarInt,
};
use tokio::sync::{Semaphore, SemaphorePermit, mpsc, oneshot};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};
use vocal_protocol::pb::client_message::Body as Out;
use vocal_protocol::pb::server_message::Body as In;
use vocal_protocol::{
    ALPN, FrameDecoder, PROTOCOL_VERSION, VoiceHeader, decode_server_voice, encode_client_voice,
    encode_frame, pb,
};

use crate::chat::{Chat, ChatOptions, Inbox, Push};
use crate::files;
use crate::identity::LoginPassword;
use crate::profiles::ProfileSupport;
use crate::trust::Verifier;
use crate::{ClientError, ClientEvent, ServerTrust};

/// How to authenticate.
#[derive(Clone, PartialEq, Eq)]
pub enum Credentials {
    /// Username and password; the server answers with a session token
    /// ([`ClientEvent::TokenIssued`]), used for every reconnection afterwards.
    Password {
        username: String,
        password: String,
        device_name: String,
    },
    /// A session token from an earlier password login.
    Token(Vec<u8>),
}

/// Never prints the password or the token.
impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Credentials::Password {
                username,
                device_name,
                ..
            } => f
                .debug_struct("Password")
                .field("username", username)
                .field("device_name", device_name)
                .finish_non_exhaustive(),
            Credentials::Token(_) => f.write_str("Token(..)"),
        }
    }
}

/// Where to connect and how to authenticate.
#[derive(Debug, Clone)]
pub struct ConnectOptions {
    /// `host:port`, e.g. `vocal.example.org:4433` or `[2001:db8::1]:4433`.
    pub server: String,
    pub trust: ServerTrust,
    pub credentials: Credentials,
    /// The encrypted chat; `None` connects for voice only and the chat methods answer
    /// [`ClientError::ChatDisabled`].
    pub chat: Option<ChatOptions>,
}

const CONTROL_STREAM: u8 = 0x01;
const KEEP_ALIVE: Duration = Duration::from_secs(5);
/// 15 s, in milliseconds.
const IDLE_TIMEOUT_MS: u32 = 15_000;
/// QUIC handshake, then the whole `Hello` / authentication / `ServerState` exchange.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const REPLY_TIMEOUT: Duration = Duration::from_secs(10);
/// Events waiting for the application. Control events wait for room; voice is dropped.
const EVENT_QUEUE: usize = 1024;
const DATAGRAM_SEND_BUFFER: usize = 16 * 1024;
const DATAGRAM_RECEIVE_BUFFER: usize = 64 * 1024;
const CLOSE_WAIT: Duration = Duration::from_secs(1);

const CLOSE_NORMAL: VarInt = VarInt::from_u32(0);
const CLOSE_PROTOCOL_ERROR: VarInt = VarInt::from_u32(1);
const CLOSE_AUTH_FAILED: VarInt = VarInt::from_u32(2);
const CLOSE_UNSUPPORTED_VERSION: VarInt = VarInt::from_u32(4);
const CLOSE_KICKED: VarInt = VarInt::from_u32(7);

/// The voice channel to rejoin after a reconnection.
type CurrentChannel = Arc<Mutex<Option<u64>>>;

const BACKOFF: [Duration; 5] = [
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
];
const BACKOFF_MAX: Duration = Duration::from_secs(10);
const BACKOFF_JITTER: f64 = 0.2;

/// Delay before reconnection attempt `attempt` (0-based): 0.5, 1, 2, 4, 8 s, then 10 s,
/// scaled by `1 + 0.2 × jitter`, `jitter` in `[-1, 1]`.
pub fn backoff(attempt: usize, jitter: f64) -> Duration {
    let base = BACKOFF.get(attempt).copied().unwrap_or(BACKOFF_MAX);
    base.mul_f64(1.0 + BACKOFF_JITTER * jitter.clamp(-1.0, 1.0))
}

/// Uniform in `[-1, 1]`; 0 if the system generator fails.
fn random_jitter() -> f64 {
    let mut bytes = [0u8; 4];
    if aws_lc_rs::rand::fill(&mut bytes).is_err() {
        return 0.0;
    }
    f64::from(u32::from_le_bytes(bytes)) / f64::from(u32::MAX) * 2.0 - 1.0
}

/// Host part of `host:port`, without the brackets of an IPv6 address.
pub fn server_host(server: &str) -> Option<&str> {
    let (host, port) = server.rsplit_once(':')?;
    port.parse::<u16>().ok()?;
    let host = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    (!host.is_empty()).then_some(host)
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn transport() -> TransportConfig {
    let mut transport = TransportConfig::default();
    transport
        .keep_alive_interval(Some(KEEP_ALIVE))
        .max_idle_timeout(Some(VarInt::from_u32(IDLE_TIMEOUT_MS).into()))
        .datagram_send_buffer_size(DATAGRAM_SEND_BUFFER)
        .datagram_receive_buffer_size(Some(DATAGRAM_RECEIVE_BUFFER));
    transport
}

/// How a closed connection translates for the client.
fn from_close(reason: &ConnectionError) -> ClientError {
    match reason {
        ConnectionError::ApplicationClosed(close) if close.error_code == CLOSE_AUTH_FAILED => {
            ClientError::AuthFailed(String::from_utf8_lossy(&close.reason).into_owned())
        }
        ConnectionError::ApplicationClosed(close) if close.error_code == CLOSE_KICKED => {
            ClientError::Kicked(String::from_utf8_lossy(&close.reason).into_owned())
        }
        ConnectionError::ApplicationClosed(close)
            if close.error_code == CLOSE_UNSUPPORTED_VERSION =>
        {
            ClientError::UnsupportedVersion
        }
        other => ClientError::Connection(other.clone()),
    }
}

pub(crate) fn server_error(error: pb::Error) -> ClientError {
    match error.code() {
        pb::ErrorCode::AuthFailed => ClientError::AuthFailed(error.message),
        pb::ErrorCode::UnsupportedVersion => ClientError::UnsupportedVersion,
        code => ClientError::Server {
            code,
            message: error.message,
        },
    }
}

pub(crate) fn expect_ok(reply: In) -> Result<(), ClientError> {
    match reply {
        In::Ok(_) => Ok(()),
        In::Error(error) => Err(server_error(error)),
        _ => Err(ClientError::Unexpected("expected Ok or Error")),
    }
}

// ---------------------------------------------------------------- handshake

/// The control stream during the handshake.
struct Control {
    send: SendStream,
    recv: RecvStream,
    decoder: FrameDecoder,
}

impl Control {
    async fn open(conn: &Connection) -> Result<Self, ClientError> {
        let (mut send, recv) = conn.open_bi().await?;
        send.write_all(&[CONTROL_STREAM]).await?;
        Ok(Self {
            send,
            recv,
            decoder: FrameDecoder::new(),
        })
    }

    async fn send(&mut self, request_id: u64, body: Out) -> Result<(), ClientError> {
        let mut frame = Vec::new();
        encode_frame(
            &pb::ClientMessage {
                request_id,
                body: Some(body),
            },
            &mut frame,
        )?;
        self.send.write_all(&frame).await?;
        Ok(())
    }

    async fn recv(&mut self) -> Result<In, ClientError> {
        let mut buf = [0u8; 4096];
        loop {
            if let Some(msg) = self.decoder.next::<pb::ServerMessage>()? {
                return msg.body.ok_or(ClientError::Unexpected("empty message"));
            }
            match self.recv.read(&mut buf).await {
                Ok(Some(n)) => self.decoder.push(buf.get(..n).unwrap_or_default()),
                Ok(None) => return Err(ClientError::ConnectionLost),
                Err(quinn::ReadError::ConnectionLost(reason)) => return Err(from_close(&reason)),
                Err(e) => return Err(e.into()),
            }
        }
    }
}

/// What the handshake brings back.
struct Handshake {
    control: Control,
    session_id: u32,
    user_id: u64,
    history_id: Vec<u8>,
    external_sender: Vec<u8>,
    /// Set after a password login.
    token: Option<Vec<u8>>,
    permissions: u32,
    state: pb::ServerState,
}

/// `Hello`, `PasswordAuth` or `TokenAuth`, then the `ServerState` snapshot.
async fn handshake(conn: &Connection, credentials: &Credentials) -> Result<Handshake, ClientError> {
    let mut control = Control::open(conn).await?;
    control
        .send(
            1,
            Out::Hello(pb::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_version: env!("CARGO_PKG_VERSION").to_owned(),
            }),
        )
        .await?;
    let history_id = match control.recv().await? {
        In::HelloOk(ok) => ok.history_id,
        In::Error(error) => return Err(server_error(error)),
        _ => return Err(ClientError::Unexpected("expected HelloOk")),
    };
    let auth = match credentials {
        Credentials::Password {
            username,
            password,
            device_name,
        } => Out::PasswordAuth(pb::PasswordAuth {
            username: username.clone(),
            password: password.clone(),
            device_name: device_name.clone(),
        }),
        Credentials::Token(token) => Out::TokenAuth(pb::TokenAuth {
            token: token.clone(),
        }),
    };
    control.send(2, auth).await?;
    let (session_id, user_id, external_sender, token, permissions) = match control.recv().await? {
        In::AuthOk(ok) => (
            ok.session_id,
            ok.user_id,
            ok.mls_external_sender,
            (!ok.token.is_empty()).then_some(ok.token),
            ok.global_permissions,
        ),
        In::Error(error) => return Err(server_error(error)),
        _ => return Err(ClientError::Unexpected("expected AuthOk")),
    };
    loop {
        match control.recv().await? {
            In::ServerState(state) => {
                return Ok(Handshake {
                    control,
                    session_id,
                    user_id,
                    history_id,
                    external_sender,
                    token,
                    permissions,
                    state,
                });
            }
            // Already part of the snapshot that follows.
            In::VoiceState(_) => {}
            _ => return Err(ClientError::Unexpected("expected ServerState")),
        }
    }
}

/// Opens connections to one server: endpoint, TLS configuration and options.
struct Dialer {
    endpoint: Endpoint,
    verifier: Arc<Verifier>,
    /// Server and trust; its `credentials` are emptied, see `credentials`.
    options: ConnectOptions,
    /// The caller's credentials; becomes the session token after a password login.
    credentials: Mutex<Credentials>,
    server_name: String,
    /// Where the chat gets its events, when it is enabled.
    inbox: Option<Arc<Inbox>>,
    /// Emptied when the server says this client was kicked out of it.
    channel: CurrentChannel,
}

impl Dialer {
    async fn new(
        mut options: ConnectOptions,
        inbox: Option<Arc<Inbox>>,
    ) -> Result<Self, ClientError> {
        // The credentials live only in the mutex, so the password is dropped once the token
        // replaces it.
        let credentials =
            std::mem::replace(&mut options.credentials, Credentials::Token(Vec::new()));
        let host = server_host(&options.server)
            .ok_or_else(|| ClientError::Address(options.server.clone()))?;
        let server_name = match &options.trust {
            ServerTrust::WebPki { server_name } => server_name.clone(),
            ServerTrust::Fingerprint(_) => host.to_owned(),
        };

        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let verifier = Arc::new(Verifier::new(&options.trust, provider.clone())?);
        let mut tls = rustls::ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|e| ClientError::TlsConfig(e.to_string()))?
            .dangerous()
            .with_custom_certificate_verifier(verifier.clone())
            .with_no_client_auth();
        tls.alpn_protocols = vec![ALPN.to_vec()];
        let quic =
            QuicClientConfig::try_from(tls).map_err(|e| ClientError::TlsConfig(e.to_string()))?;
        let mut config = quinn::ClientConfig::new(Arc::new(quic));
        config.transport_config(Arc::new(transport()));

        let addr = resolve(&options.server, None).await?;
        let bind: SocketAddr = if addr.is_ipv4() {
            (Ipv4Addr::UNSPECIFIED, 0).into()
        } else {
            (Ipv6Addr::UNSPECIFIED, 0).into()
        };
        let mut endpoint = Endpoint::client(bind).map_err(ClientError::Endpoint)?;
        endpoint.set_default_client_config(config);
        Ok(Self {
            endpoint,
            verifier,
            credentials: Mutex::new(credentials),
            options,
            server_name,
            inbox,
            channel: CurrentChannel::default(),
        })
    }

    /// One attempt. On success `State` has been sent, before any other event of the new
    /// connection.
    async fn dial(&self, events: &mpsc::Sender<ClientEvent>) -> Result<Arc<Session>, ClientError> {
        let ipv4 = self.endpoint.local_addr().map_or(true, |a| a.is_ipv4());
        let addr = resolve(&self.options.server, Some(ipv4)).await?;
        self.verifier.take_failure();
        let connecting = self.endpoint.connect(addr, &self.server_name)?;
        let conn = match tokio::time::timeout(CONNECT_TIMEOUT, connecting).await {
            Err(_) => return Err(ClientError::Timeout),
            Ok(Err(e)) => {
                return Err(self
                    .verifier
                    .take_failure()
                    .map_or(ClientError::Connection(e), ClientError::from));
            }
            Ok(Ok(conn)) => conn,
        };
        let credentials = lock(&self.credentials).clone();
        let done =
            match tokio::time::timeout(HANDSHAKE_TIMEOUT, handshake(&conn, &credentials)).await {
                Ok(Ok(done)) => done,
                Ok(Err(e)) => {
                    let e = match (e, conn.close_reason()) {
                        (ClientError::ConnectionLost, Some(reason)) => from_close(&reason),
                        (e, _) => e,
                    };
                    conn.close(CLOSE_NORMAL, b"handshake failed");
                    return Err(e);
                }
                Err(_) => {
                    conn.close(CLOSE_NORMAL, b"handshake timed out");
                    return Err(ClientError::Timeout);
                }
            };
        let state = done.state;
        let _ = events.send(ClientEvent::State(state.clone())).await;
        if let Some(token) = done.token {
            *lock(&self.credentials) = Credentials::Token(token.clone());
            let _ = events.send(ClientEvent::TokenIssued(token)).await;
        }
        let session = Session::start(
            conn,
            done.control,
            SessionInfo {
                session_id: done.session_id,
                user_id: done.user_id,
                history_id: done.history_id,
                external_sender: done.external_sender,
                permissions: done.permissions,
            },
            events.clone(),
            self.inbox.clone(),
            self.channel.clone(),
        );
        if let Some(inbox) = &self.inbox {
            inbox.push(Push::Connected(session.clone(), state));
        }
        Ok(session)
    }
}

/// First address of `server`; with `ipv4`, the first one of that family.
async fn resolve(server: &str, ipv4: Option<bool>) -> Result<SocketAddr, ClientError> {
    let resolve_error = |source| ClientError::Resolve {
        server: server.to_owned(),
        source,
    };
    tokio::net::lookup_host(server)
        .await
        .map_err(resolve_error)?
        .find(|a| ipv4.is_none_or(|v4| a.is_ipv4() == v4))
        .ok_or_else(|| {
            resolve_error(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "no usable address",
            ))
        })
}

// ---------------------------------------------------------------- one connection

type Pending = Arc<Mutex<HashMap<u64, Waiter>>>;

/// A request waiting for its reply.
struct Waiter {
    reply: oneshot::Sender<In>,
    /// The channel an `Ok` puts the client in (`JoinVoice`).
    joins: Option<u64>,
}

/// What the server said about the session at login.
pub(crate) struct SessionInfo {
    pub(crate) session_id: u32,
    pub(crate) user_id: u64,
    /// `HelloOk.history_id`: changes when the server is restored from a backup.
    pub(crate) history_id: Vec<u8>,
    /// `AuthOk.mls_external_sender`, put in every group this client creates.
    pub(crate) external_sender: Vec<u8>,
    /// Server-wide permission bits given at login (`vocal_protocol::perm`).
    pub(crate) permissions: u32,
}

/// An authenticated connection and its reader tasks.
pub(crate) struct Session {
    conn: Connection,
    pub(crate) info: SessionInfo,
    send: tokio::sync::Mutex<SendStream>,
    pending: Pending,
    next_request_id: AtomicU64,
    pub(crate) profile_support: ProfileSupport,
    file_slots: Semaphore,
    tasks: [JoinHandle<()>; 2],
}

impl Session {
    pub(crate) fn connection(&self) -> &Connection {
        &self.conn
    }

    /// Waits for its turn to open a file stream; the turn ends when the result is dropped.
    pub(crate) async fn file_slot(&self) -> Result<SemaphorePermit<'_>, ClientError> {
        self.file_slots
            .acquire()
            .await
            .map_err(|_| ClientError::NotConnected)
    }

    fn start(
        conn: Connection,
        control: Control,
        info: SessionInfo,
        events: mpsc::Sender<ClientEvent>,
        inbox: Option<Arc<Inbox>>,
        channel: CurrentChannel,
    ) -> Arc<Self> {
        let Control {
            send,
            recv,
            decoder,
        } = control;
        let pending = Pending::default();
        let tasks = [
            tokio::spawn(read_control(
                conn.clone(),
                recv,
                decoder,
                pending.clone(),
                events.clone(),
                inbox,
                channel,
            )),
            tokio::spawn(read_voice(conn.clone(), events)),
        ];
        Arc::new(Self {
            conn,
            info,
            send: tokio::sync::Mutex::new(send),
            pending,
            // 1 and 2 were used by the handshake.
            next_request_id: AtomicU64::new(3),
            profile_support: ProfileSupport::default(),
            file_slots: Semaphore::new(files::MAX_TRANSFERS),
            tasks,
        })
    }

    /// Stops forwarding events from this connection.
    fn stop(&self) {
        for task in &self.tasks {
            task.abort();
        }
    }

    /// Sends a message the server does not answer (`Typing`).
    pub(crate) async fn send_only(&self, body: Out) -> Result<(), ClientError> {
        let request_id = self.next_request_id.fetch_add(1, Ordering::Relaxed);
        let mut frame = Vec::new();
        encode_frame(
            &pb::ClientMessage {
                request_id,
                body: Some(body),
            },
            &mut frame,
        )?;
        self.send.lock().await.write_all(&frame).await?;
        Ok(())
    }

    pub(crate) async fn request(&self, body: Out) -> Result<In, ClientError> {
        let request_id = self.next_request_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        let joins = match &body {
            Out::JoinVoice(join) => Some(join.channel_id),
            _ => None,
        };
        lock(&self.pending).insert(request_id, Waiter { reply: tx, joins });
        let result = self.exchange(request_id, body, rx).await;
        lock(&self.pending).remove(&request_id);
        result
    }

    async fn exchange(
        &self,
        request_id: u64,
        body: Out,
        reply: oneshot::Receiver<In>,
    ) -> Result<In, ClientError> {
        let mut frame = Vec::new();
        encode_frame(
            &pb::ClientMessage {
                request_id,
                body: Some(body),
            },
            &mut frame,
        )?;
        self.send.lock().await.write_all(&frame).await?;
        tokio::select! {
            reply = reply => reply.map_err(|_| ClientError::ConnectionLost),
            _ = self.conn.closed() => Err(ClientError::ConnectionLost),
            _ = tokio::time::sleep(REPLY_TIMEOUT) => Err(ClientError::Timeout),
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Routes replies to their request and forwards server events.
async fn read_control(
    conn: Connection,
    mut recv: RecvStream,
    mut decoder: FrameDecoder,
    pending: Pending,
    events: mpsc::Sender<ClientEvent>,
    inbox: Option<Arc<Inbox>>,
    channel: CurrentChannel,
) {
    let mut buf = vec![0u8; 4096];
    loop {
        loop {
            let msg = match decoder.next::<pb::ServerMessage>() {
                Ok(Some(msg)) => msg,
                Ok(None) => break,
                Err(error) => {
                    warn!(%error, "invalid control frame from the server");
                    conn.close(CLOSE_PROTOCOL_ERROR, b"invalid control frame");
                    return;
                }
            };
            let Some(body) = msg.body else { continue };
            if msg.request_id != 0 {
                let waiter = lock(&pending).remove(&msg.request_id);
                if let Some(waiter) = waiter {
                    // Here rather than in `Client::join`, which wakes up later: a `Kicked`
                    // read after this reply must win.
                    if let (Some(id), In::Ok(_)) = (waiter.joins, &body) {
                        *lock(&channel) = Some(id);
                    }
                    let _ = waiter.reply.send(body);
                }
                continue;
            }
            let event = match body {
                In::ServerState(state) => {
                    if let Some(inbox) = &inbox {
                        inbox.push(Push::State(state.clone()));
                    }
                    ClientEvent::State(state)
                }
                In::VoiceState(state) => ClientEvent::Member(state),
                In::Kicked(kicked) => {
                    lock(&channel).take();
                    ClientEvent::Kicked { by: kicked.by }
                }
                In::TypingEvent(typing) => ClientEvent::Typing {
                    channel_id: typing.channel_id,
                    user_id: typing.user_id,
                },
                // Chat events are applied in order by the chat, which reports them.
                In::MessageEvent(event) => {
                    if let Some(inbox) = &inbox {
                        inbox.push(Push::Event(event));
                    }
                    continue;
                }
                In::ReadState(read) => {
                    if let Some(inbox) = &inbox {
                        inbox.push(Push::ReadState(read));
                    }
                    continue;
                }
                _ => continue,
            };
            let _ = events.send(event).await;
        }
        match recv.read(&mut buf).await {
            Ok(Some(n)) => decoder.push(buf.get(..n).unwrap_or_default()),
            Ok(None) | Err(_) => return,
        }
    }
}

/// Forwards relayed voice; drops invalid datagrams and those the application has no room for.
async fn read_voice(conn: Connection, events: mpsc::Sender<ClientEvent>) {
    while let Ok(datagram) = conn.read_datagram().await {
        let (header, speaker, offset) = match decode_server_voice(&datagram) {
            Ok((header, speaker, payload)) => (header, speaker, datagram.len() - payload.len()),
            Err(error) => {
                debug!(%error, "invalid voice datagram dropped");
                continue;
            }
        };
        let event = ClientEvent::Voice {
            speaker,
            header,
            payload: datagram.slice(offset..),
        };
        match events.try_send(event) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(_)) => debug!("event queue full, voice dropped"),
            Err(mpsc::error::TrySendError::Closed(_)) => return,
        }
    }
}

// ---------------------------------------------------------------- client

struct Shared {
    live: Mutex<Option<Arc<Session>>>,
    /// Voice channel to rejoin after a reconnection.
    channel: CurrentChannel,
    /// Muted and deafened, sent again after a reconnection.
    voice_state: Mutex<(bool, bool)>,
    closing: AtomicBool,
    /// For the pipeline's events. Weak, so the channel still closes after `Disconnected`.
    events: mpsc::WeakSender<ClientEvent>,
}

/// A connection to a vocal server that reconnects by itself.
pub struct Client {
    shared: Arc<Shared>,
    endpoint: Endpoint,
    supervisor: JoinHandle<()>,
    pub(crate) chat: Option<Arc<Chat>>,
    chat_task: Option<JoinHandle<()>>,
}

impl Client {
    /// Connects and authenticates. A failure here is returned as is, without retrying;
    /// reconnection starts only once connected.
    pub async fn connect(
        mut options: ConnectOptions,
    ) -> Result<(Client, mpsc::Receiver<ClientEvent>), ClientError> {
        let (events, receiver) = mpsc::channel(EVENT_QUEUE);
        let chat = match options.chat.take() {
            Some(chat) => {
                let login = LoginPassword::of(&options.credentials);
                let mut known = BTreeSet::new();
                known.extend(server_host(&options.server).map(str::to_owned));
                if let Credentials::Password { username, .. } = &options.credentials {
                    known.insert(username.clone());
                }
                Some(Arc::new(Chat::open(
                    chat,
                    login,
                    known,
                    events.downgrade(),
                )?))
            }
            None => None,
        };
        let dialer = Dialer::new(options, chat.as_ref().map(|c| c.inbox())).await?;
        let session = dialer.dial(&events).await?;
        info!(session_id = session.info.session_id, "connected");
        let chat_task = chat.as_ref().map(|chat| tokio::spawn(chat.clone().run()));
        let shared = Arc::new(Shared {
            live: Mutex::new(Some(session.clone())),
            channel: dialer.channel.clone(),
            voice_state: Mutex::new((false, false)),
            closing: AtomicBool::new(false),
            events: events.downgrade(),
        });
        let endpoint = dialer.endpoint.clone();
        let supervisor = tokio::spawn(supervise(dialer, shared.clone(), session, events));
        Ok((
            Client {
                shared,
                endpoint,
                supervisor,
                chat,
                chat_task,
            },
            receiver,
        ))
    }

    /// Current session id (the speaker id others see), `None` while reconnecting.
    pub fn session_id(&self) -> Option<u32> {
        lock(&self.shared.live).as_ref().map(|s| s.info.session_id)
    }

    /// The account's user id, `None` while reconnecting.
    pub fn user_id(&self) -> Option<u64> {
        lock(&self.shared.live).as_ref().map(|s| s.info.user_id)
    }

    /// Server-wide permission bits of the current session (`vocal_protocol::perm`), as given at
    /// login; `None` while reconnecting.
    pub fn global_permissions(&self) -> Option<u32> {
        lock(&self.shared.live).as_ref().map(|s| s.info.permissions)
    }

    /// A single-use invitation link into the Member group, valid 7 days. Needs
    /// `MANAGE_USERS` (decision D4). The link is a secret: never log it.
    pub async fn create_invite(&self) -> Result<pb::InviteCreated, ClientError> {
        let session = self.live()?;
        match session
            .request(Out::CreateInvite(pb::CreateInvite {}))
            .await?
        {
            In::InviteCreated(invite) => Ok(invite),
            In::Error(error) => Err(server_error(error)),
            _ => Err(ClientError::Unexpected("expected InviteCreated")),
        }
    }

    /// Removes someone's session from its voice channel or from the server; not a ban. Needs
    /// `KICK_MOVE`.
    pub async fn kick(&self, session_id: u32, scope: pb::KickScope) -> Result<(), ClientError> {
        let session = self.live()?;
        expect_ok(
            session
                .request(Out::Kick(pb::Kick {
                    session_id,
                    scope: scope.into(),
                }))
                .await?,
        )
    }

    /// Creates a voice and chat channel under `parent_id` (0: at the top). Like the other
    /// channel changes, it needs `MANAGE_CHANNELS` and arrives as a new state.
    pub async fn create_channel(
        &self,
        parent_id: u64,
        name: &str,
        profile: pb::AudioProfile,
        bitrate_kbps: u32,
    ) -> Result<(), ClientError> {
        let request = Out::CreateChannel(pb::CreateChannel {
            parent_id,
            name: name.to_owned(),
            profile: profile.into(),
            bitrate_kbps,
        });
        expect_ok(self.live()?.request(request).await?)
    }

    /// Replaces a channel's settings.
    pub async fn update_channel(
        &self,
        channel_id: u64,
        name: &str,
        profile: pb::AudioProfile,
        bitrate_kbps: u32,
    ) -> Result<(), ClientError> {
        let request = Out::UpdateChannel(pb::UpdateChannel {
            channel_id,
            name: name.to_owned(),
            profile: profile.into(),
            bitrate_kbps,
        });
        expect_ok(self.live()?.request(request).await?)
    }

    /// Deletes a channel with its sub-channels, messages and files.
    pub async fn delete_channel(&self, channel_id: u64) -> Result<(), ClientError> {
        let request = Out::DeleteChannel(pb::DeleteChannel { channel_id });
        expect_ok(self.live()?.request(request).await?)
    }

    pub(crate) fn live(&self) -> Result<Arc<Session>, ClientError> {
        lock(&self.shared.live)
            .clone()
            .ok_or(ClientError::NotConnected)
    }

    /// Joins a voice channel; it is joined again after a reconnection. A kick may already have
    /// undone it: see [`Client::current_channel`].
    pub async fn join(&self, channel_id: u64) -> Result<(), ClientError> {
        let session = self.live()?;
        expect_ok(
            session
                .request(Out::JoinVoice(pb::JoinVoice { channel_id }))
                .await?,
        )
    }

    /// The voice channel this client is in, in the server's order of joins and kicks; while
    /// reconnecting, the one it will join again.
    pub fn current_channel(&self) -> Option<u64> {
        *lock(&self.shared.channel)
    }

    /// Leaves the voice channel.
    pub async fn leave(&self) -> Result<(), ClientError> {
        let session = self.live()?;
        expect_ok(session.request(Out::LeaveVoice(pb::LeaveVoice {})).await?)?;
        *lock(&self.shared.channel) = None;
        Ok(())
    }

    /// Muted (the server drops this client's voice) and deafened (it relays none to it, and
    /// this client sends none); sent again after a reconnection.
    pub async fn set_voice_state(&self, muted: bool, deafened: bool) -> Result<(), ClientError> {
        let session = self.live()?;
        expect_ok(
            session
                .request(Out::SetVoiceState(pb::SetVoiceState { muted, deafened }))
                .await?,
        )?;
        *lock(&self.shared.voice_state) = (muted, deafened);
        Ok(())
    }

    /// Sends one voice packet, or drops it while deafened. Never queued: `NotConnected` while
    /// reconnecting.
    pub fn send_voice(&self, header: VoiceHeader, payload: &[u8]) -> Result<(), ClientError> {
        send_voice(&self.shared, header, payload)
    }

    /// A handle that sends voice from another thread.
    pub fn voice_sender(&self) -> VoiceSender {
        VoiceSender {
            shared: self.shared.clone(),
        }
    }

    /// Where the pipeline reports its events.
    pub(crate) fn event_sender(&self) -> mpsc::WeakSender<ClientEvent> {
        self.shared.events.clone()
    }

    /// Closes the connection and stops reconnecting. The event channel then closes.
    pub async fn close(self) {
        self.shut();
        self.endpoint.close(CLOSE_NORMAL, b"client closing");
        let _ = tokio::time::timeout(CLOSE_WAIT, self.endpoint.wait_idle()).await;
    }

    fn shut(&self) {
        self.shared.closing.store(true, Ordering::SeqCst);
        self.supervisor.abort();
        if let Some(task) = &self.chat_task {
            task.abort();
        }
        if let Some(session) = lock(&self.shared.live).take() {
            session.conn.close(CLOSE_NORMAL, b"client closing");
            session.stop();
        }
    }
}

/// Sends voice on the client's current connection; see [`Client::send_voice`].
#[derive(Clone)]
pub struct VoiceSender {
    shared: Arc<Shared>,
}

impl VoiceSender {
    pub fn send(&self, header: VoiceHeader, payload: &[u8]) -> Result<(), ClientError> {
        send_voice(&self.shared, header, payload)
    }
}

fn send_voice(shared: &Shared, header: VoiceHeader, payload: &[u8]) -> Result<(), ClientError> {
    if lock(&shared.voice_state).1 {
        // Deafened: not heard either, muted or not.
        return Ok(());
    }
    let mut datagram = Vec::with_capacity(8 + payload.len());
    encode_client_voice(header, payload, &mut datagram)?;
    let conn = lock(&shared.live)
        .as_ref()
        .map(|s| s.conn.clone())
        .ok_or(ClientError::NotConnected)?;
    conn.send_datagram(Bytes::from(datagram))?;
    Ok(())
}

impl Drop for Client {
    fn drop(&mut self) {
        self.shut();
    }
}

/// Watches the connection and reconnects until a final error or [`Client::close`].
async fn supervise(
    dialer: Dialer,
    shared: Arc<Shared>,
    mut session: Arc<Session>,
    events: mpsc::Sender<ClientEvent>,
) {
    loop {
        let reason = session.conn.closed().await;
        lock(&shared.live).take();
        session.stop();
        if shared.closing.load(Ordering::SeqCst) {
            return;
        }
        let error = from_close(&reason);
        if error.is_final() {
            warn!(%error, "disconnected");
            let _ = events.send(ClientEvent::Disconnected(error)).await;
            return;
        }
        info!(%reason, "connection lost, reconnecting");
        let _ = events.send(ClientEvent::Reconnecting).await;
        session = match reconnect(&dialer, &shared, &events).await {
            Some(session) => session,
            None => return,
        };
    }
}

/// Attempts on the backoff schedule; `None` after a final error.
async fn reconnect(
    dialer: &Dialer,
    shared: &Shared,
    events: &mpsc::Sender<ClientEvent>,
) -> Option<Arc<Session>> {
    let mut attempt = 0usize;
    loop {
        tokio::time::sleep(backoff(attempt, random_jitter())).await;
        attempt = attempt.saturating_add(1);
        let session = match dialer.dial(events).await {
            Ok(session) => session,
            Err(error) if error.is_final() => {
                warn!(%error, "reconnection refused");
                let _ = events.send(ClientEvent::Disconnected(error)).await;
                return None;
            }
            Err(error) => {
                debug!(%error, attempt, "reconnection attempt failed");
                continue;
            }
        };
        let channel = *lock(&shared.channel);
        if let Some(channel_id) = channel {
            let rejoin = session
                .request(Out::JoinVoice(pb::JoinVoice { channel_id }))
                .await
                .and_then(expect_ok);
            match rejoin {
                Ok(()) => {}
                Err(ClientError::Server { code, message }) => {
                    warn!(
                        channel_id,
                        ?code,
                        message,
                        "cannot rejoin the voice channel"
                    );
                    *lock(&shared.channel) = None;
                }
                Err(error) => {
                    debug!(%error, "rejoin failed");
                    session.conn.close(CLOSE_NORMAL, b"rejoin failed");
                    session.stop();
                    continue;
                }
            }
        }
        let (muted, deafened) = *lock(&shared.voice_state);
        if muted || deafened {
            let restored = session
                .request(Out::SetVoiceState(pb::SetVoiceState { muted, deafened }))
                .await
                .and_then(expect_ok);
            if let Err(error) = restored {
                debug!(%error, "voice state not restored");
                session
                    .conn
                    .close(CLOSE_NORMAL, b"voice state not restored");
                session.stop();
                continue;
            }
        }
        info!(session_id = session.info.session_id, "reconnected");
        *lock(&shared.live) = Some(session.clone());
        let _ = events.send(ClientEvent::Reconnected).await;
        return Some(session);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_follows_spec() {
        let secs = |attempt, jitter| backoff(attempt, jitter).as_secs_f64();
        let expected = [0.5, 1.0, 2.0, 4.0, 8.0, 10.0, 10.0];
        for (attempt, base) in expected.into_iter().enumerate() {
            assert!(
                (secs(attempt, 0.0) - base).abs() < 1e-9,
                "attempt {attempt}"
            );
            assert!((secs(attempt, -1.0) - base * 0.8).abs() < 1e-9);
            assert!((secs(attempt, 1.0) - base * 1.2).abs() < 1e-9);
        }
        assert_eq!(backoff(1000, 5.0), backoff(1000, 1.0));
    }

    #[test]
    fn jitter_stays_in_range() {
        for _ in 0..1000 {
            let j = random_jitter();
            assert!((-1.0..=1.0).contains(&j), "{j}");
        }
    }

    #[test]
    fn host_is_split_from_port() {
        assert_eq!(server_host("127.0.0.1:4433"), Some("127.0.0.1"));
        assert_eq!(server_host("[2001:db8::1]:4433"), Some("2001:db8::1"));
        assert_eq!(
            server_host("vocal.example.org:4433"),
            Some("vocal.example.org")
        );
        assert_eq!(server_host("vocal.example.org"), None);
        assert_eq!(server_host(":4433"), None);
        assert_eq!(server_host("vocal.example.org:http"), None);
    }
}
