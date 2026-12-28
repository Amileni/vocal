//! One connection: control stream, `Hello`, authentication by password or token, then the
//! session.

mod admin;
mod chat;
mod e2e;
mod files;
mod profiles;

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use quinn::{Connection, Incoming, ReadError, RecvStream, SendStream, VarInt, WriteError};
use tokio::sync::mpsc::{self, error::TrySendError};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{Instant, timeout, timeout_at};
use tracing::{debug, info, warn};
use vocal_protocol::pb::{self, client_message::Body as In, server_message::Body as Out};
use vocal_protocol::{FrameDecoder, PROTOCOL_VERSION, ProtocolError, encode_frame};

use crate::ServerOptions;
use crate::accounts::{self, SessionUser};
use crate::auth::{self, PasswordPolicy, TOKEN_LEN};
use crate::channels::{self, Access, Channel};
use crate::chat::ChatStore;
use crate::db::{Db, DbError};
use crate::devices::BoundDevice;
use crate::events;
use crate::files::FileStore;
use crate::invites;
use crate::limits::LoginLimiter;
use crate::mls::ServerSender;
use crate::perm;
use crate::profiles::{ChangeLimiter, Profile};
use crate::rate::{MAX_CONTROL_PER_SECOND, RateWindow};
use crate::relay::{self, RelayStats};
use crate::router::Router;

/// Concurrent connections that have not authenticated yet (`docs/spec/06-security.md`).
pub(crate) const MAX_UNAUTHENTICATED: usize = 20;
/// Password hashes computed at once, so a burst of logins leaves CPU to the relay.
pub(crate) const MAX_CONCURRENT_HASHES: usize = 2;

/// Application close codes.
pub(crate) const CLOSE_NORMAL: VarInt = VarInt::from_u32(0);
pub(crate) const CLOSE_PROTOCOL_ERROR: VarInt = VarInt::from_u32(1);
pub(crate) const CLOSE_AUTH_FAILED: VarInt = VarInt::from_u32(2);
pub(crate) const CLOSE_AUTH_TIMEOUT: VarInt = VarInt::from_u32(3);
pub(crate) const CLOSE_UNSUPPORTED_VERSION: VarInt = VarInt::from_u32(4);
pub(crate) const CLOSE_SHUTDOWN: VarInt = VarInt::from_u32(5);
pub(crate) const CLOSE_TOO_SLOW: VarInt = VarInt::from_u32(6);
/// The reason is the display name of who did it.
pub(crate) const CLOSE_KICKED: VarInt = VarInt::from_u32(7);

/// Stream reset code for stream types that are unknown or not accepted.
const STREAM_REJECTED: VarInt = VarInt::from_u32(1);
const STREAM_CONTROL: u8 = 0x01;
const CONTROL_PRIORITY: i32 = 10;
/// How long a refusal waits for the peer to receive the `Error` message before closing.
const FLUSH_TIMEOUT: Duration = Duration::from_secs(2);
/// Server events waiting to be written on one control stream; a client that lets it fill up
/// is disconnected.
const OUTBOUND_QUEUE: usize = 256;

/// State shared by every connection.
pub(crate) struct Shared {
    pub unauthenticated: Arc<Semaphore>,
    pub relay_stats: RelayStats,
    db: Db,
    /// Shared with the HTTP listener: at most this many password hashes at once.
    pub hashing: Arc<Semaphore>,
    /// Start of invitation links.
    base_url: String,
    limiter: Mutex<LoginLimiter>,
    profile_limiter: Mutex<ChangeLimiter>,
    /// Held while a profile change is stored then shown.
    profile_order: tokio::sync::Mutex<()>,
    options: ServerOptions,
    state: Mutex<State>,
    chat: ChatStore,
    /// Sent in `HelloOk` (decision D12 of the phase 3 plan).
    history_id: Vec<u8>,
    /// Held from a chat change in the database until its event is queued for every viewer,
    /// so that each session receives events in `seq` order.
    chat_order: tokio::sync::Mutex<()>,
    /// Held during `reload_permissions`: the reload that read the database last is also the
    /// last applied.
    reloading: tokio::sync::Mutex<()>,
    /// The MLS external sender of every group.
    sender: Arc<ServerSender>,
    /// Encrypted files and the download pacing.
    pub(crate) files: Arc<FileStore>,
}

#[derive(Default)]
struct State {
    next_session_id: u32,
    members: BTreeMap<u32, Member>,
    router: Router,
    /// Every channel, in tree order; replaced by `reload_permissions`.
    channels: Vec<Channel>,
    /// Bumped by each `reload_permissions` and profile change; a login whose permissions and
    /// profile were read under an older generation reads them again.
    generation: u64,
}

struct Member {
    user_id: u64,
    display_name: String,
    muted: bool,
    deafened: bool,
    conn: Connection,
    outbound: mpsc::Sender<pb::ServerMessage>,
    /// SHA-256 of the session token this connection authenticated with; `Logout` revokes it.
    token_hash: [u8; 32],
    /// What the user may do, resolved at login and by `reload_permissions`.
    access: Access,
    profile: Profile,
    /// Set by the first `Sync` that returns `has_more = false`; live chat events go only to
    /// sessions that have caught up, so that none arrives ahead of a batch.
    live: bool,
    /// Set by `RegisterDevice`; MLS requests need it.
    device: Option<BoundDevice>,
}

impl State {
    fn voice_state(&self, session_id: u32, member: &Member, connected: bool) -> pb::VoiceState {
        pb::VoiceState {
            session_id,
            user_id: member.user_id,
            display_name: member.display_name.clone(),
            channel_id: self.router.channel_of(session_id).unwrap_or(0),
            muted: member.muted,
            deafened: member.deafened,
            connected,
            badges: member.access.badges.clone(),
            personal_message: member.profile.personal_message.clone(),
            avatar_hash: member.profile.avatar_hash.clone(),
        }
    }

    /// Queues an event for every member but `except`. A member whose queue is full is
    /// disconnected rather than allowed to hold memory. Members who cannot see the event's
    /// channel get it with `channel_id = 0`.
    fn broadcast(&self, event: pb::VoiceState, except: Option<u32>) {
        let channel = event.channel_id;
        let shown = pb::ServerMessage {
            request_id: 0,
            body: Some(Out::VoiceState(event.clone())),
        };
        let hidden = pb::ServerMessage {
            request_id: 0,
            body: Some(Out::VoiceState(pb::VoiceState {
                channel_id: 0,
                ..event
            })),
        };
        for (&id, member) in &self.members {
            if Some(id) == except {
                continue;
            }
            let msg = if channel == 0 || member.access.can_see(channel) {
                &shown
            } else {
                &hidden
            };
            send_event(id, member, msg.clone());
        }
    }

    /// The `ServerState` one member gets: the channels it can see, with its permissions, and
    /// every member, placed in a channel only if that channel is visible.
    fn server_state_for(&self, viewer: &Member) -> pb::ServerState {
        let channels = self
            .channels
            .iter()
            .filter(|c| viewer.access.can_see(c.id))
            .map(|c| pb::Channel {
                id: c.id,
                parent_id: c.parent_id,
                name: c.name.clone(),
                position: c.position,
                profile: c.profile.into(),
                my_permissions: viewer.access.in_channel(c.id),
                bitrate_kbps: c.bitrate_kbps,
            })
            .collect();
        let members = self
            .members
            .iter()
            .map(|(&id, member)| {
                let mut state = self.voice_state(id, member, true);
                if state.channel_id != 0 && !viewer.access.can_see(state.channel_id) {
                    state.channel_id = 0;
                }
                state
            })
            .collect();
        pb::ServerState { channels, members }
    }

    /// Broadcasts the current voice state of `session_id` to everyone, itself included.
    fn announce(&self, session_id: u32) {
        if let Some(member) = self.members.get(&session_id) {
            self.broadcast(self.voice_state(session_id, member, true), None);
        }
    }
}

/// Queues one event; a member whose queue is full is disconnected.
fn send_event(id: u32, member: &Member, msg: pb::ServerMessage) {
    if let Err(TrySendError::Full(_)) = member.outbound.try_send(msg) {
        debug!(session = id, "control queue full");
        member.conn.close(CLOSE_TOO_SLOW, b"control queue full");
    }
}

/// Answer to `JoinVoice`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Join {
    Joined,
    /// Unknown, or hidden from this user.
    NotFound,
    /// Visible, but without `JOIN_VOICE`.
    Forbidden,
}

/// Answer to `Kick`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KickResult {
    Kicked,
    /// The session itself, or no scope.
    BadRequest,
    /// Without `KICK_MOVE`, or an administrator kicked by someone who is not one.
    Forbidden,
    /// Unknown session or, for a channel kick, not in a channel the kicker sees.
    NotFound,
}

impl Shared {
    pub(crate) fn new(
        db: Db,
        base_url: String,
        channels: Vec<Channel>,
        history_id: Vec<u8>,
        sender: Arc<ServerSender>,
        files: Arc<FileStore>,
        options: ServerOptions,
    ) -> Self {
        Self {
            sender,
            chat: ChatStore::with_files(db.clone(), files.clone()),
            files,
            history_id,
            chat_order: tokio::sync::Mutex::new(()),
            reloading: tokio::sync::Mutex::new(()),
            unauthenticated: Arc::new(Semaphore::new(MAX_UNAUTHENTICATED)),
            relay_stats: RelayStats::new(),
            db,
            hashing: Arc::new(Semaphore::new(MAX_CONCURRENT_HASHES)),
            base_url,
            limiter: Mutex::new(LoginLimiter::new()),
            profile_limiter: Mutex::new(ChangeLimiter::default()),
            profile_order: tokio::sync::Mutex::new(()),
            options,
            state: Mutex::new(State {
                channels,
                ..State::default()
            }),
        }
    }

    /// Short lock, never held across an `.await`.
    fn limiter(&self) -> MutexGuard<'_, LoginLimiter> {
        self.limiter.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Short lock, never held across an `.await`.
    fn profile_limiter(&self) -> MutexGuard<'_, ChangeLimiter> {
        self.profile_limiter
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Short lock, never held across an `.await`.
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Adds an authenticated session and tells the others about it.
    fn register(
        self: &Arc<Self>,
        user: SessionUser,
        conn: Connection,
        outbound: mpsc::Sender<pb::ServerMessage>,
        token_hash: [u8; 32],
        (generation, access, profile): (u64, Access, Profile),
    ) -> (SessionGuard, bool) {
        let mut state = self.state();
        let id = loop {
            state.next_session_id = state.next_session_id.wrapping_add(1).max(1);
            let id = state.next_session_id;
            if !state.members.contains_key(&id) {
                break id;
            }
        };
        let member = Member {
            user_id: user.user_id,
            display_name: user.display_name,
            muted: false,
            deafened: false,
            conn,
            outbound,
            token_hash,
            access,
            profile,
            live: false,
            device: None,
        };
        state.broadcast(state.voice_state(id, &member, true), None);
        state.members.insert(id, member);
        let current = state.generation == generation;
        (
            SessionGuard {
                shared: self.clone(),
                id,
            },
            current,
        )
    }

    /// The reload generation and the channel list, read together.
    fn channels_snapshot(&self) -> (u64, Vec<Channel>) {
        let state = self.state();
        (state.generation, state.channels.clone())
    }

    /// Reads a user's permissions and profile, and records the channels the user can see;
    /// returns them with the generation they belong to.
    async fn read_access(&self, user_id: u64) -> Result<(u64, Access, Profile), DbError> {
        let (generation, channel_list) = self.channels_snapshot();
        let (access, profile) = self
            .db
            .call(move |conn| {
                let access = channels::access(conn, user_id, &channel_list)?;
                events::update_membership(conn, user_id, &access.visible())?;
                Ok((access, crate::profiles::of_user(conn, user_id)?))
            })
            .await?;
        Ok((generation, access, profile))
    }

    /// Replaces a registered session's permissions and profile. Returns `false`, and still
    /// applies them, if a reload or a profile change ran since they were read: the caller
    /// reads them again.
    fn update_access(
        &self,
        session: u32,
        (generation, access, profile): (u64, Access, Profile),
    ) -> bool {
        let mut state = self.state();
        let current = state.generation == generation;
        if let Some(member) = state.members.get_mut(&session) {
            member.access = access;
            let shown = member.profile == profile;
            member.profile = profile;
            if !shown {
                state.announce(session);
            }
        }
        current
    }

    fn server_state(&self, session: u32) -> pb::ServerState {
        let state = self.state();
        state
            .members
            .get(&session)
            .map(|viewer| state.server_state_for(viewer))
            .unwrap_or_default()
    }

    /// See `ServerHandle::reload_permissions`.
    pub(crate) async fn reload_permissions(&self) -> Result<(), DbError> {
        let _reloading = self.reloading.lock().await;
        let sessions: Vec<(u32, u64, [u8; 32])> = self
            .state()
            .members
            .iter()
            .map(|(&id, m)| (id, m.user_id, m.token_hash))
            .collect();
        let (channel_list, updates) = self
            .db
            .call(move |conn| {
                let list = channels::list(conn)?;
                let now = accounts::now_ms();
                let mut updates = Vec::with_capacity(sessions.len());
                for (id, user_id, token_hash) in sessions {
                    let update = if channels::session_ended(conn, &token_hash, now)? {
                        None
                    } else {
                        let access = channels::access(conn, user_id, &list)?;
                        events::update_membership(conn, user_id, &access.visible())?;
                        Some(access)
                    };
                    updates.push((id, update));
                }
                Ok((list, updates))
            })
            .await?;

        {
            let mut guard = self.state();
            let state = &mut *guard;
            state.channels = channel_list;
            state.generation = state.generation.wrapping_add(1);
            let mut moved = Vec::new();
            for (id, update) in updates {
                // A session that ended meanwhile is simply gone.
                let Some(member) = state.members.get_mut(&id) else {
                    continue;
                };
                match update {
                    None => {
                        info!(
                            session = id,
                            user_id = member.user_id,
                            "session ended by reload"
                        );
                        member.conn.close(CLOSE_AUTH_FAILED, b"session ended");
                    }
                    Some(access) => {
                        member.access = access;
                        if let Some(channel) = state.router.channel_of(id)
                            && !member.access.can_join(channel)
                        {
                            moved.push(id);
                        }
                    }
                }
            }
            for &id in &moved {
                state.router.leave(id);
                state.announce(id);
            }
            for (&id, member) in &state.members {
                let msg = pb::ServerMessage {
                    request_id: 0,
                    body: Some(Out::ServerState(state.server_state_for(member))),
                };
                send_event(id, member, msg);
            }
        }
        self.propose_removals().await
    }

    fn user_id(&self, session: u32) -> Option<u64> {
        self.state().members.get(&session).map(|m| m.user_id)
    }

    fn token_hash(&self, session: u32) -> Option<[u8; 32]> {
        self.state().members.get(&session).map(|m| m.token_hash)
    }

    /// Joins a channel. On success the reply goes through the event queue, under the lock, so
    /// that the client reads it in order with a `Kicked`.
    fn join(&self, session: u32, channel: u64, request_id: u64) -> Join {
        let mut state = self.state();
        let Some(member) = state.members.get(&session) else {
            return Join::NotFound;
        };
        let known = state.channels.iter().any(|c| c.id == channel);
        if !known || !member.access.can_see(channel) {
            return Join::NotFound;
        }
        if !member.access.can_join(channel) {
            return Join::Forbidden;
        }
        let reply = pb::ServerMessage {
            request_id,
            body: Some(Out::Ok(pb::Ok {})),
        };
        send_event(session, member, reply);
        state.router.join(session, channel);
        state.announce(session);
        Join::Joined
    }

    fn leave(&self, session: u32) {
        let mut state = self.state();
        state.router.leave(session);
        state.announce(session);
    }

    /// Removes `target` from its voice channel, or closes its connection.
    fn kick(&self, session: u32, target: u32, scope: pb::KickScope) -> KickResult {
        let mut state = self.state();
        let Some(kicker) = state.members.get(&session) else {
            return KickResult::NotFound;
        };
        if kicker.access.global & vocal_protocol::perm::KICK_MOVE == 0 {
            return KickResult::Forbidden;
        }
        if target == session {
            return KickResult::BadRequest;
        }
        let Some(member) = state.members.get(&target) else {
            return KickResult::NotFound;
        };
        if member.access.is_administrator() && !kicker.access.is_administrator() {
            return KickResult::Forbidden;
        }
        match scope {
            pb::KickScope::Unspecified => return KickResult::BadRequest,
            pb::KickScope::Server => {
                // Its `SessionGuard` tells the others once the connection has ended.
                member
                    .conn
                    .close(CLOSE_KICKED, kicker.display_name.as_bytes());
            }
            pb::KickScope::Channel => {
                let visible = state
                    .router
                    .channel_of(target)
                    .is_some_and(|channel| kicker.access.can_see(channel));
                if !visible {
                    return KickResult::NotFound;
                }
                let kicked = pb::ServerMessage {
                    request_id: 0,
                    body: Some(Out::Kicked(pb::Kicked {
                        by: kicker.display_name.clone(),
                    })),
                };
                send_event(target, member, kicked);
                state.router.leave(target);
                state.announce(target);
            }
        }
        info!(session, target, ?scope, "member kicked");
        KickResult::Kicked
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
    /// `false` (and leaves `targets` empty) if the sender may not speak: outside a channel,
    /// muted, or without `SPEAK` there.
    pub(crate) fn voice_targets(&self, sender: u32, targets: &mut Vec<Connection>) -> bool {
        targets.clear();
        let state = self.state();
        let Some(member) = state.members.get(&sender) else {
            return false;
        };
        let Some(channel) = state.router.channel_of(sender) else {
            return false;
        };
        if member.muted || !member.access.can_speak(channel) {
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

/// `Hello`, then `PasswordAuth` or `TokenAuth`. On success the unauthenticated slot is released, and `AuthOk`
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
                history_id: shared.history_id.clone(),
            }),
        )
        .await?;

    let (request_id, credentials) = match control.next().await?.ok_or(Fail::Lost)? {
        pb::ClientMessage {
            request_id,
            body: Some(In::PasswordAuth(auth)),
        } => (request_id, Credentials::Password(auth)),
        pb::ClientMessage {
            request_id,
            body: Some(In::TokenAuth(auth)),
        } => (request_id, Credentials::Token(auth.token)),
        _ => return Err(Rejection::protocol("expected an authentication")),
    };
    let login = match credentials {
        Credentials::Password(auth) => {
            password_login(shared, conn.remote_address().ip(), auth).await
        }
        Credentials::Token(token) => token_login(shared, &token).await,
    };
    let login = match login {
        Ok(login) => login,
        Err(LoginError::Refused) => {
            return Err(Rejection::auth_failed(
                control,
                request_id,
                "authentication failed",
            ));
        }
        Err(LoginError::RateLimited) => {
            return Err(Rejection::Error {
                control: Box::new(control),
                request_id,
                code: pb::ErrorCode::RateLimited,
                close: CLOSE_AUTH_FAILED,
                reason: "too many failed logins, try again in a minute",
            });
        }
        Err(LoginError::Internal) => {
            return Err(Rejection::Error {
                control: Box::new(control),
                request_id,
                code: pb::ErrorCode::Internal,
                close: CLOSE_PROTOCOL_ERROR,
                reason: "internal error",
            });
        }
    };

    let user_id = login.user.user_id;
    let internal = |control: Control, error: DbError| {
        warn!(%error, "cannot read permissions");
        Rejection::Error {
            control: Box::new(control),
            request_id,
            code: pb::ErrorCode::Internal,
            close: CLOSE_PROTOCOL_ERROR,
            reason: "internal error",
        }
    };
    let read = match shared.read_access(user_id).await {
        Ok(read) => read,
        Err(error) => return Err(internal(control, error)),
    };
    if let Some(gate) = &shared.options.login_gate {
        gate.reached.notify_one();
        gate.release.notified().await;
    }
    let (session, mut current) =
        shared.register(login.user, conn.clone(), outbound, login.token_hash, read);
    // A reload that ran between the read and the registration did not see this session:
    // read again until no reload slips in between.
    while !current {
        match shared.read_access(user_id).await {
            Ok(read) => current = shared.update_access(session.id, read),
            Err(error) => return Err(internal(control, error)),
        }
    }
    drop(slot);
    control
        .send(
            request_id,
            Out::AuthOk(pb::AuthOk {
                session_id: session.id,
                user_id,
                token: login.new_token.map(|t| t.to_vec()).unwrap_or_default(),
                global_permissions: login.global_permissions,
                mls_external_sender: shared.sender.encoded().to_vec(),
            }),
        )
        .await?;
    control
        .send(0, Out::ServerState(shared.server_state(session.id)))
        .await?;
    Ok((control, session))
}

enum Credentials {
    Password(pb::PasswordAuth),
    Token(Vec<u8>),
}

/// A successful login.
struct Login {
    user: SessionUser,
    token_hash: [u8; 32],
    /// Set after a password login only.
    new_token: Option<[u8; TOKEN_LEN]>,
    global_permissions: u32,
}

#[derive(Debug)]
enum LoginError {
    /// Unknown user, wrong password, disabled account, unknown or expired token: the client
    /// cannot tell them apart.
    Refused,
    RateLimited,
    Internal,
}

impl From<DbError> for LoginError {
    fn from(error: DbError) -> Self {
        warn!(%error, "database error during a login");
        LoginError::Internal
    }
}

/// Checks a password. An unknown username costs the same hash verification as a known one,
/// and every failure counts against the (IP, username) pair.
async fn password_login(
    shared: &Shared,
    ip: IpAddr,
    auth: pb::PasswordAuth,
) -> Result<Login, LoginError> {
    // A username that breaks the public format rules cannot exist: it never reaches the
    // limiter or the database, so its length cannot grow server memory. It still costs a hash
    // verification, like any refusal.
    let username = auth.username.to_ascii_lowercase();
    let valid = PasswordPolicy::check_username(&username).is_ok();
    let attempt = std::time::Instant::now();
    if valid && !shared.limiter().try_begin(ip, &username, attempt) {
        return Err(LoginError::RateLimited);
    }
    let account = if valid {
        let lookup = username.clone();
        shared
            .db
            .call(move |conn| accounts::find_by_username(conn, &lookup))
            .await?
    } else {
        None
    };
    let stored_hash = account.as_ref().map(|a| a.password_hash.clone());
    let matches = {
        let _permit = shared
            .hashing
            .acquire()
            .await
            .map_err(|_| LoginError::Internal)?;
        let password = auth.password;
        tokio::task::spawn_blocking(move || {
            let hash = match &stored_hash {
                Some(hash) => hash.as_str(),
                None => auth::dummy_hash()?,
            };
            Ok::<_, auth::AuthError>(auth::verify_password(hash, &password))
        })
        .await
        .map_err(|_| LoginError::Internal)?
        .map_err(|error| {
            warn!(%error, "cannot prepare the dummy password hash");
            LoginError::Internal
        })?
    };
    let account = match account {
        Some(account) if matches && !account.disabled => account,
        // The attempt reserved above stays counted as a failure.
        _ => return Err(LoginError::Refused),
    };
    shared.limiter().succeeded(ip, &username, attempt);

    let token = auth::new_token().map_err(|_| LoginError::Internal)?;
    let token_hash = auth::token_hash(&token);
    let device_name = auth.device_name;
    let user_id = account.id;
    let global_permissions = shared
        .db
        .call(move |conn| {
            accounts::create_session(conn, user_id, &device_name, &token_hash, accounts::now_ms())?;
            perm::user_permissions(conn, user_id, None)
        })
        .await?;
    Ok(Login {
        user: SessionUser {
            user_id,
            display_name: account.display_name,
        },
        token_hash,
        new_token: Some(token),
        global_permissions,
    })
}

/// Checks a session token and slides its expiry.
async fn token_login(shared: &Shared, token: &[u8]) -> Result<Login, LoginError> {
    if token.len() != TOKEN_LEN {
        return Err(LoginError::Refused);
    }
    let token_hash = auth::token_hash(token);
    let found = shared
        .db
        .call(move |conn| {
            let Some(user) = accounts::use_session(conn, &token_hash, accounts::now_ms())? else {
                return Ok(None);
            };
            let permissions = perm::user_permissions(conn, user.user_id, None)?;
            Ok(Some((user, permissions)))
        })
        .await?;
    let (user, global_permissions) = found.ok_or(LoginError::Refused)?;
    Ok(Login {
        user,
        token_hash,
        new_token: None,
        global_permissions,
    })
}

/// Authenticated session: answers control messages and forwards server events until the
/// stream or connection ends.
async fn serve(
    conn: &Connection,
    control: &mut Control,
    session: u32,
    shared: &Arc<Shared>,
    outbound: &mut mpsc::Receiver<pb::ServerMessage>,
) -> Result<(), Fail> {
    let mut rate = RateWindow::with_max(MAX_CONTROL_PER_SECOND);
    let mut typing = chat::TypingLimit::default();
    // Ended with the session: dropping the set aborts them.
    let mut file_streams = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            stream = conn.accept_bi() => {
                let (send, recv) = stream.map_err(|_| Fail::Lost)?;
                while file_streams.try_join_next().is_some() {}
                if file_streams.len() >= files::MAX_FILE_STREAMS {
                    reject_stream(send, recv);
                    continue;
                }
                let shared = shared.clone();
                file_streams.spawn(async move {
                    files::serve_stream(send, recv, session, &shared).await;
                });
            }
            Some(event) = outbound.recv() => control.send_message(&event).await?,
            msg = control.next() => {
                let Some(msg) = msg? else {
                    return Ok(());
                };
                if !rate.allow(std::time::Instant::now()) {
                    // Typing gets no reply, even a refusal.
                    if !matches!(msg.body, Some(In::Typing(_))) {
                        let reply = error_body(pb::ErrorCode::RateLimited, "too many messages");
                        control.send(msg.request_id, reply).await?;
                    }
                    continue;
                }
                if let Some(In::Logout(_)) = msg.body {
                    logout(control, msg.request_id, session, shared).await?;
                    return Ok(());
                }
                if let Some(In::CreateInvite(_)) = msg.body {
                    let reply = create_invite(session, shared).await;
                    control.send(msg.request_id, reply).await?;
                    continue;
                }
                let reply = match msg.body {
                    Some(body) if chat::is_chat(&body) => {
                        chat::respond(body, msg.request_id, session, shared, &mut typing).await
                    }
                    Some(body) if admin::is_admin(&body) => {
                        Some(admin::respond(body, session, shared).await)
                    }
                    Some(body) if profiles::is_profile(&body) => {
                        Some(profiles::respond(body, session, shared).await)
                    }
                    Some(body) if e2e::is_e2e(&body) => {
                        e2e::respond(body, msg.request_id, session, shared).await
                    }
                    body => handle(body, msg.request_id, session, shared),
                };
                if let Some(reply) = reply {
                    control.send(msg.request_id, reply).await?;
                }
            }
        }
    }
}

/// Revokes the session token, answers `Ok` and finishes the control stream.
async fn logout(
    control: &mut Control,
    request_id: u64,
    session: u32,
    shared: &Shared,
) -> Result<(), Fail> {
    let revoked = match shared.token_hash(session) {
        Some(hash) => shared
            .db
            .call(move |conn| accounts::revoke_session(conn, &hash))
            .await
            .map(|_| ()),
        None => Ok(()),
    };
    let reply = match revoked {
        Ok(()) => Out::Ok(pb::Ok {}),
        Err(error) => {
            warn!(%error, "cannot revoke a session token");
            error_body(pb::ErrorCode::Internal, "internal error")
        }
    };
    control.send(request_id, reply).await?;
    control.flush(FLUSH_TIMEOUT).await;
    Ok(())
}

/// Makes a Member invitation for a user holding `MANAGE_USERS`.
async fn create_invite(session: u32, shared: &Shared) -> Out {
    let Some(user_id) = shared.user_id(session) else {
        return error_body(pb::ErrorCode::Internal, "internal error");
    };
    let allowed = shared
        .db
        .call(move |conn| perm::user_permissions(conn, user_id, None))
        .await
        .map(|bits| bits & vocal_protocol::perm::MANAGE_USERS != 0);
    match allowed {
        Ok(true) => {}
        Ok(false) => return error_body(pb::ErrorCode::Forbidden, "missing permission"),
        Err(error) => {
            warn!(%error, "cannot read permissions");
            return error_body(pb::ErrorCode::Internal, "internal error");
        }
    }
    match invites::create(&shared.db, &shared.base_url, Some(user_id), perm::MEMBER).await {
        Ok(invite) => {
            info!(user_id, "invitation created");
            Out::InviteCreated(pb::InviteCreated {
                url: invite.url,
                expires_at_ms: invite.expires_at_ms,
            })
        }
        Err(error) => {
            warn!(%error, "cannot create an invitation");
            error_body(pb::ErrorCode::Internal, "internal error")
        }
    }
}

/// Reply to one control message of an authenticated session; `None` if it is already queued.
fn handle(body: Option<In>, request_id: u64, session: u32, shared: &Shared) -> Option<Out> {
    let reply = match body {
        Some(In::Ping(ping)) => Out::Pong(pb::Pong {
            client_time_ms: ping.client_time_ms,
        }),
        Some(In::JoinVoice(join)) => match shared.join(session, join.channel_id, request_id) {
            Join::Joined => return None,
            Join::NotFound => error_body(pb::ErrorCode::NotFound, "unknown channel"),
            Join::Forbidden => error_body(pb::ErrorCode::Forbidden, "missing permission"),
        },
        Some(In::LeaveVoice(_)) => {
            shared.leave(session);
            Out::Ok(pb::Ok {})
        }
        Some(In::Kick(kick)) => match shared.kick(session, kick.session_id, kick.scope()) {
            KickResult::Kicked => Out::Ok(pb::Ok {}),
            KickResult::BadRequest => error_body(pb::ErrorCode::BadRequest, "invalid kick"),
            KickResult::Forbidden => error_body(pb::ErrorCode::Forbidden, "missing permission"),
            KickResult::NotFound => error_body(pb::ErrorCode::NotFound, "unknown member"),
        },
        Some(In::SetVoiceState(state)) => {
            shared.set_voice_state(session, state.muted, state.deafened);
            Out::Ok(pb::Ok {})
        }
        Some(In::Hello(_) | In::PasswordAuth(_) | In::TokenAuth(_)) => {
            error_body(pb::ErrorCode::BadRequest, "already authenticated")
        }
        _ => error_body(pb::ErrorCode::BadRequest, "not supported"),
    };
    Some(reply)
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

fn reject_stream(mut send: SendStream, mut recv: RecvStream) {
    // Both only fail if the stream is already closed.
    let _ = send.reset(STREAM_REJECTED);
    let _ = recv.stop(STREAM_REJECTED);
}

fn error_body(code: pb::ErrorCode, message: &str) -> Out {
    Out::Error(pb::Error {
        code: code.into(),
        message: message.to_owned(),
    })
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
                if control
                    .send(request_id, error_body(code, reason))
                    .await
                    .is_ok()
                {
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
