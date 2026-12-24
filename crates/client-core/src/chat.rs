//! The end-to-end encrypted chat (`docs/spec/06-security.md`, `03-protocol.md`): the device's
//! MLS groups, message encryption, key backups, catch-up and unread counts, over the encrypted
//! local store given by the application.
//!
//! Every chat operation and every event from the server goes through one lock, in order: the
//! server's events are applied in `seq` order between operations, never during one.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use tokio::sync::{Notify, mpsc};
use tracing::{debug, warn};
use vocal_e2e::{
    AccountSecret, BackupKey, ContentKey, Device, E2eError, IdentityBook, LocalStore,
    RecoveryPhrase, body_hash, decrypt_content, encrypt_content, open_backup, seal_backup,
};
use vocal_protocol::pacing::Pacer;
use vocal_protocol::pb::{self, client_message::Body as Out, server_message::Body as In};
use zeroize::Zeroizing;

use crate::connection::{Client, Session, expect_ok, lock, server_error};
use crate::files::{self, Expected, OutgoingFile, Progress, ReceivedFile};
use crate::identity::{LoginPassword, PasswordStatus};
use crate::{ClientError, ClientEvent};

/// Attempts of an operation that the server can refuse with `CONFLICT` (another commit won the
/// epoch, or a removal is pending): each one first applies what the server sent meanwhile.
pub(crate) const ATTEMPTS: usize = 5;
/// Key backups per `PutKeyBackups` (the server's limit).
const BACKUPS_PER_REQUEST: usize = 500;
/// Messages per `GetHistory` page.
const HISTORY_PAGE: u32 = 50;

/// Where the chat keeps its state, and the device's name for the account's device list.
#[derive(Clone)]
pub struct ChatOptions {
    /// The encrypted local store (created if missing).
    pub store_path: PathBuf,
    /// The store's key, kept by the application in the system's credential store.
    pub store_key: Zeroizing<[u8; 32]>,
    pub device_name: String,
    /// Paces every upload (decision D9): share one between the connections of the
    /// application so they keep to one limit together.
    pub upload_pacer: Arc<Pacer>,
}

impl fmt::Debug for ChatOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChatOptions")
            .field("store_path", &self.store_path)
            .field("device_name", &self.device_name)
            .finish_non_exhaustive()
    }
}

/// Whether this device can use the chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityStatus {
    /// Not checked with the server yet.
    Unknown,
    /// The account has no identity: [`Client::create_identity`].
    NeedsSetup,
    /// The account has one this device does not hold: [`Client::unlock_identity`] with the
    /// chat password, [`Client::recover_identity`] with the
    /// recovery phrase of an older account, or [`Client::reset_identity`] without either.
    NeedsRecovery,
    Ready,
}

/// A message to send.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Draft {
    /// Markdown, 4000 characters at most.
    pub text: String,
    /// 0 = not a reply.
    pub reply_to: u64,
    /// Mentioned user ids (visible to the server).
    pub mentions: Vec<u64>,
    /// Attachments: each is encrypted and uploaded before the message is sent.
    pub files: Vec<OutgoingFile>,
}

/// What a message says, once decrypted.
#[derive(Clone, PartialEq)]
pub enum ChatBody {
    Content(pb::MessageContent),
    Deleted,
    /// Sent before this device could read the channel, or not decryptable.
    Unreadable,
}

/// Never prints the text or the attachments.
impl fmt::Debug for ChatBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ChatBody::Content(_) => f.write_str("Content(redacted)"),
            ChatBody::Deleted => f.write_str("Deleted"),
            ChatBody::Unreadable => f.write_str("Unreadable"),
        }
    }
}

/// One message. [`ClientEvent::Chat`] gives the latest version of a message: the application
/// replaces what it shows for that id.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatItem {
    pub id: u64,
    pub channel_id: u64,
    /// The author as the encryption authenticated it (checked against the server's).
    pub author_id: u64,
    pub author_device_id: u64,
    /// Event number of this version, for [`Client::mark_read`]; 0 for a message that came
    /// from [`Client::load_history`].
    pub seq: u64,
    pub reply_to: u64,
    pub created_at_ms: i64,
    pub edited_at_ms: i64,
    pub mentions: Vec<u64>,
    pub file_ids: Vec<u64>,
    pub body: ChatBody,
}

/// A page of [`Client::load_history`], oldest first.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatPage {
    pub items: Vec<ChatItem>,
    /// Older messages remain: ask again with the first item's id.
    pub has_more: bool,
}

// ---------------------------------------------------------------- inbox

/// What the connection hands to the chat, in the order it arrived.
pub(crate) enum Push {
    /// A new authenticated session, with its first `ServerState`.
    Connected(Arc<Session>, pb::ServerState),
    State(pb::ServerState),
    Event(pb::MessageEvent),
    ReadState(pb::ReadState),
}

/// Unbounded on purpose: the connection's reader must never wait for the chat, which may be
/// waiting for a reply that this reader delivers. The server limits what a session receives.
#[derive(Default)]
pub(crate) struct Inbox {
    queue: Mutex<VecDeque<Push>>,
    notify: Notify,
}

impl Inbox {
    pub(crate) fn push(&self, push: Push) {
        lock(&self.queue).push_back(push);
        self.notify.notify_one();
    }

    /// The next push, unless it starts a new session (the chat task handles those).
    fn pop_event(&self) -> Option<Push> {
        let mut queue = lock(&self.queue);
        match queue.front() {
            None | Some(Push::Connected(..)) => None,
            Some(_) => queue.pop_front(),
        }
    }

    fn pop(&self) -> Option<Push> {
        lock(&self.queue).pop_front()
    }
}

// ---------------------------------------------------------------- local records

/// This account's identity, as this device holds it.
#[derive(Clone, PartialEq, prost::Message)]
pub(crate) struct LocalOwn {
    #[prost(uint64, tag = "1")]
    pub(crate) user_id: u64,
    #[prost(bytes = "vec", tag = "2")]
    pub(crate) public_key: Vec<u8>,
    #[prost(bytes = "vec", tag = "3")]
    pub(crate) backup_key: Vec<u8>,
    /// Empty on a device set up by 0.3.0-rc.1.
    #[prost(bytes = "vec", tag = "4")]
    pub(crate) secret: Vec<u8>,
}

/// What this device knows of one message.
#[derive(Clone, PartialEq, prost::Message)]
pub(crate) struct LocalMessage {
    #[prost(uint64, tag = "1")]
    pub(crate) channel_id: u64,
    #[prost(uint64, tag = "2")]
    pub(crate) author_id: u64,
    #[prost(bytes = "vec", tag = "3")]
    pub(crate) author_device_key: Vec<u8>,
    #[prost(bytes = "vec", tag = "4")]
    pub(crate) content_key: Vec<u8>,
    #[prost(bytes = "vec", tag = "5")]
    pub(crate) body_hash: Vec<u8>,
    #[prost(uint64, repeated, tag = "6")]
    pub(crate) mentions: Vec<u64>,
    #[prost(message, optional, tag = "7")]
    pub(crate) content: Option<pb::MessageContent>,
}

/// Unread messages of others, by channel.
#[derive(Clone, PartialEq, prost::Message)]
pub(crate) struct LocalUnread {
    #[prost(message, repeated, tag = "1")]
    pub(crate) entries: Vec<UnreadEntry>,
}

#[derive(Clone, PartialEq, prost::Message)]
pub(crate) struct UnreadEntry {
    #[prost(uint64, tag = "1")]
    pub(crate) channel_id: u64,
    #[prost(uint64, tag = "2")]
    pub(crate) message_id: u64,
    #[prost(uint64, tag = "3")]
    pub(crate) seq: u64,
    #[prost(bool, tag = "4")]
    pub(crate) mention: bool,
}

/// The account's identity secrets this device keeps.
pub(crate) struct Own {
    pub(crate) user_id: u64,
    pub(crate) public_key: [u8; 32],
    pub(crate) backup_key: BackupKey,
    /// To set a new chat password without the old one; `None` on a device set up by
    /// 0.3.0-rc.1, until its user types the words or the password.
    pub(crate) secret: Option<AccountSecret>,
}

pub(crate) mod names {
    pub(crate) const OWN: &str = "chat/own";
    pub(crate) const BOOK: &str = "chat/identities";
    pub(crate) const PENDING: &str = "chat/identity-changes";
    pub(crate) const HISTORY_ID: &str = "chat/history-id";
    pub(crate) const SEQ: &str = "seq";
    pub(crate) const UNREAD: &str = "unread";
    /// Prefix of the application's own values ([`Client::local_value`]).
    pub(crate) const LOCAL: &str = "local/";
}

// ---------------------------------------------------------------- state

pub(crate) struct ChatState {
    pub(crate) device: Device,
    pub(crate) device_name: String,
    /// The password of this sign-in, refused as chat password.
    pub(crate) login: Option<LoginPassword>,
    /// The account's names and the server's host, too easy to guess in a chat password.
    pub(crate) known: BTreeSet<String>,
    pub(crate) events: mpsc::WeakSender<ClientEvent>,
    pub(crate) status: Arc<Mutex<IdentityStatus>>,
    pub(crate) inbox: Arc<Inbox>,
    /// The current session; `None` before the first connection.
    pub(crate) session: Option<Arc<Session>>,
    pub(crate) own: Option<Own>,
    /// Identity keys pinned per account: first seen, then each accepted change.
    pub(crate) book: BTreeMap<u64, [u8; 32]>,
    /// Identity changes not accepted yet: the new key.
    pub(crate) pending: BTreeMap<u64, [u8; 32]>,
    /// Hex of the server's `history_id`: prefix of the values that depend on it.
    pub(crate) history: String,
    /// Last applied event.
    pub(crate) last_seq: u64,
    /// Live events reach this session (its last `Sync` had no more).
    pub(crate) live: bool,
    /// Channels this account sees, and its permission bits in each.
    pub(crate) channels: BTreeMap<u64, u32>,
    /// Read positions (`ReadState`).
    pub(crate) read: BTreeMap<u64, u64>,
    pub(crate) unread: Vec<UnreadEntry>,
    /// Channels whose unread count changed since the last report.
    pub(crate) unread_changed: BTreeSet<u64>,
    /// `last_seq` or `unread` changed since they were saved.
    pub(crate) dirty: bool,
    /// Key backups waiting to be sent.
    pub(crate) backups: Vec<pb::KeyBackup>,
    /// Channels to enter or leave once the current events are applied.
    pub(crate) groups_dirty: bool,
}

/// The chat of one [`Client`].
pub(crate) struct Chat {
    pub(crate) state: tokio::sync::Mutex<ChatState>,
    inbox: Arc<Inbox>,
    status: Arc<Mutex<IdentityStatus>>,
    upload_pacer: Arc<Pacer>,
}

impl Chat {
    pub(crate) fn open(
        options: ChatOptions,
        login: Option<LoginPassword>,
        known: BTreeSet<String>,
        events: mpsc::WeakSender<ClientEvent>,
    ) -> Result<Chat, ClientError> {
        let store = LocalStore::open(&options.store_path, &options.store_key)?;
        let device = Device::open(store)?;
        let inbox = Arc::new(Inbox::default());
        let status = Arc::new(Mutex::new(IdentityStatus::Unknown));
        let upload_pacer = options.upload_pacer;
        let mut state = ChatState {
            device,
            device_name: options.device_name,
            login,
            known,
            events,
            status: status.clone(),
            inbox: inbox.clone(),
            session: None,
            own: None,
            book: BTreeMap::new(),
            pending: BTreeMap::new(),
            history: String::new(),
            last_seq: 0,
            live: false,
            channels: BTreeMap::new(),
            read: BTreeMap::new(),
            unread: Vec::new(),
            unread_changed: BTreeSet::new(),
            dirty: false,
            backups: Vec::new(),
            groups_dirty: false,
        };
        state.load()?;
        Ok(Chat {
            state: tokio::sync::Mutex::new(state),
            inbox,
            status,
            upload_pacer,
        })
    }

    pub(crate) fn inbox(&self) -> Arc<Inbox> {
        self.inbox.clone()
    }

    /// Applies what the connection hands over, until the client is dropped.
    pub(crate) async fn run(self: Arc<Self>) {
        loop {
            self.inbox.notify.notified().await;
            let mut state = self.state.lock().await;
            while let Some(push) = self.inbox.pop() {
                let result = match push {
                    Push::Connected(session, server_state) => {
                        state.connected(session, &server_state).await
                    }
                    other => state.apply_push(other).await,
                };
                if let Err(error) = result {
                    warn!(%error, "chat update failed");
                }
            }
            if let Err(error) = state.settle().await {
                warn!(%error, "chat update failed");
            }
        }
    }
}

impl ChatState {
    // ------------------------------------------------------------ store

    pub(crate) fn store(&self) -> &LocalStore {
        self.device.store()
    }

    fn get<M: prost::Message + Default>(&self, name: &str) -> Result<Option<M>, ClientError> {
        match self.store().get(name)? {
            Some(bytes) => M::decode(bytes.as_slice())
                .map(Some)
                .map_err(|_| ClientError::E2e(E2eError::Malformed)),
            None => Ok(None),
        }
    }

    fn put<M: prost::Message>(&self, name: &str, value: &M) -> Result<(), ClientError> {
        let bytes = Zeroizing::new(value.encode_to_vec());
        Ok(self.store().put(name, &bytes)?)
    }

    /// Name of a value that belongs to the server's current `history_id`.
    fn scoped(&self, name: &str) -> String {
        format!("h/{}/{name}", self.history)
    }

    fn message_name(&self, message_id: u64) -> String {
        self.scoped(&format!("m/{message_id}"))
    }

    pub(crate) fn message(&self, message_id: u64) -> Result<Option<LocalMessage>, ClientError> {
        self.get(&self.message_name(message_id))
    }

    pub(crate) fn save_message(
        &self,
        message_id: u64,
        record: &LocalMessage,
    ) -> Result<(), ClientError> {
        self.put(&self.message_name(message_id), record)
    }

    pub(crate) fn forget_message(&self, message_id: u64) -> Result<(), ClientError> {
        Ok(self.store().delete(&self.message_name(message_id))?)
    }

    fn load(&mut self) -> Result<(), ClientError> {
        if let Some(own) = self.get::<LocalOwn>(names::OWN)? {
            let public_key = key32(&own.public_key)?;
            let backup = Zeroizing::new(key32(&own.backup_key)?);
            let secret = if own.secret.is_empty() {
                None
            } else {
                let bytes = Zeroizing::new(key32(&own.secret)?);
                Some(AccountSecret::from_bytes(&bytes))
            };
            self.own = Some(Own {
                secret,
                user_id: own.user_id,
                public_key,
                backup_key: BackupKey::from_bytes(*backup),
            });
        }
        self.book = self.load_keys(names::BOOK)?;
        self.pending = self.load_keys(names::PENDING)?;
        if let Some(history) = self.store().get(names::HISTORY_ID)? {
            self.history = hex(&history);
            self.load_scoped()?;
        }
        Ok(())
    }

    /// The values of the current `history_id`.
    fn load_scoped(&mut self) -> Result<(), ClientError> {
        self.last_seq = match self.store().get(&self.scoped(names::SEQ))? {
            Some(bytes) => u64::from_be_bytes(
                bytes
                    .as_slice()
                    .try_into()
                    .map_err(|_| ClientError::E2e(E2eError::Malformed))?,
            ),
            None => 0,
        };
        self.unread = self
            .get::<LocalUnread>(&self.scoped(names::UNREAD))?
            .unwrap_or_default()
            .entries;
        Ok(())
    }

    fn load_keys(&self, name: &str) -> Result<BTreeMap<u64, [u8; 32]>, ClientError> {
        let Some(keys) = self.get::<pb::Identities>(name)? else {
            return Ok(BTreeMap::new());
        };
        keys.identities
            .into_iter()
            .map(|k| Ok((k.user_id, key32(&k.public_key)?)))
            .collect()
    }

    pub(crate) fn save_keys(&self) -> Result<(), ClientError> {
        let encode = |keys: &BTreeMap<u64, [u8; 32]>| pb::Identities {
            identities: keys
                .iter()
                .map(|(&user_id, key)| pb::IdentityKey {
                    user_id,
                    public_key: key.to_vec(),
                    changed_at_ms: 0,
                })
                .collect(),
        };
        self.put(names::BOOK, &encode(&self.book))?;
        self.put(names::PENDING, &encode(&self.pending))
    }

    pub(crate) fn save_own(&self) -> Result<(), ClientError> {
        match &self.own {
            Some(own) => {
                let backup = own.backup_key.to_bytes();
                self.put(
                    names::OWN,
                    &LocalOwn {
                        user_id: own.user_id,
                        public_key: own.public_key.to_vec(),
                        backup_key: backup.to_vec(),
                        secret: own
                            .secret
                            .as_ref()
                            .map(|s| s.to_bytes().to_vec())
                            .unwrap_or_default(),
                    },
                )
            }
            None => Ok(self.store().delete(names::OWN)?),
        }
    }

    /// Saves the sync position and the unread messages if they changed.
    fn save_progress(&mut self) -> Result<(), ClientError> {
        if !self.dirty {
            return Ok(());
        }
        self.store()
            .put(&self.scoped(names::SEQ), &self.last_seq.to_be_bytes())?;
        self.put(
            &self.scoped(names::UNREAD),
            &LocalUnread {
                entries: self.unread.clone(),
            },
        )?;
        self.dirty = false;
        Ok(())
    }

    /// Follows the server's `history_id`: after a restore, the sync position, the unread
    /// messages and the groups start again, and what was cached stays apart under the old
    /// value (decision D12).
    fn follow_history(&mut self, history_id: &[u8]) -> Result<(), ClientError> {
        let history = hex(history_id);
        if history == self.history {
            return Ok(());
        }
        let restored = !self.history.is_empty();
        self.store().put(names::HISTORY_ID, history_id)?;
        self.history = history;
        self.load_scoped()?;
        if restored {
            self.device.forget_groups()?;
            self.unread_changed.extend(self.channels.keys());
        }
        Ok(())
    }

    // ------------------------------------------------------------ server

    pub(crate) fn session(&self) -> Result<&Arc<Session>, ClientError> {
        self.session.as_ref().ok_or(ClientError::NotConnected)
    }

    pub(crate) fn user_id(&self) -> Result<u64, ClientError> {
        Ok(self.session()?.info.user_id)
    }

    /// A request on the current session. The future does not borrow the state, which is
    /// not `Sync` (its local store is a SQLite connection).
    pub(crate) fn request(
        &self,
        body: Out,
    ) -> impl Future<Output = Result<In, ClientError>> + Send + 'static {
        let session = self.session.clone();
        async move {
            session
                .ok_or(ClientError::NotConnected)?
                .request(body)
                .await
        }
    }

    pub(crate) fn emit(&self, event: ClientEvent) -> impl Future<Output = ()> + Send + 'static {
        let events = self.events.upgrade();
        async move {
            if let Some(events) = events {
                let _ = events.send(event).await;
            }
        }
    }

    pub(crate) fn status(&self) -> IdentityStatus {
        *lock(&self.status)
    }

    pub(crate) fn set_status(&self, status: IdentityStatus) {
        *lock(&self.status) = status;
    }

    pub(crate) fn require_ready(&self) -> Result<(), ClientError> {
        self.session()?;
        match self.status() {
            IdentityStatus::Ready => Ok(()),
            status => Err(ClientError::IdentityNotReady(status)),
        }
    }

    // ------------------------------------------------------------ sessions

    /// A new session: identity check, device registration, catch-up, then the groups.
    async fn connected(
        &mut self,
        session: Arc<Session>,
        server_state: &pb::ServerState,
    ) -> Result<(), ClientError> {
        self.live = false;
        self.follow_history(&session.info.history_id)?;
        self.known.extend(
            server_state
                .members
                .iter()
                .filter(|m| m.session_id == session.info.session_id)
                .map(|m| m.display_name.clone()),
        );
        self.session = Some(session);
        self.set_channels(server_state);
        self.set_status(IdentityStatus::Unknown);
        let status = self.check_identity().await?;
        self.set_status(status);
        if status == IdentityStatus::Ready {
            self.start().await
        } else {
            self.emit(ClientEvent::IdentityNeeded(status)).await;
            Ok(())
        }
    }

    /// With the identity ready: registers the device, catches up, enters the groups.
    pub(crate) async fn start(&mut self) -> Result<(), ClientError> {
        if !self.register_device().await? {
            return Ok(());
        }
        let read = match self.request(Out::GetReadState(pb::GetReadState {})).await? {
            In::ReadState(read) => read,
            In::Error(error) => return Err(server_error(error)),
            _ => return Err(ClientError::Unexpected("expected ReadState")),
        };
        self.read.clear();
        self.apply_read_state(&read);
        self.unread_changed.extend(self.channels.keys());
        self.catch_up().await?;
        self.groups_dirty = true;
        self.settle().await?;
        self.emit(ClientEvent::ChatReady).await;
        Ok(())
    }

    /// The channels of a `ServerState`; groups follow once the events are applied.
    fn set_channels(&mut self, state: &pb::ServerState) {
        self.channels = state
            .channels
            .iter()
            .filter(|c| c.my_permissions & vocal_protocol::perm::VIEW_CHANNEL != 0)
            .map(|c| (c.id, c.my_permissions))
            .collect();
        self.groups_dirty = true;
    }

    pub(crate) async fn apply_push(&mut self, push: Push) -> Result<(), ClientError> {
        match push {
            Push::Connected(..) => Ok(()),
            Push::State(state) => {
                self.set_channels(&state);
                Ok(())
            }
            Push::ReadState(read) => {
                self.apply_read_state(&read);
                Ok(())
            }
            Push::Event(event) => {
                if self.status() == IdentityStatus::Ready {
                    self.apply_event(event).await
                } else {
                    Ok(())
                }
            }
        }
    }

    /// Applies the events received so far (not a new session's).
    pub(crate) async fn drain(&mut self) -> Result<(), ClientError> {
        while let Some(push) = self.inbox.pop_event() {
            self.apply_push(push).await?;
        }
        self.finish_batch().await
    }

    /// After a run of events: saves, sends backups, reports unread counts, then enters or
    /// leaves groups.
    pub(crate) async fn settle(&mut self) -> Result<(), ClientError> {
        self.finish_batch().await?;
        if self.groups_dirty && self.live && self.status() == IdentityStatus::Ready {
            self.groups_dirty = false;
            self.follow_groups().await?;
            self.finish_batch().await?;
        }
        Ok(())
    }

    pub(crate) async fn finish_batch(&mut self) -> Result<(), ClientError> {
        self.save_progress()?;
        self.flush_backups().await;
        self.report_unread().await;
        Ok(())
    }

    // ------------------------------------------------------------ groups

    /// Enters the group of every visible channel and forgets those of hidden ones.
    async fn follow_groups(&mut self) -> Result<(), ClientError> {
        for channel_id in self.device.group_channels() {
            if !self.channels.contains_key(&channel_id) {
                self.device.forget_group(channel_id)?;
                self.unread.retain(|e| e.channel_id != channel_id);
                self.dirty = true;
                self.unread_changed.insert(channel_id);
            }
        }
        let missing: Vec<u64> = self
            .channels
            .keys()
            .copied()
            .filter(|&c| !self.device.has_group(c))
            .collect();
        for channel_id in missing {
            if let Err(error) = self.enter(channel_id).await {
                warn!(channel_id, %error, "cannot enter the channel's group");
            }
        }
        Ok(())
    }

    /// Joins the channel's group by external commit, or creates it.
    pub(crate) async fn enter(&mut self, channel_id: u64) -> Result<(), ClientError> {
        for _ in 0..ATTEMPTS {
            let reply = self
                .request(Out::GetGroupInfo(pb::GetGroupInfo { channel_id }))
                .await?;
            let (request, created) = match reply {
                In::GroupInfo(info) => {
                    let commit = self
                        .with_book(|device, book| {
                            device.join_external(channel_id, &info.group_info, book)
                        })
                        .await?;
                    let request = Out::Commit(pb::Commit {
                        channel_id,
                        epoch: commit.epoch,
                        commit: commit.commit,
                        group_info: commit.group_info,
                    });
                    (request, false)
                }
                In::Error(error) if error.code() == pb::ErrorCode::NotFound => {
                    let sender = self.session()?.info.external_sender.clone();
                    let creation = self.device.create_group(channel_id, &sender)?;
                    let request = Out::CreateGroup(pb::CreateGroup {
                        channel_id,
                        group_info: creation.group_info,
                    });
                    (request, true)
                }
                In::Error(error) => return Err(server_error(error)),
                _ => return Err(ClientError::Unexpected("expected GroupInfo")),
            };
            match self.request(request).await {
                Ok(In::Ok(_)) => {
                    debug!(channel_id, created, "entered the channel's group");
                    return Ok(());
                }
                Ok(In::Error(error)) if error.code() == pb::ErrorCode::Conflict => {
                    self.device.forget_group(channel_id)?;
                    self.drain().await?;
                }
                Ok(other) => {
                    self.device.forget_group(channel_id)?;
                    return Err(match other {
                        In::Error(error) => server_error(error),
                        _ => ClientError::Unexpected("expected Ok"),
                    });
                }
                Err(error) => {
                    self.device.forget_group(channel_id)?;
                    return Err(error);
                }
            }
        }
        Err(ClientError::Conflict)
    }

    /// Commits the removals the server proposed. `Ok(false)`: another commit won the epoch,
    /// apply the events and try again.
    pub(crate) async fn commit_pending(&mut self, channel_id: u64) -> Result<bool, ClientError> {
        let Some(commit) = self.device.commit_pending(channel_id)? else {
            return Ok(true);
        };
        let reply = self
            .request(Out::Commit(pb::Commit {
                channel_id,
                epoch: commit.epoch,
                commit: commit.commit,
                group_info: commit.group_info,
            }))
            .await;
        match reply {
            Ok(In::Ok(_)) => {
                for change in self.device.confirm_commit(channel_id)? {
                    self.emit(ClientEvent::Membership { channel_id, change })
                        .await;
                }
                Ok(true)
            }
            Ok(In::Error(error)) if error.code() == pb::ErrorCode::Conflict => {
                debug!(channel_id, "another commit won the epoch");
                self.device.discard_commit(channel_id)?;
                Ok(false)
            }
            Ok(other) => {
                self.device.discard_commit(channel_id)?;
                Err(match other {
                    In::Error(error) => server_error(error),
                    _ => ClientError::Unexpected("expected Ok"),
                })
            }
            Err(error) => {
                self.device.discard_commit(channel_id)?;
                Err(error)
            }
        }
    }

    /// Runs `f` with the pinned identity keys; the keys of accounts it needed and did not
    /// have are fetched from the server and pinned, then `f` runs again.
    pub(crate) async fn with_book<T>(
        &mut self,
        mut f: impl FnMut(&mut Device, &dyn IdentityBook) -> Result<T, E2eError>,
    ) -> Result<T, ClientError> {
        for _ in 0..ATTEMPTS {
            let missing = {
                let book = Lookup {
                    book: &self.book,
                    pending: &self.pending,
                    missing: std::cell::RefCell::new(BTreeSet::new()),
                };
                match f(&mut self.device, &book) {
                    Err(E2eError::UncertifiedMember) if !book.missing.borrow().is_empty() => {
                        book.missing.take()
                    }
                    result => return result.map_err(ClientError::from),
                }
            };
            self.learn(missing.into_iter().collect()).await?;
        }
        Err(ClientError::E2e(E2eError::UncertifiedMember))
    }

    /// Pins the identity keys of accounts seen for the first time.
    pub(crate) async fn learn(&mut self, user_ids: Vec<u64>) -> Result<(), ClientError> {
        let reply = self
            .request(Out::GetIdentities(pb::GetIdentities { user_ids }))
            .await?;
        let identities = match reply {
            In::Identities(identities) => identities,
            In::Error(error) => return Err(server_error(error)),
            _ => return Err(ClientError::Unexpected("expected Identities")),
        };
        let mut learnt = false;
        for identity in identities.identities {
            if let Ok(key) = key32(&identity.public_key)
                && !self.book.contains_key(&identity.user_id)
            {
                self.book.insert(identity.user_id, key);
                learnt = true;
            }
        }
        if learnt {
            self.save_keys()?;
        }
        Ok(())
    }

    // ------------------------------------------------------------ sending

    /// Sends an application message to the channel's group, committing pending removals
    /// first; `build` makes the request from the MLS message.
    pub(crate) async fn send_application(
        &mut self,
        channel_id: u64,
        content_key: &ContentKey,
        hash: &[u8; 32],
        build: impl Fn(Vec<u8>) -> Out,
    ) -> Result<pb::MessageEvent, ClientError> {
        for _ in 0..ATTEMPTS {
            self.drain().await?;
            if !self.device.has_group(channel_id) {
                self.enter(channel_id).await?;
                continue;
            }
            if !self.commit_pending(channel_id).await? {
                continue;
            }
            let mls_message = self.device.encrypt(channel_id, content_key, hash)?;
            match self.request(build(mls_message)).await? {
                In::MessageEvent(event) => return Ok(event),
                In::Error(error) if error.code() == pb::ErrorCode::Conflict => {
                    debug!(channel_id, "message refused at this epoch, catching up");
                }
                In::Error(error) => return Err(server_error(error)),
                _ => return Err(ClientError::Unexpected("expected MessageEvent")),
            }
        }
        Err(ClientError::Conflict)
    }

    /// Keeps what this device sent: its key, for this device and as a backup.
    pub(crate) async fn sent(
        &mut self,
        event: &pb::MessageEvent,
        content_key: &ContentKey,
        hash: [u8; 32],
        content: pb::MessageContent,
    ) -> Result<ChatItem, ClientError> {
        let Some(pb::message_event::Event::Message(message)) = &event.event else {
            return Err(ClientError::Unexpected("expected a message"));
        };
        let record = LocalMessage {
            channel_id: message.channel_id,
            author_id: message.author_id,
            author_device_key: self.device.public_key().to_vec(),
            content_key: content_key.as_bytes().to_vec(),
            body_hash: hash.to_vec(),
            mentions: message.mentions.clone(),
            content: Some(content),
        };
        self.save_message(message.id, &record)?;
        self.queue_backup(message.id, &record)?;
        self.flush_backups().await;
        Ok(item(message, event.seq, record_body(&record)))
    }

    // ------------------------------------------------------------ backups

    pub(crate) fn queue_backup(
        &mut self,
        message_id: u64,
        record: &LocalMessage,
    ) -> Result<(), ClientError> {
        let Some(own) = &self.own else {
            return Ok(());
        };
        let payload = pb::KeyBackupPayload {
            content_key: record.content_key.clone(),
            body_hash: record.body_hash.clone(),
            author_id: record.author_id,
            author_device_key: record.author_device_key.clone(),
        };
        let encrypted_key = seal_backup(&own.backup_key, message_id, record.channel_id, &payload)?;
        self.backups.push(pb::KeyBackup {
            message_id,
            encrypted_key,
        });
        Ok(())
    }

    /// Sends the waiting key backups; kept for the next try if the server cannot be reached.
    async fn flush_backups(&mut self) {
        while !self.backups.is_empty() {
            let count = self.backups.len().min(BACKUPS_PER_REQUEST);
            let batch: Vec<pb::KeyBackup> = self.backups.drain(..count).collect();
            let reply = self
                .request(Out::PutKeyBackups(pb::PutKeyBackups {
                    backups: batch.clone(),
                }))
                .await;
            match reply.and_then(expect_ok) {
                Ok(()) => {}
                Err(ClientError::Server { code, .. }) => {
                    warn!(?code, count, "key backups refused");
                }
                Err(error) => {
                    debug!(%error, "key backups not sent yet");
                    self.backups.splice(0..0, batch);
                    return;
                }
            }
        }
    }

    // ------------------------------------------------------------ history

    /// A page of the channel's history before `before` (0 = the latest), read with this
    /// device's keys or the account's key backups.
    pub(crate) async fn history(
        &mut self,
        channel_id: u64,
        before: u64,
    ) -> Result<ChatPage, ClientError> {
        let reply = self
            .request(Out::GetHistory(pb::GetHistory {
                channel_id,
                before_message_id: before,
                limit: HISTORY_PAGE,
            }))
            .await?;
        let history = match reply {
            In::History(history) => history,
            In::Error(error) => return Err(server_error(error)),
            _ => return Err(ClientError::Unexpected("expected History")),
        };
        let mut items = Vec::with_capacity(history.messages.len());
        for message in &history.messages {
            let body = self.read_with_backup(message)?;
            items.push(item(message, 0, body));
        }
        Ok(ChatPage {
            items,
            has_more: history.has_more,
        })
    }

    /// A history message: from this device's record, else from the key backup, whose author
    /// and hash must match the message.
    fn read_with_backup(&self, message: &pb::ChatMessage) -> Result<ChatBody, ClientError> {
        if message.deleted {
            return Ok(ChatBody::Deleted);
        }
        let hash = body_hash(&message.ciphertext);
        if let Some(record) = self.message(message.id)?
            && record.body_hash == hash
            && record.author_id == message.author_id
        {
            return Ok(record_body(&record));
        }
        let Some(own) = &self.own else {
            return Ok(ChatBody::Unreadable);
        };
        if message.key_backup.is_empty() {
            return Ok(ChatBody::Unreadable);
        }
        let Ok(payload) = open_backup(
            &own.backup_key,
            message.id,
            message.channel_id,
            &message.key_backup,
        ) else {
            return Ok(ChatBody::Unreadable);
        };
        if payload.body_hash != hash || payload.author_id != message.author_id {
            return Ok(ChatBody::Unreadable);
        }
        let Ok(key) = ContentKey::from_slice(&payload.content_key) else {
            return Ok(ChatBody::Unreadable);
        };
        let Ok(content) = decrypt_content(&key, &message.ciphertext) else {
            return Ok(ChatBody::Unreadable);
        };
        let record = LocalMessage {
            channel_id: message.channel_id,
            author_id: payload.author_id,
            author_device_key: payload.author_device_key,
            content_key: payload.content_key,
            body_hash: payload.body_hash,
            mentions: message.mentions.clone(),
            content: Some(content),
        };
        self.save_message(message.id, &record)?;
        Ok(record_body(&record))
    }
}

/// Identity keys for `vocal-e2e`: the pinned key, or the new key of a change not accepted
/// yet (handshakes still apply; sending waits for the acceptance). Records the accounts it
/// does not know.
struct Lookup<'a> {
    book: &'a BTreeMap<u64, [u8; 32]>,
    pending: &'a BTreeMap<u64, [u8; 32]>,
    missing: std::cell::RefCell<BTreeSet<u64>>,
}

impl IdentityBook for Lookup<'_> {
    fn identity_key(&self, user_id: u64) -> Option<[u8; 32]> {
        let key = self
            .pending
            .get(&user_id)
            .or_else(|| self.book.get(&user_id))
            .copied();
        if key.is_none() {
            self.missing.borrow_mut().insert(user_id);
        }
        key
    }
}

pub(crate) fn key32(bytes: &[u8]) -> Result<[u8; 32], ClientError> {
    bytes
        .try_into()
        .map_err(|_| ClientError::E2e(E2eError::BadKey))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn record_body(record: &LocalMessage) -> ChatBody {
    match &record.content {
        Some(content) => ChatBody::Content(content.clone()),
        None => ChatBody::Unreadable,
    }
}

pub(crate) fn item(message: &pb::ChatMessage, seq: u64, body: ChatBody) -> ChatItem {
    ChatItem {
        id: message.id,
        channel_id: message.channel_id,
        author_id: message.author_id,
        author_device_id: message.author_device_id,
        seq,
        reply_to: message.reply_to,
        created_at_ms: message.created_at_ms,
        edited_at_ms: message.edited_at_ms,
        mentions: message.mentions.clone(),
        file_ids: message.file_ids.clone(),
        body,
    }
}

// ---------------------------------------------------------------- client API

impl Client {
    fn chat(&self) -> Result<&Arc<Chat>, ClientError> {
        self.chat.as_ref().ok_or(ClientError::ChatDisabled)
    }

    /// Whether this device can use the chat; [`ClientEvent::IdentityNeeded`] tells when it
    /// cannot.
    pub fn identity_status(&self) -> IdentityStatus {
        self.chat
            .as_ref()
            .map_or(IdentityStatus::Unknown, |chat| *lock(&chat.status))
    }

    /// Sends a message; it is reported as [`ClientEvent::Chat`] too. Returns its id.
    ///
    /// Its files are prepared, encrypted and uploaded first, one after the other, paced by
    /// [`ChatOptions::upload_pacer`]; dropping the future cancels the upload in progress.
    pub async fn send_message(&self, channel_id: u64, draft: Draft) -> Result<u64, ClientError> {
        self.send_message_with_progress(channel_id, draft, Progress::default())
            .await
    }

    /// [`Client::send_message`], reporting the upload of its files to `progress`.
    pub async fn send_message_with_progress(
        &self,
        channel_id: u64,
        mut draft: Draft,
        progress: Progress,
    ) -> Result<u64, ClientError> {
        let chat = self.chat()?;
        let mut attachments = Vec::with_capacity(draft.files.len());
        if !draft.files.is_empty() {
            match self.identity_status() {
                IdentityStatus::Ready => {}
                status => return Err(ClientError::IdentityNotReady(status)),
            }
            let session = self.live()?;
            progress.start(draft.files.iter().map(|f| f.bytes.len() as u64).sum());
            for file in std::mem::take(&mut draft.files) {
                let size = file.bytes.len() as u64;
                let attachment = files::attach(
                    session.connection(),
                    &chat.upload_pacer,
                    channel_id,
                    file,
                    &progress,
                )
                .await?;
                progress.file_done(size);
                attachments.push(attachment);
            }
        }
        let file_ids: Vec<u64> = attachments
            .iter()
            .flat_map(|a| [a.file_id, a.thumbnail_file_id])
            .filter(|&id| id != 0)
            .collect();
        let mut state = chat.state.lock().await;
        state.require_ready()?;
        let content = pb::MessageContent {
            text: draft.text,
            attachments,
        };
        let (content_key, ciphertext) = encrypt_content(&content)?;
        let hash = body_hash(&ciphertext);
        let event = state
            .send_application(channel_id, &content_key, &hash, |mls_message| {
                Out::SendMessage(pb::SendMessage {
                    channel_id,
                    reply_to: draft.reply_to,
                    file_ids: file_ids.clone(),
                    mls_message,
                    ciphertext: ciphertext.clone(),
                    mentions: draft.mentions.clone(),
                })
            })
            .await?;
        let item = state.sent(&event, &content_key, hash, content).await?;
        let id = item.id;
        state.emit(ClientEvent::Chat(item)).await;
        Ok(id)
    }

    /// Uploads bytes into `channel_id` as they are, paced by `pacer`, and returns the file id.
    /// For measurements (`vocal-cli bench`): the bytes must already be encrypted, no message
    /// refers to the file and the server deletes it after a while. Needs no chat session.
    /// Hidden from the documentation: application code must go through `send_message`.
    #[doc(hidden)]
    pub async fn upload_blob(
        &self,
        channel_id: u64,
        blob: &[u8],
        pacer: &Pacer,
    ) -> Result<u64, ClientError> {
        let session = self.live()?;
        files::upload(session.connection(), pacer, channel_id, blob, |_| {}).await
    }

    /// Downloads and decrypts a file of a message, then checks its type from its bytes.
    /// Nothing is returned before the whole file is decrypted and its tag checked.
    pub async fn download_file(
        &self,
        attachment: &pb::ContentAttachment,
    ) -> Result<ReceivedFile, ClientError> {
        self.chat()?;
        let session = self.live()?;
        let bytes = files::download(
            session.connection(),
            attachment.file_id,
            &attachment.file_key,
            Expected::Exactly(attachment.size),
        )
        .await?;
        Ok(files::received(bytes))
    }

    /// The thumbnail of a file of a message: `None` when it has none, or when the bytes are
    /// not a WebP of 800 px at most (they are then never shown).
    pub async fn download_thumbnail(
        &self,
        attachment: &pb::ContentAttachment,
    ) -> Result<Option<Vec<u8>>, ClientError> {
        self.chat()?;
        if attachment.thumbnail_file_id == 0 {
            return Ok(None);
        }
        let session = self.live()?;
        let bytes = files::download(
            session.connection(),
            attachment.thumbnail_file_id,
            &attachment.thumbnail_key,
            Expected::AtMost(files::MAX_THUMBNAIL_DOWNLOAD),
        )
        .await?;
        Ok(vocal_e2e::media::is_valid_thumbnail(&bytes).then_some(bytes))
    }

    /// Replaces the text of one of this account's messages; mentions and attachments stay.
    pub async fn edit_message(&self, message_id: u64, text: String) -> Result<(), ClientError> {
        let mut state = self.chat()?.state.lock().await;
        state.require_ready()?;
        let user_id = state.user_id()?;
        let record = state
            .message(message_id)?
            .filter(|r| r.author_id == user_id)
            .ok_or(ClientError::UnknownMessage(message_id))?;
        let mut content = record.content.clone().unwrap_or_default();
        content.text = text;
        let (content_key, ciphertext) = encrypt_content(&content)?;
        let hash = body_hash(&ciphertext);
        let mentions = record.mentions.clone();
        let event = state
            .send_application(record.channel_id, &content_key, &hash, |mls_message| {
                Out::EditMessage(pb::EditMessage {
                    message_id,
                    mls_message,
                    ciphertext: ciphertext.clone(),
                    mentions: mentions.clone(),
                })
            })
            .await?;
        let item = state.sent(&event, &content_key, hash, content).await?;
        state.emit(ClientEvent::Chat(item)).await;
        Ok(())
    }

    /// Deletes a message: this account's own, or any with `MANAGE_MESSAGES`.
    pub async fn delete_message(&self, message_id: u64) -> Result<(), ClientError> {
        let state = self.chat()?.state.lock().await;
        state.require_ready()?;
        let reply = state
            .request(Out::DeleteMessage(pb::DeleteMessage { message_id }))
            .await?;
        let message = match reply {
            In::MessageEvent(pb::MessageEvent {
                event: Some(pb::message_event::Event::Message(message)),
                ..
            }) => message,
            In::Error(error) => return Err(server_error(error)),
            _ => return Err(ClientError::Unexpected("expected MessageEvent")),
        };
        state.forget_message(message_id)?;
        state
            .emit(ClientEvent::ChatDeleted {
                channel_id: message.channel_id,
                message_id,
            })
            .await;
        Ok(())
    }

    /// Messages of a channel before `before` (0 = the latest), since this account arrived in
    /// it.
    pub async fn load_history(
        &self,
        channel_id: u64,
        before: u64,
    ) -> Result<ChatPage, ClientError> {
        let mut state = self.chat()?.state.lock().await;
        state.require_ready()?;
        state.history(channel_id, before).await
    }

    /// Marks the channel read up to the event `seq`, for every device of the account.
    pub async fn mark_read(&self, channel_id: u64, seq: u64) -> Result<(), ClientError> {
        let mut state = self.chat()?.state.lock().await;
        state.session()?;
        expect_ok(
            state
                .request(Out::MarkRead(pb::MarkRead {
                    channel_id,
                    last_read_seq: seq,
                }))
                .await?,
        )?;
        state.apply_read_state(&pb::ReadState {
            channels: vec![pb::ChannelRead {
                channel_id,
                last_read_seq: seq,
            }],
        });
        state.finish_batch().await
    }

    /// Tells the channel's other viewers that this user is typing (at most every 3 s).
    pub async fn typing(&self, channel_id: u64) -> Result<(), ClientError> {
        let session = self.chat()?.state.lock().await.session()?.clone();
        session
            .send_only(Out::Typing(pb::Typing { channel_id }))
            .await
    }

    /// A value the application keeps in the encrypted local store (drafts, for example).
    pub async fn local_value(&self, name: &str) -> Result<Option<Vec<u8>>, ClientError> {
        let state = self.chat()?.state.lock().await;
        let value = state.store().get(&format!("{}{name}", names::LOCAL))?;
        Ok(value.map(|v| v.to_vec()))
    }

    /// Keeps a value in the encrypted local store, or erases it with `None`.
    pub async fn set_local_value(
        &self,
        name: &str,
        value: Option<Vec<u8>>,
    ) -> Result<(), ClientError> {
        let state = self.chat()?.state.lock().await;
        let name = format!("{}{name}", names::LOCAL);
        match value {
            Some(value) => state.store().put(&name, &Zeroizing::new(value))?,
            None => state.store().delete(&name)?,
        }
        Ok(())
    }

    /// The account's devices.
    pub async fn devices(&self) -> Result<Vec<pb::DeviceInfo>, ClientError> {
        let state = self.chat()?.state.lock().await;
        match state.request(Out::ListDevices(pb::ListDevices {})).await? {
            In::DeviceList(list) => Ok(list.devices),
            In::Error(error) => Err(server_error(error)),
            _ => Err(ClientError::Unexpected("expected DeviceList")),
        }
    }

    /// Revokes one of the account's devices: the server removes it from every group.
    pub async fn revoke_device(&self, device_id: u64) -> Result<(), ClientError> {
        let state = self.chat()?.state.lock().await;
        expect_ok(
            state
                .request(Out::RevokeDevice(pb::RevokeDevice { device_id }))
                .await?,
        )
    }

    /// Creates the account's identity on its first device, protected by a chat password the
    /// user chooses. The password never leaves the device; the account password is refused.
    pub async fn create_identity(&self, password: &str) -> Result<(), ClientError> {
        let mut state = self.chat()?.state.lock().await;
        state.create_identity(password).await
    }

    /// Restores the account's identity on this device from its chat password.
    pub async fn unlock_identity(&self, password: &str) -> Result<(), ClientError> {
        let mut state = self.chat()?.state.lock().await;
        state.unlock_identity(password).await
    }

    /// With the recovery phrase of an older account: restores the identity on this device if
    /// it needs it, and sets the chat password (`None` only for a server that cannot keep
    /// one).
    pub async fn recover_identity(
        &self,
        phrase: &RecoveryPhrase,
        password: Option<&str>,
    ) -> Result<(), ClientError> {
        let mut state = self.chat()?.state.lock().await;
        state.recover_identity(phrase, password).await
    }

    /// Replaces the chat password. The identity, the history and the devices stay. `current`
    /// is needed only where [`Client::keeps_account_secret`] is false.
    pub async fn change_chat_password(
        &self,
        current: Option<&str>,
        new: &str,
    ) -> Result<(), ClientError> {
        let mut state = self.chat()?.state.lock().await;
        state.change_password(current, new).await
    }

    /// Whether this device can set a chat password without the current one: always, but for a
    /// device set up by 0.3.0-rc.1.
    pub async fn keeps_account_secret(&self) -> Result<bool, ClientError> {
        let state = self.chat()?.state.lock().await;
        Ok(state.own.as_ref().is_some_and(|own| own.secret.is_some()))
    }

    /// Whether the account has a chat password (asked to the server).
    pub async fn chat_password(&self) -> Result<PasswordStatus, ClientError> {
        let mut state = self.chat()?.state.lock().await;
        state.password_status().await
    }

    /// Replaces the account's identity, under a new chat password: its other devices are
    /// revoked and the history sealed for the old identity is lost.
    pub async fn reset_identity(&self, password: &str) -> Result<(), ClientError> {
        let mut state = self.chat()?.state.lock().await;
        state.reset_identity(password).await
    }

    /// The safety code of an account's identity key, to compare with that person
    /// (12 groups of 5 digits): this account's own, the new key of a change not accepted
    /// yet, or the pinned key; `None` for an account not met in the chat.
    pub async fn safety_code(&self, user_id: u64) -> Result<Option<String>, ClientError> {
        let state = self.chat()?.state.lock().await;
        let own = state
            .own
            .as_ref()
            .filter(|own| own.user_id == user_id)
            .map(|own| own.public_key);
        let key = own
            .or_else(|| state.pending.get(&user_id).copied())
            .or_else(|| state.book.get(&user_id).copied());
        Ok(key.map(|k| vocal_e2e::safety_code(&k)))
    }

    /// Accounts whose identity changed and that the user has not accepted yet.
    pub async fn pending_identity_changes(&self) -> Result<Vec<u64>, ClientError> {
        let state = self.chat()?.state.lock().await;
        Ok(state.pending.keys().copied().collect())
    }

    /// Accepts the new identity key of `user_id` ([`ClientEvent::IdentityChanged`]): sending
    /// in channels where that account is resumes.
    pub async fn accept_identity_change(&self, user_id: u64) -> Result<(), ClientError> {
        let mut state = self.chat()?.state.lock().await;
        state.accept_identity_change(user_id)
    }
}
