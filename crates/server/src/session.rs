//! One connection: control stream, `Hello`, development authentication, then the session.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use quinn::{Connection, Incoming, ReadError, RecvStream, SendStream, VarInt, WriteError};
use tokio::sync::mpsc::{self, error::TrySendError};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{Instant, timeout, timeout_at};
use tracing::{debug, info};
use vocal_protocol::pb::{self, client_message::Body as In, server_message::Body as Out};
use vocal_protocol::{FrameDecoder, PROTOCOL_VERSION, ProtocolError, encode_frame};

use crate::ServerOptions;
use crate::relay::{self, RelayStats};
use crate::router::Router;

/// Concurrent connections that have not authenticated yet (`docs/spec/06-security.md`).
pub(crate) const MAX_UNAUTHENTICATED: usize = 20;

/// Application close codes.
pub(crate) const CLOSE_NORMAL: VarInt = VarInt::from_u32(0);
pub(crate) const CLOSE_PROTOCOL_ERROR: VarInt = VarInt::from_u32(1);
pub(crate) const CLOSE_AUTH_FAILED: VarInt = VarInt::from_u32(2);
pub(crate) const CLOSE_AUTH_TIMEOUT: VarInt = VarInt::from_u32(3);
pub(crate) const CLOSE_UNSUPPORTED_VERSION: VarInt = VarInt::from_u32(4);
pub(crate) const CLOSE_SHUTDOWN: VarInt = VarInt::from_u32(5);
pub(crate) const CLOSE_TOO_SLOW: VarInt = VarInt::from_u32(6);

/// Stream reset code for stream types that are unknown or not accepted.
const STREAM_REJECTED: VarInt = VarInt::from_u32(1);
const STREAM_CONTROL: u8 = 0x01;
/// Test sink: bytes read and discarded, to measure voice during a transfer (phase 1).
const STREAM_SINK: u8 = 0x7F;
const CONTROL_PRIORITY: i32 = 10;
const SINK_PRIORITY: i32 = -10;
/// How long a refusal waits for the peer to receive the `Error` message before closing.
const FLUSH_TIMEOUT: Duration = Duration::from_secs(2);
/// Server events waiting to be written on one control stream; a client that lets it fill up
/// is disconnected.
const OUTBOUND_QUEUE: usize = 256;

/// Phase 1: everything is allowed (`docs/spec/03-protocol.md`). Bits 0 to 11.
const ALL_PERMISSIONS: u32 = (1 << 12) - 1;

/// Phase 1 channels: one per audio profile, ids 1 to 5.
const CHANNELS: [(u64, &str, pb::AudioProfile); 5] = [
    (1, "Voice", pb::AudioProfile::Voice),
    (2, "LowLatency", pb::AudioProfile::LowLatency),
    (3, "Eco", pb::AudioProfile::Eco),
    (4, "Music", pb::AudioProfile::Music),
    (5, "Lossy", pb::AudioProfile::Lossy),
];

/// State shared by every connection.
pub(crate) struct Shared {
    pub unauthenticated: Arc<Semaphore>,
    pub relay_stats: RelayStats,
    dev_key: String,
    options: ServerOptions,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    next_session_id: u32,
    members: BTreeMap<u32, Member>,
    router: Router,
}

struct Member {
    display_name: String,
    muted: bool,
    deafened: bool,
    conn: Connection,
    outbound: mpsc::Sender<pb::ServerMessage>,
}

impl State {
    fn voice_state(&self, session_id: u32, member: &Member, connected: bool) -> pb::VoiceState {
        pb::VoiceState {
            session_id,
            user_id: session_id.into(),
            display_name: member.display_name.clone(),
            channel_id: self.router.channel_of(session_id).unwrap_or(0),
            muted: member.muted,
            deafened: member.deafened,
            connected,
            badges: Vec::new(),
        }
    }

    /// Queues an event for every member but `except`. A member whose queue is full is
    /// disconnected rather than allowed to hold memory.
    fn broadcast(&self, event: pb::VoiceState, except: Option<u32>) {
        let msg = pb::ServerMessage {
            request_id: 0,
            body: Some(Out::VoiceState(event)),
        };
        for (&id, member) in &self.members {
            if Some(id) == except {
                continue;
            }
            if let Err(TrySendError::Full(_)) = member.outbound.try_send(msg.clone()) {
                debug!(session = id, "control queue full");
                member.conn.close(CLOSE_TOO_SLOW, b"control queue full");
            }
        }
    }

    /// Broadcasts the current voice state of `session_id` to everyone, itself included.
    fn announce(&self, session_id: u32) {
        if let Some(member) = self.members.get(&session_id) {
            self.broadcast(self.voice_state(session_id, member, true), None);
        }
    }
}

impl Shared {
    pub(crate) fn new(dev_key: String, options: ServerOptions) -> Self {
        Self {
            unauthenticated: Arc::new(Semaphore::new(MAX_UNAUTHENTICATED)),
            relay_stats: RelayStats::new(),
            dev_key,
            options,
            state: Mutex::new(State::default()),
        }
    }

    /// Short lock, never held across an `.await`.
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Adds an authenticated session and tells the others about it.
    fn register(
        self: &Arc<Self>,
        display_name: String,
        conn: Connection,
        outbound: mpsc::Sender<pb::ServerMessage>,
    ) -> SessionGuard {
        let mut state = self.state();
        let id = loop {
            state.next_session_id = state.next_session_id.wrapping_add(1).max(1);
            let id = state.next_session_id;
            if !state.members.contains_key(&id) {
                break id;
            }
        };
        let member = Member {
            display_name,
            muted: false,
            deafened: false,
            conn,
            outbound,
        };
        state.broadcast(state.voice_state(id, &member, true), None);
        state.members.insert(id, member);
        SessionGuard {
            shared: self.clone(),
            id,
        }
    }

    fn server_state(&self) -> pb::ServerState {
        let channels = CHANNELS
            .iter()
            .zip(0u32..)
            .map(|(&(id, name, profile), position)| pb::Channel {
                id,
                parent_id: 0,
                name: name.to_owned(),
                position,
                profile: profile.into(),
                my_permissions: ALL_PERMISSIONS,
            })
            .collect();
        let state = self.state();
        let members = state
            .members
            .iter()
            .map(|(&id, member)| state.voice_state(id, member, true))
            .collect();
        pb::ServerState { channels, members }
    }

    /// Returns `false` for an unknown channel.
    fn join(&self, session: u32, channel: u64) -> bool {
        if !CHANNELS.iter().any(|&(id, _, _)| id == channel) {
            return false;
        }
        let mut state = self.state();
        state.router.join(session, channel);
        state.announce(session);
        true
    }

    fn leave(&self, session: u32) {
        let mut state = self.state();
        state.router.leave(session);
        state.announce(session);
    }

    fn set_voice_state(&self, session: u32, muted: bool, deafened: bool) {
        let mut guard = self.state();
        let state = &mut *guard;
        if let Some(member) = state.members.get_mut(&session) {
            member.muted = muted;
            member.deafened = deafened;
            state.router.set_deafened(session, deafened);
        }
        state.announce(session);
    }

    /// Fills `targets` with the connections that must receive `sender`'s voice. Returns
    /// `false` (and leaves `targets` empty) if the sender may not speak: outside a channel or
    /// muted. Every member has `SPEAK` in phase 1.
    pub(crate) fn voice_targets(&self, sender: u32, targets: &mut Vec<Connection>) -> bool {
        targets.clear();
        let state = self.state();
        let Some(member) = state.members.get(&sender) else {
            return false;
        };
        if member.muted || state.router.channel_of(sender).is_none() {
            return false;
        }
        for id in state.router.recipients(sender).iter() {
            if let Some(recipient) = state.members.get(id) {
                targets.push(recipient.conn.clone());
            }
        }
        true
    }
}

/// Removes the session from the shared state when the connection ends, and tells the others.
struct SessionGuard {
    shared: Arc<Shared>,
    id: u32,
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        let mut guard = self.shared.state();
        let state = &mut *guard;
        let Some(member) = state.members.remove(&self.id) else {
            return;
        };
        state.router.forget(self.id);
        state.broadcast(state.voice_state(self.id, &member, false), None);
    }
}

/// Handles one connection from the handshake to its end.
pub(crate) async fn run(incoming: Incoming, slot: OwnedSemaphorePermit, shared: Arc<Shared>) {
    // The handshake and the authentication share one deadline.
    let deadline = Instant::now() + shared.options.auth_timeout;
    let remote = incoming.remote_address();
    let conn = match timeout_at(deadline, async { incoming.accept()?.await }).await {
        Ok(Ok(conn)) => conn,
        Ok(Err(err)) => {
            debug!(%remote, %err, "handshake failed");
            return;
        }
        Err(_) => {
            debug!(%remote, "handshake timed out");
            return;
        }
    };

    let (outbound_tx, mut outbound) = mpsc::channel(OUTBOUND_QUEUE);
    let (mut control, session) =
        match timeout_at(deadline, authenticate(&conn, &shared, slot, outbound_tx)).await {
            Ok(Ok(authenticated)) => authenticated,
            Ok(Err(rejection)) => {
                rejection.apply(&conn).await;
                return;
            }
            Err(_) => {
                debug!(%remote, "authentication timed out");
                conn.close(CLOSE_AUTH_TIMEOUT, b"authentication timeout");
                return;
            }
        };
    info!(session = session.id, %remote, "session authenticated");
    let relay = tokio::spawn(relay::run(conn.clone(), session.id, shared.clone()));

    let result = serve(&conn, &mut control, session.id, &shared, &mut outbound).await;
    relay.abort();
    match result {
        Ok(()) => conn.close(CLOSE_NORMAL, b"control stream closed"),
        Err(Fail::Protocol(reason)) => {
            debug!(session = session.id, reason, "protocol error");
            conn.close(CLOSE_PROTOCOL_ERROR, reason.as_bytes());
        }
        Err(Fail::Lost) => {}
    }
    info!(session = session.id, "session ended");
}

/// `Hello`, then `DevAuth`. On success the unauthenticated slot is released, and `AuthOk`
/// then `ServerState` are sent.
async fn authenticate(
    conn: &Connection,
    shared: &Arc<Shared>,
    slot: OwnedSemaphorePermit,
    outbound: mpsc::Sender<pb::ServerMessage>,
) -> Result<(Control, SessionGuard), Rejection> {
    let mut control = accept_control(conn).await?;

    let (request_id, hello) = match control.next().await?.ok_or(Fail::Lost)? {
        pb::ClientMessage {
            request_id,
            body: Some(In::Hello(hello)),
        } => (request_id, hello),
        _ => return Err(Rejection::protocol("expected Hello")),
    };
    if hello.protocol_version != PROTOCOL_VERSION {
        return Err(Rejection::Error {
            control: Box::new(control),
            request_id,
            code: pb::ErrorCode::UnsupportedVersion,
            close: CLOSE_UNSUPPORTED_VERSION,
            reason: "unsupported protocol version",
        });
    }
    control
        .send(
            request_id,
            Out::HelloOk(pb::HelloOk {
                protocol_version: PROTOCOL_VERSION,
                server_version: env!("CARGO_PKG_VERSION").to_owned(),
            }),
        )
        .await?;

    let (request_id, auth) = match control.next().await?.ok_or(Fail::Lost)? {
        pb::ClientMessage {
            request_id,
            body: Some(In::DevAuth(auth)),
        } => (request_id, auth),
        pb::ClientMessage {
            request_id,
            body: Some(In::PasswordAuth(_) | In::TokenAuth(_)),
        } => {
            return Err(Rejection::auth_failed(
                control,
                request_id,
                "only development authentication is available",
            ));
        }
        _ => return Err(Rejection::protocol("expected an authentication")),
    };
    if !dev_key_matches(&shared.dev_key, &auth.dev_key) {
        return Err(Rejection::auth_failed(
            control,
            request_id,
            "authentication failed",
        ));
    }

    let session = shared.register(auth.display_name, conn.clone(), outbound);
    drop(slot);
    control
        .send(
            request_id,
            Out::AuthOk(pb::AuthOk {
                session_id: session.id,
                user_id: session.id.into(),
                token: Vec::new(),
                global_permissions: ALL_PERMISSIONS,
            }),
        )
        .await?;
    control
        .send(0, Out::ServerState(shared.server_state()))
        .await?;
    Ok((control, session))
}

/// Authenticated session: answers control messages and forwards server events until the
/// stream or connection ends.
async fn serve(
    conn: &Connection,
    control: &mut Control,
    session: u32,
    shared: &Shared,
    outbound: &mut mpsc::Receiver<pb::ServerMessage>,
) -> Result<(), Fail> {
    loop {
        tokio::select! {
            stream = conn.accept_bi() => {
                let (send, recv) = stream.map_err(|_| Fail::Lost)?;
                tokio::spawn(side_stream(send, recv, !shared.dev_key.is_empty()));
            }
            Some(event) = outbound.recv() => control.send_message(&event).await?,
            msg = control.next() => {
                let Some(msg) = msg? else {
                    return Ok(());
                };
                let reply = handle(msg.body, session, shared);
                control.send(msg.request_id, reply).await?;
            }
        }
    }
}

/// Reply to one control message of an authenticated session.
fn handle(body: Option<In>, session: u32, shared: &Shared) -> Out {
    match body {
        Some(In::Ping(ping)) => Out::Pong(pb::Pong {
            client_time_ms: ping.client_time_ms,
        }),
        Some(In::JoinVoice(join)) => {
            if shared.join(session, join.channel_id) {
                Out::Ok(pb::Ok {})
            } else {
                error(pb::ErrorCode::NotFound, "unknown channel")
            }
        }
        Some(In::LeaveVoice(_)) => {
            shared.leave(session);
            Out::Ok(pb::Ok {})
        }
        Some(In::SetVoiceState(state)) => {
            shared.set_voice_state(session, state.muted, state.deafened);
            Out::Ok(pb::Ok {})
        }
        Some(In::Hello(_) | In::DevAuth(_) | In::PasswordAuth(_) | In::TokenAuth(_)) => {
            error(pb::ErrorCode::BadRequest, "already authenticated")
        }
        _ => error(pb::ErrorCode::BadRequest, "not supported"),
    }
}

/// Waits for the client's control stream; streams of any other type are reset.
async fn accept_control(conn: &Connection) -> Result<Control, Fail> {
    loop {
        let (send, mut recv) = conn.accept_bi().await.map_err(|_| Fail::Lost)?;
        let mut kind = [0u8; 1];
        if recv.read_exact(&mut kind).await.is_err() {
            continue;
        }
        if kind[0] == STREAM_CONTROL {
            // Priority only fails on a stream that is already closed.
            let _ = send.set_priority(CONTROL_PRIORITY);
            return Ok(Control::new(send, recv));
        }
        reject_stream(send, recv);
    }
}

/// A stream opened after the control stream. Only one control stream per connection; file
/// streams come in phase 3. The sink is accepted only while `DevAuth` is enabled.
async fn side_stream(mut send: SendStream, mut recv: RecvStream, sink_allowed: bool) {
    let mut kind = [0u8; 1];
    if recv.read_exact(&mut kind).await.is_err() {
        return;
    }
    if kind[0] != STREAM_SINK || !sink_allowed {
        reject_stream(send, recv);
        return;
    }
    // Priority only fails on a stream that is already closed.
    let _ = send.set_priority(SINK_PRIORITY);
    while let Ok(Some(_)) = recv.read_chunk(usize::MAX, false).await {}
    // Fails only if the connection is gone.
    let _ = send.finish();
}

fn reject_stream(mut send: SendStream, mut recv: RecvStream) {
    // Both only fail if the stream is already closed.
    let _ = send.reset(STREAM_REJECTED);
    let _ = recv.stop(STREAM_REJECTED);
}

fn error(code: pb::ErrorCode, message: &str) -> Out {
    Out::Error(pb::Error {
        code: code.into(),
        message: message.to_owned(),
    })
}

/// `DevAuth` is refused when the server key is empty. Constant-time comparison.
fn dev_key_matches(expected: &str, given: &str) -> bool {
    let (a, b) = (expected.as_bytes(), given.as_bytes());
    !a.is_empty()
        && a.len() == b.len()
        && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Why a session cannot go on.
#[derive(Debug)]
enum Fail {
    /// The peer broke the protocol: close the connection.
    Protocol(&'static str),
    /// The stream or the connection is gone.
    Lost,
}

impl From<ReadError> for Fail {
    fn from(_: ReadError) -> Self {
        Fail::Lost
    }
}

impl From<WriteError> for Fail {
    fn from(_: WriteError) -> Self {
        Fail::Lost
    }
}

impl From<ProtocolError> for Fail {
    fn from(_: ProtocolError) -> Self {
        Fail::Protocol("invalid control frame")
    }
}

/// How an unauthenticated connection is turned away.
enum Rejection {
    Lost,
    Close {
        code: VarInt,
        reason: &'static str,
    },
    /// Send an `Error` message, then close.
    Error {
        control: Box<Control>,
        request_id: u64,
        code: pb::ErrorCode,
        close: VarInt,
        reason: &'static str,
    },
}

impl Rejection {
    fn protocol(reason: &'static str) -> Self {
        Rejection::Close {
            code: CLOSE_PROTOCOL_ERROR,
            reason,
        }
    }

    fn auth_failed(control: Control, request_id: u64, reason: &'static str) -> Self {
        Rejection::Error {
            control: Box::new(control),
            request_id,
            code: pb::ErrorCode::AuthFailed,
            close: CLOSE_AUTH_FAILED,
            reason,
        }
    }

    async fn apply(self, conn: &Connection) {
        match self {
            Rejection::Lost => {}
            Rejection::Close { code, reason } => {
                debug!(remote = %conn.remote_address(), reason, "connection refused");
                conn.close(code, reason.as_bytes());
            }
            Rejection::Error {
                mut control,
                request_id,
                code,
                close,
                reason,
            } => {
                debug!(remote = %conn.remote_address(), reason, "connection refused");
                if control.send(request_id, error(code, reason)).await.is_ok() {
                    control.flush(FLUSH_TIMEOUT).await;
                }
                conn.close(close, reason.as_bytes());
            }
        }
    }
}

impl From<Fail> for Rejection {
    fn from(fail: Fail) -> Self {
        match fail {
            Fail::Protocol(reason) => Rejection::protocol(reason),
            Fail::Lost => Rejection::Lost,
        }
    }
}

/// The control stream: length-prefixed protobuf frames in both directions.
struct Control {
    send: SendStream,
    recv: RecvStream,
    decoder: FrameDecoder,
    read_buf: Box<[u8]>,
    write_buf: Vec<u8>,
}

impl Control {
    fn new(send: SendStream, recv: RecvStream) -> Self {
        Self {
            send,
            recv,
            decoder: FrameDecoder::new(),
            read_buf: vec![0; 16 * 1024].into_boxed_slice(),
            write_buf: Vec::new(),
        }
    }

    /// Next client message, or `None` when the client finished the stream. Cancel-safe.
    async fn next(&mut self) -> Result<Option<pb::ClientMessage>, Fail> {
        loop {
            if let Some(msg) = self.decoder.next()? {
                return Ok(Some(msg));
            }
            match self.recv.read(&mut self.read_buf).await? {
                Some(n) => self
                    .decoder
                    .push(self.read_buf.get(..n).unwrap_or_default()),
                None => return Ok(None),
            }
        }
    }

    async fn send(&mut self, request_id: u64, body: Out) -> Result<(), Fail> {
        let msg = pb::ServerMessage {
            request_id,
            body: Some(body),
        };
        self.send_message(&msg).await
    }

    async fn send_message(&mut self, msg: &pb::ServerMessage) -> Result<(), Fail> {
        self.write_buf.clear();
        encode_frame(msg, &mut self.write_buf)?;
        self.send.write_all(&self.write_buf).await?;
        Ok(())
    }

    /// Finishes the stream and waits, at most `limit`, until the peer has received it.
    async fn flush(&mut self, limit: Duration) {
        if self.send.finish().is_ok() {
            let _ = timeout(limit, self.send.stopped()).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::dev_key_matches;

    #[test]
    fn dev_key_comparison() {
        assert!(dev_key_matches("key", "key"));
        assert!(!dev_key_matches("key", "kez"));
        assert!(!dev_key_matches("key", "key2"));
        assert!(!dev_key_matches("", ""));
    }
}
