//! The chat pane's side in Rust (T3.9): messages as the interface shows them, attachments
//! waiting to be sent, the pictures served to the webview by the `vocal-media` protocol
//! (decision D11), drafts in the encrypted local store, typing and notifications.
//!
//! Message texts, file names and file contents are never logged.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::task::AbortHandle;
use vocal_client_core::{ChatBody, ChatItem, Client, OutgoingFile, Preview};
use vocal_protocol::pb;

use crate::background::{Attention, Focus, NotificationRequest, NotifyPrefs};
use crate::commands::CommandError;
use crate::profiles::{ProfileView, Profiles};
use crate::settings::NotifyOn;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Typing notices go out at most this often per channel (decision D17).
pub const TYPING_EVERY: Duration = Duration::from_secs(3);
/// Attachments waiting to be sent, in bytes, at most.
pub const MAX_PENDING_BYTES: usize = 512 * 1024 * 1024;
/// Downloaded pictures kept in memory for the webview, in bytes.
const MEDIA_CACHE_BYTES: usize = 64 * 1024 * 1024;
/// Larger pictures are served but not kept.
const MEDIA_CACHE_ENTRY: usize = 16 * 1024 * 1024;
/// Characters of a saved file's name, at most.
const MAX_FILE_NAME: usize = 120;

/// Whether the chat can be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ChatStatus {
    /// Signed out, or the chat is not enabled.
    #[default]
    Off,
    /// Connected, catching up.
    Waiting,
    /// The account has no identity yet.
    NeedsSetup,
    /// This device needs the chat password.
    NeedsRecovery,
    Ready,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum MessageKind {
    Content,
    Deleted,
    /// Sent before this device could read the channel, or not decryptable.
    Unreadable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BadgeView {
    pub name: String,
    /// `#rrggbb`, or empty when the server's value is not one.
    pub color: String,
}

/// An attachment as the interface shows it; the keys stay in Rust.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentView {
    pub index: usize,
    pub name: String,
    pub mime: String,
    pub size: u64,
    pub width: u32,
    pub height: u32,
    /// A thumbnail can be asked from `vocal-media`.
    pub thumbnail: bool,
    pub thumbnail_width: u32,
    pub thumbnail_height: u32,
    /// An animated GIF (decision D15).
    pub animated: bool,
    /// A picture type the webview may show (checked again from the bytes when served).
    pub image: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageView {
    pub id: u64,
    pub channel_id: u64,
    pub author_id: u64,
    pub author_name: String,
    pub author_badges: Vec<BadgeView>,
    /// Event number; 0 for a message from the history.
    pub seq: u64,
    pub reply_to: u64,
    pub created_at_ms: i64,
    pub edited_at_ms: i64,
    pub mentions: Vec<u64>,
    pub mentions_me: bool,
    pub own: bool,
    pub kind: MessageKind,
    pub text: String,
    pub attachments: Vec<AttachmentView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryPage {
    /// Oldest first.
    pub items: Vec<MessageView>,
    pub has_more: bool,
    /// The authors, as far as the server tells: also those who are away.
    pub profiles: Vec<ProfileView>,
}

/// A message to send. Attachments are ids from [`crate::Core::attach_file`], used once.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SendRequest {
    pub channel_id: u64,
    pub text: String,
    pub reply_to: u64,
    pub mentions: Vec<u64>,
    pub attachments: Vec<u64>,
    /// Chosen by the interface: names the progress reports and [`crate::Core::cancel_send`].
    pub send_id: u64,
}

/// The composer of a channel, kept in the encrypted local store.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DraftView {
    pub text: String,
    pub reply_to: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MediaKind {
    Thumbnail,
    File,
}

impl MediaKind {
    pub fn from_path(part: &str) -> Option<Self> {
        match part {
            "thumb" => Some(MediaKind::Thumbnail),
            "file" => Some(MediaKind::File),
            _ => None,
        }
    }
}

/// A picture for the webview.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Media {
    pub bytes: Arc<Vec<u8>>,
    pub mime: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnreadView {
    pub channel_id: u64,
    pub count: u32,
    pub mentions: u32,
}

/// The chat's state for a window that loads after the events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSummary {
    pub status: ChatStatus,
    pub unread: Vec<UnreadView>,
}

/// What a message changed besides the chat.
pub(crate) struct Notified {
    /// The dot of the notification area icon may have to show.
    pub dot: bool,
    /// It mentions the user, and a notification was shown for it.
    pub sound: bool,
}

/// Shows a Windows notification.
pub type Notifier = Arc<dyn Fn(NotificationRequest) + Send + Sync>;

/// What is known of a person, kept in the local store for authors who are away: badges are
/// only learned from connected members, and a server from before profiles only names those.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Person {
    pub name: String,
    #[serde(default)]
    pub badges: Vec<(String, String)>,
}

/// Name of the people list in the local store.
pub(crate) const PEOPLE: &str = "people";

pub(crate) fn draft_name(channel_id: u64) -> String {
    format!("draft/{channel_id}")
}

#[derive(Default)]
struct Pending {
    next: u64,
    files: HashMap<u64, OutgoingFile>,
    bytes: usize,
}

#[derive(Default)]
struct MediaCache {
    entries: HashMap<(u64, usize, MediaKind), Media>,
    order: VecDeque<(u64, usize, MediaKind)>,
    bytes: usize,
}

impl MediaCache {
    fn get(&mut self, key: &(u64, usize, MediaKind)) -> Option<Media> {
        let media = self.entries.get(key)?.clone();
        self.order.retain(|k| k != key);
        self.order.push_back(*key);
        Some(media)
    }

    fn put(&mut self, key: (u64, usize, MediaKind), media: Media) {
        if media.bytes.len() > MEDIA_CACHE_ENTRY || self.entries.contains_key(&key) {
            return;
        }
        self.bytes += media.bytes.len();
        self.entries.insert(key, media);
        self.order.push_back(key);
        while self.bytes > MEDIA_CACHE_BYTES {
            let Some(old) = self.order.pop_front() else {
                break;
            };
            if let Some(media) = self.entries.remove(&old) {
                self.bytes -= media.bytes.len();
            }
        }
    }
}

/// The chat state shared by the commands and the event task.
#[derive(Default)]
pub struct ChatShared {
    pub(crate) attention: Attention,
    status: Mutex<ChatStatus>,
    unread: Mutex<BTreeMap<u64, (u32, u32)>>,
    /// Caught up since the last connection: later messages are live.
    ready: AtomicBool,
    user_id: AtomicU64,
    attachments: Mutex<HashMap<u64, Vec<pb::ContentAttachment>>>,
    last_seq: Mutex<HashMap<u64, u64>>,
    people: Mutex<HashMap<u64, Person>>,
    pub(crate) profiles: Profiles,
    focus: Mutex<Focus>,
    prefs: Mutex<NotifyPrefs>,
    notifier: Mutex<Option<Notifier>>,
    media: Mutex<MediaCache>,
    pending: Mutex<Pending>,
    sends: Mutex<HashMap<u64, AbortHandle>>,
    typing: Mutex<HashMap<u64, Instant>>,
}

impl ChatShared {
    /// A new connection: forgets what belonged to the previous one.
    pub(crate) fn reset(&self) {
        *lock(&self.status) = ChatStatus::Off;
        lock(&self.unread).clear();
        self.ready.store(false, Ordering::Release);
        self.user_id.store(0, Ordering::Release);
        lock(&self.attachments).clear();
        lock(&self.last_seq).clear();
        lock(&self.people).clear();
        self.profiles.reset();
        *lock(&self.media) = MediaCache::default();
        lock(&self.typing).clear();
    }

    pub(crate) fn set_status(&self, status: ChatStatus) {
        *lock(&self.status) = status;
        if status != ChatStatus::Ready {
            self.ready.store(false, Ordering::Release);
        }
    }

    pub(crate) fn caught_up(&self) {
        *lock(&self.status) = ChatStatus::Ready;
        self.ready.store(true, Ordering::Release);
    }

    pub(crate) fn set_user(&self, user_id: u64) {
        self.user_id.store(user_id, Ordering::Release);
    }

    pub(crate) fn set_unread(&self, channel_id: u64, count: u32, mentions: u32) {
        let mut unread = lock(&self.unread);
        if count == 0 && mentions == 0 {
            unread.remove(&channel_id);
        } else {
            unread.insert(channel_id, (count, mentions));
        }
    }

    pub(crate) fn summary(&self) -> ChatSummary {
        ChatSummary {
            status: *lock(&self.status),
            unread: lock(&self.unread)
                .iter()
                .map(|(&channel_id, &(count, mentions))| UnreadView {
                    channel_id,
                    count,
                    mentions,
                })
                .collect(),
        }
    }

    pub(crate) fn set_prefs(&self, prefs: NotifyPrefs) {
        *lock(&self.prefs) = prefs;
    }

    pub(crate) fn set_notifier(&self, notifier: Notifier) {
        *lock(&self.notifier) = Some(notifier);
    }

    pub(crate) fn set_open_chat(&self, channel_id: Option<u64>) {
        lock(&self.focus).open_channel = channel_id;
    }

    /// Records the window's focus; returns the channel to open, if a notification was shown
    /// just before.
    pub(crate) fn window_focus(&self, focused: bool) -> Option<u64> {
        lock(&self.focus).window_focused = focused;
        if focused {
            self.attention.on_focus(Instant::now())
        } else {
            None
        }
    }

    /// Learns names and badges from members. Returns whether anything changed.
    pub(crate) fn learn(&self, members: &[pb::VoiceState]) -> bool {
        let mut people = lock(&self.people);
        let mut changed = false;
        for member in members {
            let person = Person {
                name: member.display_name.clone(),
                badges: member
                    .badges
                    .iter()
                    .map(|b| (b.name.clone(), b.color.clone()))
                    .collect(),
            };
            if people.get(&member.user_id) != Some(&person) {
                people.insert(member.user_id, person);
                changed = true;
            }
        }
        changed
    }

    /// Learns the names of accounts that are away. Returns whether anything changed.
    pub(crate) fn learn_profiles(&self, profiles: &[pb::Profile]) -> bool {
        let mut people = lock(&self.people);
        let mut changed = false;
        for profile in profiles {
            let person = people.entry(profile.user_id).or_default();
            if person.name != profile.display_name {
                person.name.clone_from(&profile.display_name);
                changed = true;
            }
        }
        drop(people);
        for profile in profiles {
            self.profiles.learn(profile.into());
        }
        changed
    }

    /// Adds people saved earlier, without overwriting what was learned since.
    pub(crate) fn remember(&self, saved: HashMap<u64, Person>) {
        let mut people = lock(&self.people);
        for (id, person) in saved {
            people.entry(id).or_insert(person);
        }
    }

    pub(crate) fn people_json(&self) -> Option<Vec<u8>> {
        serde_json::to_vec(&*lock(&self.people)).ok()
    }

    pub(crate) fn name_of(&self, user_id: u64) -> String {
        lock(&self.people)
            .get(&user_id)
            .map_or_else(|| format!("User {user_id}"), |p| p.name.clone())
    }

    /// Turns a message into what the interface shows, and keeps its attachments for
    /// `vocal-media`.
    pub(crate) fn view(&self, item: &ChatItem) -> MessageView {
        if item.seq != 0 {
            let mut seqs = lock(&self.last_seq);
            let last = seqs.entry(item.channel_id).or_default();
            *last = (*last).max(item.seq);
        }
        let me = self.user_id.load(Ordering::Acquire);
        let (kind, text, attachments) = match &item.body {
            ChatBody::Content(content) => {
                lock(&self.attachments).insert(item.id, content.attachments.clone());
                (
                    MessageKind::Content,
                    content.text.clone(),
                    content
                        .attachments
                        .iter()
                        .enumerate()
                        .map(|(index, a)| attachment_view(index, a))
                        .collect(),
                )
            }
            ChatBody::Deleted => {
                lock(&self.attachments).remove(&item.id);
                (MessageKind::Deleted, String::new(), Vec::new())
            }
            ChatBody::Unreadable => (MessageKind::Unreadable, String::new(), Vec::new()),
        };
        let (author_name, author_badges) = match lock(&self.people).get(&item.author_id) {
            Some(person) => (
                person.name.clone(),
                person
                    .badges
                    .iter()
                    .map(|(name, color)| BadgeView {
                        name: name.clone(),
                        color: if is_hex_color(color) {
                            color.clone()
                        } else {
                            String::new()
                        },
                    })
                    .collect(),
            ),
            None => (format!("User {}", item.author_id), Vec::new()),
        };
        MessageView {
            id: item.id,
            channel_id: item.channel_id,
            author_id: item.author_id,
            author_name,
            author_badges,
            seq: item.seq,
            reply_to: item.reply_to,
            created_at_ms: item.created_at_ms,
            edited_at_ms: item.edited_at_ms,
            mentions: item.mentions.clone(),
            mentions_me: me != 0 && item.mentions.contains(&me),
            own: me != 0 && item.author_id == me,
            kind,
            text,
            attachments,
        }
    }

    pub(crate) fn forget(&self, message_id: u64) {
        lock(&self.attachments).remove(&message_id);
    }

    /// The notification for a message, if one should show; sets the tray dot for a mention.
    pub(crate) fn notify(&self, message: &MessageView, channel_name: &str) -> Notified {
        // A new version of a message (`edited_at_ms`) or one from the history never notifies.
        let catch_up = !self.ready.load(Ordering::Acquire)
            || message.seq == 0
            || message.edited_at_ms != 0
            || message.kind != MessageKind::Content;
        let incoming = crate::background::Incoming {
            channel_id: message.channel_id,
            channel_name,
            author_name: &message.author_name,
            text: &message.text,
            mentions_me: message.mentions_me,
            own: message.own,
            catch_up,
        };
        let focus = *lock(&self.focus);
        let prefs = *lock(&self.prefs);
        let request = self
            .attention
            .on_message(&incoming, focus, prefs, Instant::now());
        let dot = message.mentions_me && !catch_up && !message.own;
        // Also for the channel on screen: the user may be looking elsewhere.
        let sound = dot && prefs.on != NotifyOn::Nothing;
        if let Some(request) = request {
            let notifier = lock(&self.notifier).clone();
            if let Some(notifier) = notifier {
                notifier(request);
            }
        }
        Notified { dot, sound }
    }

    pub(crate) fn last_seq(&self, channel_id: u64) -> u64 {
        lock(&self.last_seq).get(&channel_id).copied().unwrap_or(0)
    }

    /// Whether a typing notice may go out now for this channel.
    pub(crate) fn may_type(&self, channel_id: u64, now: Instant) -> bool {
        let mut typing = lock(&self.typing);
        match typing.get(&channel_id) {
            Some(last) if now.saturating_duration_since(*last) < TYPING_EVERY => false,
            _ => {
                typing.insert(channel_id, now);
                true
            }
        }
    }

    pub(crate) fn attach(&self, name: String, bytes: Vec<u8>) -> Result<u64, CommandError> {
        let mut pending = lock(&self.pending);
        if pending.bytes + bytes.len() > MAX_PENDING_BYTES {
            return Err(CommandError::Invalid(
                "too many attachments waiting to be sent".to_owned(),
            ));
        }
        pending.next += 1;
        let id = pending.next;
        pending.bytes += bytes.len();
        pending.files.insert(id, OutgoingFile { name, bytes });
        Ok(id)
    }

    pub(crate) fn discard(&self, id: u64) {
        let mut pending = lock(&self.pending);
        if let Some(file) = pending.files.remove(&id) {
            pending.bytes -= file.bytes.len();
        }
    }

    /// Takes the attachments of a message; all must exist, or none is taken.
    pub(crate) fn take(&self, ids: &[u64]) -> Result<Vec<OutgoingFile>, CommandError> {
        let mut pending = lock(&self.pending);
        if let Some(id) = ids.iter().find(|id| !pending.files.contains_key(id)) {
            return Err(CommandError::Invalid(format!("unknown attachment {id}")));
        }
        let mut files = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(file) = pending.files.remove(id) {
                pending.bytes -= file.bytes.len();
                files.push(file);
            }
        }
        Ok(files)
    }

    pub(crate) fn track_send(&self, send_id: u64, handle: AbortHandle) {
        lock(&self.sends).insert(send_id, handle);
    }

    pub(crate) fn untrack_send(&self, send_id: u64) {
        lock(&self.sends).remove(&send_id);
    }

    pub(crate) fn cancel_send(&self, send_id: u64) {
        if let Some(handle) = lock(&self.sends).remove(&send_id) {
            handle.abort();
        }
    }

    pub(crate) fn attachment(
        &self,
        message_id: u64,
        index: usize,
    ) -> Option<pb::ContentAttachment> {
        lock(&self.attachments)
            .get(&message_id)
            .and_then(|list| list.get(index))
            .cloned()
    }

    /// A picture for the webview: the thumbnail, or the file itself when its bytes are a
    /// picture the webview may show.
    pub(crate) async fn media(
        &self,
        client: &Client,
        message_id: u64,
        index: usize,
        kind: MediaKind,
    ) -> Result<Media, CommandError> {
        let key = (message_id, index, kind);
        if let Some(media) = lock(&self.media).get(&key) {
            return Ok(media);
        }
        let attachment = self
            .attachment(message_id, index)
            .ok_or_else(|| CommandError::Invalid("unknown attachment".to_owned()))?;
        let media = match kind {
            MediaKind::Thumbnail => Media {
                bytes: Arc::new(
                    client
                        .download_thumbnail(&attachment)
                        .await?
                        .ok_or_else(|| CommandError::Failed("no thumbnail".to_owned()))?,
                ),
                mime: "image/webp",
            },
            MediaKind::File => {
                let file = client.download_file(&attachment).await?;
                match file.preview {
                    Preview::Still { .. } | Preview::Animated { .. } => Media {
                        bytes: Arc::new(file.bytes),
                        mime: file.mime,
                    },
                    Preview::None | Preview::ThumbnailOnly => {
                        return Err(CommandError::Invalid(
                            "this file is not shown in the chat".to_owned(),
                        ));
                    }
                }
            }
        };
        lock(&self.media).put(key, media.clone());
        Ok(media)
    }
}

fn attachment_view(index: usize, a: &pb::ContentAttachment) -> AttachmentView {
    AttachmentView {
        index,
        name: display_file_name(&a.name),
        mime: a.mime.clone(),
        size: a.size,
        width: a.width,
        height: a.height,
        thumbnail: a.thumbnail_file_id != 0,
        thumbnail_width: a.thumbnail_width,
        thumbnail_height: a.thumbnail_height,
        animated: a.animated,
        image: matches!(
            a.mime.as_str(),
            "image/jpeg" | "image/png" | "image/webp" | "image/gif"
        ),
    }
}

/// `#rrggbb`.
pub fn is_hex_color(value: &str) -> bool {
    value.len() == 7 && value.starts_with('#') && value[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

/// Unicode controls that reorder text: they can make `invoice\u{202E}fdp.exe` look like a PDF.
fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// A received file name as the interface shows it: without bidirectional controls.
pub fn display_file_name(name: &str) -> String {
    name.chars().filter(|&c| !is_bidi_control(c)).collect()
}

/// A file name that is safe to create in a folder: the last component only, without
/// characters Windows refuses, never a reserved device name, never empty.
pub fn safe_file_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let cleaned: String = last
        .chars()
        .filter(|&c| {
            !c.is_control()
                && !is_bidi_control(c)
                && !matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*')
        })
        .take(MAX_FILE_NAME)
        .collect();
    let cleaned = cleaned.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if cleaned.is_empty() {
        return "file".to_owned();
    }
    let stem = cleaned
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        format!("_{cleaned}")
    } else {
        cleaned.to_owned()
    }
}

/// Writes `bytes` under `dir` with `name` made safe, adding " (n)" before the extension
/// when the name is taken; never overwrites a file.
pub fn save_new_file(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    use std::io::Write;
    let name = safe_file_name(name);
    let (stem, extension) = match name.rfind('.') {
        Some(dot) if dot > 0 => (&name[..dot], &name[dot..]),
        _ => (name.as_str(), ""),
    };
    std::fs::create_dir_all(dir)?;
    for n in 0..1000 {
        let candidate = if n == 0 {
            dir.join(&name)
        } else {
            dir.join(format!("{stem} ({n}){extension}"))
        };
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(mut file) => {
                file.write_all(bytes)?;
                drop(file);
                mark_downloaded(&candidate);
                return Ok(candidate);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other("too many files with this name"))
}

/// Content of the Mark of the Web: the file came from the Internet zone, so Windows warns
/// (SmartScreen, Office's Protected View) before it is run or opened.
pub const ZONE_IDENTIFIER: &str = "[ZoneTransfer]\r\nZoneId=3\r\n";

/// Tags a saved file as downloaded, as browsers do. Ignored where the file system has no
/// alternate streams (FAT) and on other systems.
fn mark_downloaded(path: &Path) {
    #[cfg(windows)]
    {
        let mut stream = path.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        if let Err(error) = std::fs::write(&stream, ZONE_IDENTIFIER) {
            tracing::info!(%error, "cannot mark the saved file as downloaded");
        }
    }
    #[cfg(not(windows))]
    let _ = path;
}

/// Decodes the `%XX` escapes of `encodeURIComponent`.
pub fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Some(byte) = std::str::from_utf8(&bytes[i + 1..i + 3])
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A `vocal-media` path: `/<message id>/<attachment index>/<thumb|file>`.
pub fn parse_media_path(path: &str) -> Option<(u64, usize, MediaKind)> {
    let mut parts = path.trim_start_matches('/').split('/');
    let message_id = parts.next()?.parse().ok()?;
    let index = parts.next()?.parse().ok()?;
    let kind = MediaKind::from_path(parts.next()?)?;
    parts.next().is_none().then_some((message_id, index, kind))
}

/// A short name for the account's store file: the readable part of `account` plus a hash of
/// all of it, so two accounts never share a store.
pub fn store_file_name(account: &str) -> String {
    let readable: String = account
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .take(48)
        .collect();
    // FNV-1a, 64 bits.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in account.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{readable}-{hash:016x}.store")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_are_made_safe() {
        assert_eq!(safe_file_name(r"..\..\evil.txt"), "evil.txt");
        assert_eq!(safe_file_name("/etc/passwd"), "passwd");
        assert_eq!(safe_file_name("a<b>:c?.txt"), "abc.txt");
        assert_eq!(safe_file_name("..."), "file");
        assert_eq!(safe_file_name(""), "file");
        assert_eq!(safe_file_name("con.txt"), "_con.txt");
        assert_eq!(safe_file_name("COM1"), "_COM1");
        assert_eq!(safe_file_name("COMPUTER.txt"), "COMPUTER.txt");
        assert_eq!(safe_file_name("x\u{202e}y\n.txt"), "xy.txt");
        // Shown as "invoiceexe.pdf" with the right-to-left override.
        assert_eq!(safe_file_name("invoice\u{202E}fdp.exe"), "invoicefdp.exe");
        assert_eq!(
            display_file_name("a\u{200E}\u{200F}\u{202A}\u{2066}\u{2069}b.txt"),
            "ab.txt"
        );
        assert_eq!(safe_file_name(&"a".repeat(300)).len(), MAX_FILE_NAME);
    }

    #[test]
    fn saving_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let first = save_new_file(dir.path(), "a.txt", b"1").unwrap();
        let second = save_new_file(dir.path(), "a.txt", b"2").unwrap();
        let third = save_new_file(dir.path(), "noext", b"3").unwrap();
        let fourth = save_new_file(dir.path(), "noext", b"4").unwrap();
        assert_eq!(first, dir.path().join("a.txt"));
        assert_eq!(second, dir.path().join("a (1).txt"));
        assert_eq!(fourth, dir.path().join("noext (1)"));
        assert_eq!(std::fs::read(first).unwrap(), b"1");
        assert_eq!(std::fs::read(third).unwrap(), b"3");
    }

    #[cfg(windows)]
    #[test]
    fn saved_files_carry_the_mark_of_the_web() {
        let dir = tempfile::tempdir().unwrap();
        let saved = save_new_file(dir.path(), "tool.exe", b"MZ").unwrap();
        let mut stream = saved.into_os_string();
        stream.push(":Zone.Identifier");
        assert_eq!(std::fs::read_to_string(stream).unwrap(), ZONE_IDENTIFIER);
    }

    #[test]
    fn media_paths_and_names() {
        assert_eq!(
            parse_media_path("/12/0/thumb"),
            Some((12, 0, MediaKind::Thumbnail))
        );
        assert_eq!(
            parse_media_path("12/3/file"),
            Some((12, 3, MediaKind::File))
        );
        assert_eq!(parse_media_path("/12/0/other"), None);
        assert_eq!(parse_media_path("/12/0/file/more"), None);
        assert_eq!(parse_media_path("/x/0/file"), None);
        assert_eq!(percent_decode("caf%C3%A9%20%281%29.png"), "café (1).png");
        assert_eq!(percent_decode("50%"), "50%");
        assert_eq!(percent_decode("%zz"), "%zz");
        assert!(is_hex_color("#a0B1c2"));
        assert!(!is_hex_color("red"));
        assert!(!is_hex_color("#12345"));
        let a = store_file_name("alice@vocal.example.org:4433");
        let b = store_file_name("alice@vocal.example.org:4434");
        assert_ne!(a, b);
        assert!(a.starts_with("alice_vocal_example_org_4433-"));
        assert!(a.ends_with(".store"));
    }

    #[test]
    fn csp_adds_only_the_media_protocol_to_images() {
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let csp = config["app"]["security"]["csp"].as_str().unwrap();
        let img = csp
            .split(';')
            .map(str::trim)
            .find(|d| d.starts_with("img-src"))
            .unwrap();
        // `http://vocal-media.localhost` is how Windows' webview names the protocol.
        assert_eq!(
            img,
            "img-src 'self' data: vocal-media: http://vocal-media.localhost"
        );
        assert!(csp.contains("default-src 'self'"));
        assert!(!csp.contains("unsafe"));
        // Files dropped on the window reach the chat as HTML drops, not as Tauri events.
        assert_eq!(config["app"]["windows"][0]["dragDropEnabled"], false);
    }

    #[test]
    fn typing_goes_out_at_most_every_three_seconds_per_channel() {
        let chat = ChatShared::default();
        let start = Instant::now();
        assert!(chat.may_type(1, start));
        assert!(!chat.may_type(1, start + Duration::from_secs(2)));
        assert!(chat.may_type(2, start + Duration::from_secs(2)));
        assert!(chat.may_type(1, start + TYPING_EVERY));
    }

    #[test]
    fn media_cache_keeps_the_latest_within_its_size() {
        let mut cache = MediaCache::default();
        let media = |len| Media {
            bytes: Arc::new(vec![0; len]),
            mime: "image/png",
        };
        for i in 0..10u64 {
            cache.put((i, 0, MediaKind::File), media(10 * 1024 * 1024));
        }
        assert!(cache.bytes <= MEDIA_CACHE_BYTES);
        assert!(cache.get(&(9, 0, MediaKind::File)).is_some());
        assert!(cache.get(&(0, 0, MediaKind::File)).is_none());
        cache.put((99, 0, MediaKind::File), media(MEDIA_CACHE_ENTRY + 1));
        assert!(cache.get(&(99, 0, MediaKind::File)).is_none());
    }

    #[test]
    fn attachments_are_taken_all_or_none() {
        let chat = ChatShared::default();
        let a = chat.attach("a".to_owned(), vec![1; 10]).unwrap();
        assert!(chat.take(&[a, 999]).is_err());
        assert_eq!(chat.take(&[a]).unwrap().len(), 1);
        assert!(chat.take(&[a]).is_err());
        assert!(
            chat.attach("big".to_owned(), vec![0; MAX_PENDING_BYTES + 1])
                .is_err()
        );
    }
}
