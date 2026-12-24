//! Chat messages over the database: send, edit, delete, catch-up (`Sync`) and history.
//!
//! Payloads are opaque bytes here: the server never sees a plaintext body; the session checks
//! the MLS envelope of what it sends and edits (`crate::mls::check_application`). `reply_to` and
//! `mentions` stay in clear (`docs/spec/03-protocol.md`). Permission checks that need the
//! session's resolved permissions take them as an [`Access`]; the session checks the rest.

use std::collections::BTreeSet;
use std::sync::Arc;

use rusqlite::{Connection, OptionalExtension, Row, params};
use vocal_protocol::pb;
use vocal_protocol::perm::MANAGE_MESSAGES;

use crate::accounts::now_ms;
use crate::channels::Access;
use crate::db::{Db, DbError};
use crate::events::{self, Kind, from_sql, to_sql};
use crate::files::FileStore;

/// Largest encrypted body (`ciphertext`).
pub const MAX_CIPHERTEXT: usize = 16 * 1024;
/// Largest MLS application message.
pub const MAX_MLS_MESSAGE: usize = 16 * 1024;
/// Most mentions in one message.
pub const MAX_MENTIONS: usize = 100;
/// Most events in one `SyncBatch`.
pub const SYNC_BATCH: usize = 500;
/// Messages in one `History` page when the request says `0`, and the most it may ask for.
pub const HISTORY_DEFAULT: u32 = 50;
pub const HISTORY_MAX: u32 = 100;
/// A batch or a page also stops before its payloads reach this size, so that it fits in one
/// control frame (`vocal_protocol::MAX_FRAME_LEN`, 1 MiB) with room for the other fields.
pub const BATCH_BYTES: usize = 768 * 1024;

/// Channels a user can see.
pub type ChannelSet = BTreeSet<u64>;

#[derive(Debug, thiserror::Error)]
pub enum ChatError {
    /// Unknown or hidden channel or message, or a deleted message.
    #[error("unknown channel or message")]
    NotFound,
    #[error("missing permission")]
    Forbidden,
    #[error("payload too large")]
    TooLarge,
    #[error("{0}")]
    BadRequest(&'static str),
    /// The MLS message is not for the group's current state (`docs/spec/03-protocol.md`).
    #[error("{0}")]
    Conflict(&'static str),
    #[error("internal error: {0}")]
    Internal(String),
    #[error(transparent)]
    Db(#[from] DbError),
}

impl From<crate::mls::MlsError> for ChatError {
    fn from(error: crate::mls::MlsError) -> Self {
        use crate::mls::MlsError;
        match error {
            MlsError::NotFound => ChatError::NotFound,
            MlsError::Forbidden => ChatError::Forbidden,
            MlsError::Conflict(reason) => ChatError::Conflict(reason),
            MlsError::BadRequest(reason) => ChatError::BadRequest(reason),
            MlsError::TooLarge => ChatError::TooLarge,
            MlsError::Internal(reason) => ChatError::Internal(reason),
            MlsError::Db(error) => ChatError::Db(error),
        }
    }
}

/// A check run in the transaction of a send or an edit, once permissions are checked, with
/// the message's channel: the MLS checks of the session.
pub type Check = Box<dyn FnOnce(&Connection, u64) -> Result<(), ChatError> + Send>;

impl From<rusqlite::Error> for ChatError {
    fn from(error: rusqlite::Error) -> Self {
        ChatError::Db(DbError::from(error))
    }
}

/// A message to create.
#[derive(Debug, Clone, Default)]
pub struct NewMessage {
    pub channel_id: u64,
    pub author_device_id: u64,
    /// `0`: not a reply. Otherwise a message of the same channel.
    pub reply_to: u64,
    pub mentions: Vec<u64>,
    pub mls_message: Vec<u8>,
    pub ciphertext: Vec<u8>,
    /// Files uploaded in the same channel (thumbnails included).
    pub file_ids: Vec<u64>,
}

/// The new content of an edited message.
#[derive(Debug, Clone, Default)]
pub struct Payload {
    pub mls_message: Vec<u8>,
    pub ciphertext: Vec<u8>,
    pub mentions: Vec<u64>,
}

/// Chat storage. Cheap to clone.
#[derive(Debug, Clone)]
pub struct ChatStore {
    db: Db,
    /// Where the files of deleted messages are erased; `None` in tests without files.
    files: Option<Arc<FileStore>>,
}

impl ChatStore {
    pub fn new(db: Db) -> Self {
        Self { db, files: None }
    }

    pub(crate) fn with_files(db: Db, files: Arc<FileStore>) -> Self {
        Self {
            db,
            files: Some(files),
        }
    }

    /// Stores a message in an existing channel and returns its creation event.
    pub async fn send(&self, author: u64, msg: NewMessage) -> Result<pb::MessageEvent, ChatError> {
        self.send_checked(author, msg, Box::new(|_, _| Ok(())))
            .await
    }

    /// [`ChatStore::send`], running `check` in the same transaction.
    pub async fn send_checked(
        &self,
        author: u64,
        msg: NewMessage,
        check: Check,
    ) -> Result<pb::MessageEvent, ChatError> {
        check_payload(&msg.mls_message, &msg.ciphertext, &msg.mentions)?;
        self.transaction(move |conn| {
            check(conn, msg.channel_id)?;
            send_in(conn, author, msg)
        })
        .await
    }

    /// Replaces the payload of one of `author`'s messages.
    pub async fn edit(
        &self,
        author: u64,
        id: u64,
        payload: Payload,
        access: Access,
    ) -> Result<pb::MessageEvent, ChatError> {
        self.edit_checked(author, id, payload, access, Box::new(|_, _| Ok(())))
            .await
    }

    /// [`ChatStore::edit`], running `check` in the same transaction once the author and the
    /// message are checked.
    pub async fn edit_checked(
        &self,
        author: u64,
        id: u64,
        payload: Payload,
        access: Access,
        check: Check,
    ) -> Result<pb::MessageEvent, ChatError> {
        check_payload(&payload.mls_message, &payload.ciphertext, &payload.mentions)?;
        self.transaction(move |conn| edit_in(conn, author, id, payload, &access, check))
            .await
    }

    /// Deletes a message: allowed to its author and to holders of `MANAGE_MESSAGES` in its
    /// channel. The row keeps its id and loses its payloads.
    pub async fn delete(
        &self,
        actor: u64,
        id: u64,
        access: Access,
    ) -> Result<pb::MessageEvent, ChatError> {
        let (event, erased) = self
            .transaction(move |conn| delete_in(conn, actor, id, &access))
            .await?;
        if let Some(files) = &self.files {
            files.erase(erased).await;
        }
        Ok(event)
    }

    /// Events after `after_seq` in the channels of `visible` that the user is a member of,
    /// [`SYNC_BATCH`] at most. Each message comes once, at the `seq` of its latest change, in
    /// its current state.
    pub async fn events_after(
        &self,
        user: u64,
        after_seq: u64,
        visible: ChannelSet,
    ) -> Result<pb::SyncBatch, ChatError> {
        let batch = self
            .db
            .call(move |conn| events_after_in(conn, user, after_seq, &visible))
            .await?;
        Ok(batch)
    }

    /// Messages of a channel before `before` (`0`: the latest), oldest first, since the
    /// user's arrival in the channel. The session checks that the channel is visible.
    pub async fn history(
        &self,
        user: u64,
        channel: u64,
        before: u64,
        limit: u32,
    ) -> Result<pb::History, ChatError> {
        let history = self
            .db
            .call(move |conn| history_in(conn, user, channel, before, limit))
            .await?;
        Ok(history)
    }

    /// Moves the user's read position in a channel forward (never back, never past the last
    /// event) and returns it.
    pub async fn mark_read(&self, user: u64, channel: u64, seq: u64) -> Result<u64, ChatError> {
        let seq = self
            .db
            .call(move |conn| {
                conn.execute(
                    "INSERT INTO read_state (user_id, channel_id, last_read_seq)
                     VALUES (?1, ?2, MIN(?3, (SELECT COALESCE(MAX(seq), 0) FROM events)))
                     ON CONFLICT (user_id, channel_id)
                     DO UPDATE SET last_read_seq = MAX(last_read_seq, excluded.last_read_seq)",
                    params![to_sql(user), to_sql(channel), to_sql(seq)],
                )?;
                let seq: i64 = conn.query_row(
                    "SELECT last_read_seq FROM read_state WHERE user_id = ?1 AND channel_id = ?2",
                    params![to_sql(user), to_sql(channel)],
                    |r| r.get(0),
                )?;
                Ok(from_sql(seq))
            })
            .await?;
        Ok(seq)
    }

    /// The user's read positions in the channels of `visible`.
    pub async fn read_state(
        &self,
        user: u64,
        visible: ChannelSet,
    ) -> Result<Vec<pb::ChannelRead>, ChatError> {
        let reads = self
            .db
            .call(move |conn| {
                let mut stmt = conn.prepare_cached(
                    "SELECT channel_id, last_read_seq FROM read_state
                     WHERE user_id = ?1 ORDER BY channel_id",
                )?;
                let rows = stmt
                    .query_map([to_sql(user)], |r| {
                        Ok(pb::ChannelRead {
                            channel_id: from_sql(r.get(0)?),
                            last_read_seq: from_sql(r.get(1)?),
                        })
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(rows
                    .into_iter()
                    .filter(|read| visible.contains(&read.channel_id))
                    .collect())
            })
            .await?;
        Ok(reads)
    }

    /// Runs `f` in a transaction, committed only if it succeeds.
    async fn transaction<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T, ChatError> + Send + 'static,
    ) -> Result<T, ChatError> {
        self.db
            .call(move |conn| {
                let tx = conn.transaction()?;
                let result = f(&tx);
                if result.is_ok() {
                    tx.commit()?;
                }
                Ok(result)
            })
            .await?
    }
}

fn check_payload(mls_message: &[u8], ciphertext: &[u8], mentions: &[u64]) -> Result<(), ChatError> {
    if mls_message.is_empty() || ciphertext.is_empty() {
        return Err(ChatError::BadRequest("empty message"));
    }
    if mls_message.len() > MAX_MLS_MESSAGE
        || ciphertext.len() > MAX_CIPHERTEXT
        || mentions.len() > MAX_MENTIONS
    {
        return Err(ChatError::TooLarge);
    }
    Ok(())
}

fn encode_mentions(mentions: &[u64]) -> Vec<u8> {
    mentions.iter().flat_map(|id| id.to_be_bytes()).collect()
}

fn decode_mentions(bytes: &[u8]) -> Vec<u64> {
    bytes
        .as_chunks::<8>()
        .0
        .iter()
        .map(|chunk| u64::from_be_bytes(*chunk))
        .collect()
}

/// Columns read by [`message_from_row`], in order.
const MESSAGE_COLUMNS: &str = "m.id, m.channel_id, m.author_id, m.author_device_id, \
     m.mls_message, m.ciphertext, m.reply_to, m.mentions, m.created_at, m.edited_at, \
     m.deleted_at, \
     (SELECT group_concat(mf.file_id) FROM message_files mf WHERE mf.message_id = m.id)";
/// Columns of [`MESSAGE_COLUMNS`].
const MESSAGE_COLUMN_COUNT: usize = 12;

fn message_from_row(row: &Row<'_>) -> rusqlite::Result<pb::ChatMessage> {
    message_at(row, 0)
}

/// Reads [`MESSAGE_COLUMNS`] starting at column `first`.
fn message_at(row: &Row<'_>, first: usize) -> rusqlite::Result<pb::ChatMessage> {
    let mentions: Vec<u8> = row.get(first + 7)?;
    let reply_to: Option<i64> = row.get(first + 6)?;
    let edited_at: Option<i64> = row.get(first + 9)?;
    let deleted_at: Option<i64> = row.get(first + 10)?;
    let file_ids: Option<String> = row.get(first + 11)?;
    Ok(pb::ChatMessage {
        id: from_sql(row.get(first)?),
        channel_id: from_sql(row.get(first + 1)?),
        author_id: from_sql(row.get(first + 2)?),
        author_device_id: from_sql(row.get(first + 3)?),
        mls_message: row.get(first + 4)?,
        ciphertext: row.get(first + 5)?,
        reply_to: reply_to.map_or(0, from_sql),
        mentions: decode_mentions(&mentions),
        created_at_ms: row.get(first + 8)?,
        edited_at_ms: edited_at.unwrap_or(0),
        deleted: deleted_at.is_some(),
        file_ids: decode_file_ids(file_ids.as_deref()),
        key_backup: Vec::new(),
    })
}

fn load(conn: &Connection, id: u64) -> Result<pb::ChatMessage, ChatError> {
    Ok(conn.query_row(
        &format!("SELECT {MESSAGE_COLUMNS} FROM messages m WHERE m.id = ?1"),
        [to_sql(id)],
        message_from_row,
    )?)
}

fn message_event(seq: u64, message: pb::ChatMessage) -> pb::MessageEvent {
    pb::MessageEvent {
        seq,
        event: Some(pb::message_event::Event::Message(message)),
    }
}

/// Adds the event of a change to message `id` and returns it with the message's new state.
fn record_change(
    conn: &Connection,
    channel_id: u64,
    id: u64,
    now: i64,
) -> Result<pb::MessageEvent, ChatError> {
    let seq = events::append(conn, channel_id, Kind::Message, id, now)?;
    conn.execute(
        "UPDATE messages SET last_seq = ?2 WHERE id = ?1",
        params![to_sql(id), to_sql(seq)],
    )?;
    Ok(message_event(seq, load(conn, id)?))
}

fn send_in(conn: &Connection, author: u64, msg: NewMessage) -> Result<pb::MessageEvent, ChatError> {
    let channel_exists = conn
        .query_row(
            "SELECT 1 FROM channels WHERE id = ?1",
            [to_sql(msg.channel_id)],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    if !channel_exists {
        return Err(ChatError::NotFound);
    }
    if msg.reply_to != 0 {
        let parent_channel: Option<i64> = conn
            .query_row(
                "SELECT channel_id FROM messages WHERE id = ?1",
                [to_sql(msg.reply_to)],
                |r| r.get(0),
            )
            .optional()?;
        if parent_channel.map(from_sql) != Some(msg.channel_id) {
            return Err(ChatError::BadRequest(
                "reply_to must be a message of the same channel",
            ));
        }
    }
    let now = now_ms();
    conn.execute(
        "INSERT INTO messages (id, channel_id, author_id, author_device_id, mls_message,
                               ciphertext, reply_to, mentions, created_seq, last_seq, created_at)
         VALUES (1 + MAX(COALESCE((SELECT MAX(id) FROM messages), 0),
                         COALESCE((SELECT value FROM server_meta WHERE key = ?9), 0)),
                 ?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, 0, ?8)",
        params![
            to_sql(msg.channel_id),
            to_sql(author),
            to_sql(msg.author_device_id),
            msg.mls_message,
            msg.ciphertext,
            (msg.reply_to != 0).then(|| to_sql(msg.reply_to)),
            encode_mentions(&msg.mentions),
            now,
            crate::channels::LAST_REMOVED_MESSAGE
        ],
    )?;
    let id = from_sql(conn.last_insert_rowid());
    crate::files::attach(conn, id, msg.channel_id, &msg.file_ids)
        .map_err(|e| ChatError::BadRequest(e.0))?;
    let event = record_change(conn, msg.channel_id, id, now)?;
    conn.execute(
        "UPDATE messages SET created_seq = last_seq WHERE id = ?1",
        [to_sql(id)],
    )?;
    Ok(event)
}

/// Channel and author of a message that is not deleted and that the user can see.
fn visible_message(conn: &Connection, id: u64, access: &Access) -> Result<(u64, u64), ChatError> {
    let row: Option<(i64, i64, Option<i64>)> = conn
        .query_row(
            "SELECT channel_id, author_id, deleted_at FROM messages WHERE id = ?1",
            [to_sql(id)],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    match row {
        Some((channel, author, None)) if access.can_see(from_sql(channel)) => {
            Ok((from_sql(channel), from_sql(author)))
        }
        _ => Err(ChatError::NotFound),
    }
}

fn edit_in(
    conn: &Connection,
    author: u64,
    id: u64,
    payload: Payload,
    access: &Access,
    check: Check,
) -> Result<pb::MessageEvent, ChatError> {
    let (channel, owner) = visible_message(conn, id, access)?;
    if owner != author {
        return Err(ChatError::Forbidden);
    }
    check(conn, channel)?;
    let now = now_ms();
    conn.execute(
        "UPDATE messages SET mls_message = ?2, ciphertext = ?3, mentions = ?4, edited_at = ?5
         WHERE id = ?1",
        params![
            to_sql(id),
            payload.mls_message,
            payload.ciphertext,
            encode_mentions(&payload.mentions),
            now
        ],
    )?;
    crate::backups::forget(conn, id)?;
    record_change(conn, channel, id, now)
}

/// Returns the event and the files to erase.
fn delete_in(
    conn: &Connection,
    actor: u64,
    id: u64,
    access: &Access,
) -> Result<(pb::MessageEvent, Vec<Vec<u8>>), ChatError> {
    let (channel, owner) = visible_message(conn, id, access)?;
    if owner != actor && access.in_channel(channel) & MANAGE_MESSAGES == 0 {
        return Err(ChatError::Forbidden);
    }
    let now = now_ms();
    conn.execute(
        "UPDATE messages SET mls_message = x'', ciphertext = x'', mentions = x'', deleted_at = ?2
         WHERE id = ?1",
        params![to_sql(id), now],
    )?;
    crate::backups::forget(conn, id)?;
    let erased = crate::files::detach(conn, id).map_err(DbError::from)?;
    Ok((record_change(conn, channel, id, now)?, erased))
}

/// The comma-separated ids of `group_concat`, in order.
fn decode_file_ids(text: Option<&str>) -> Vec<u64> {
    let mut ids: Vec<u64> = text
        .unwrap_or_default()
        .split(',')
        .filter_map(|id| id.parse().ok())
        .collect();
    ids.sort_unstable();
    ids
}

/// Encoded size of a message, to bound batches.
fn weight(message: &pb::ChatMessage) -> usize {
    message.mls_message.len()
        + message.ciphertext.len()
        + message.key_backup.len()
        + message.mentions.len() * 8
        + message.file_ids.len() * 8
        + 64
}

fn events_after_in(
    conn: &Connection,
    user: u64,
    after_seq: u64,
    visible: &ChannelSet,
) -> Result<pb::SyncBatch, DbError> {
    let mut batch = pb::SyncBatch {
        events: Vec::new(),
        has_more: false,
        last_seq: after_seq,
    };
    // Channel ids are integers: listing them in the statement is safe. Channel 0 holds the
    // identity changes, seen by every account.
    let channels = visible
        .iter()
        .map(|id| to_sql(*id).to_string())
        .chain(std::iter::once("0".to_owned()))
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "SELECT e.seq, e.kind, e.channel_id, h.epoch, h.message,
                e.user_id, ik.public_key, ik.changed_at, {MESSAGE_COLUMNS}
         FROM events e
         LEFT JOIN messages m ON e.kind = 'message' AND m.id = e.message_id
         LEFT JOIN mls_handshakes h ON e.kind = 'handshake' AND h.id = e.handshake_id
         LEFT JOIN identity_keys ik ON e.kind = 'identity' AND ik.user_id = e.user_id
         LEFT JOIN channel_members cm ON cm.user_id = ?2 AND cm.channel_id = e.channel_id
         WHERE e.seq > ?1 AND e.channel_id IN ({channels})
           AND (   (e.kind = 'message' AND m.last_seq = e.seq AND e.seq > cm.joined_seq)
                OR (e.kind = 'handshake' AND h.id IS NOT NULL AND e.seq > cm.joined_seq)
                OR (e.kind = 'identity' AND ik.user_id IS NOT NULL))
         ORDER BY e.seq
         LIMIT ?3"
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query(params![
        to_sql(after_seq),
        to_sql(user),
        to_sql(SYNC_BATCH as u64 + 1)
    ])?;
    let mut bytes = 0;
    while let Some(row) = rows.next()? {
        let seq = from_sql(row.get(0)?);
        let kind: String = row.get(1)?;
        let event = match kind.as_str() {
            "message" => message_event(seq, message_at(row, 8)?),
            "handshake" => crate::mls::handshake_event(
                seq,
                from_sql(row.get(2)?),
                from_sql(row.get(3)?),
                row.get(4)?,
            ),
            _ => pb::MessageEvent {
                seq,
                event: Some(pb::message_event::Event::IdentityChange(
                    pb::IdentityChange {
                        user_id: from_sql(row.get(5)?),
                        public_key: row.get(6)?,
                        changed_at_ms: row.get(7)?,
                    },
                )),
            },
        };
        bytes += event_weight(&event);
        if batch.events.len() == SYNC_BATCH || (bytes > BATCH_BYTES && !batch.events.is_empty()) {
            batch.has_more = true;
            break;
        }
        batch.last_seq = seq;
        batch.events.push(event);
    }
    Ok(batch)
}

/// Encoded size of an event, to bound batches.
fn event_weight(event: &pb::MessageEvent) -> usize {
    match &event.event {
        Some(pb::message_event::Event::Message(message)) => weight(message),
        Some(pb::message_event::Event::Handshake(handshake)) => handshake.message.len() + 64,
        _ => 64,
    }
}

fn history_in(
    conn: &Connection,
    user: u64,
    channel: u64,
    before: u64,
    limit: u32,
) -> Result<pb::History, DbError> {
    let mut history = pb::History {
        messages: Vec::new(),
        has_more: false,
    };
    let Some(joined) = events::joined_seq(conn, user, channel)? else {
        return Ok(history);
    };
    let limit = match limit {
        0 => HISTORY_DEFAULT,
        n => n.min(HISTORY_MAX),
    };
    let before = if before == 0 {
        i64::MAX
    } else {
        to_sql(before)
    };
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {MESSAGE_COLUMNS}, kb.encrypted_key FROM messages m
         LEFT JOIN key_backups kb ON kb.message_id = m.id AND kb.user_id = ?5
         WHERE m.channel_id = ?1 AND m.created_seq > ?2 AND m.id < ?3
         ORDER BY m.id DESC
         LIMIT ?4"
    ))?;
    let mut rows = stmt.query(params![
        to_sql(channel),
        to_sql(joined),
        before,
        i64::from(limit) + 1,
        to_sql(user)
    ])?;
    let mut bytes = 0;
    while let Some(row) = rows.next()? {
        let mut message = message_from_row(row)?;
        message.key_backup = row
            .get::<_, Option<Vec<u8>>>(MESSAGE_COLUMN_COUNT)?
            .unwrap_or_default();
        bytes += weight(&message);
        if history.messages.len() == limit as usize
            || (bytes > BATCH_BYTES && !history.messages.is_empty())
        {
            history.has_more = true;
            break;
        }
        history.messages.push(message);
    }
    history.messages.reverse();
    Ok(history)
}
