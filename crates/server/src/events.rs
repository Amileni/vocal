//! The global event log and channel membership (`docs/spec/03-protocol.md`, catch-up).
//!
//! Every message creation, edit or deletion, every accepted MLS commit or removal proposal of
//! the server and every identity change adds a row to `events`; its `seq` is global to the
//! server and only grows. `channel_members` records, per user and channel, the last `seq`
//! before the server saw the user gain access: older events of that channel are never sent
//! to the user.

use std::collections::BTreeSet;

use rusqlite::{Connection, OptionalExtension, params};

use crate::db::DbError;

/// Kinds of events, as stored in `events.kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Message,
    Handshake,
    Identity,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Kind::Message => "message",
            Kind::Handshake => "handshake",
            Kind::Identity => "identity",
        }
    }
}

pub(crate) fn to_sql(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

pub(crate) fn from_sql(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

/// Appends an event and returns its `seq`. `target` is the message id, the handshake id or
/// the user id, as `kind` says.
pub(crate) fn append(
    conn: &Connection,
    channel_id: u64,
    kind: Kind,
    target: u64,
    now_ms: i64,
) -> Result<u64, DbError> {
    let column = match kind {
        Kind::Message => "message_id",
        Kind::Handshake => "handshake_id",
        Kind::Identity => "user_id",
    };
    conn.execute(
        &format!(
            "INSERT INTO events (channel_id, kind, {column}, created_at) VALUES (?1, ?2, ?3, ?4)"
        ),
        params![to_sql(channel_id), kind.as_str(), to_sql(target), now_ms],
    )?;
    Ok(from_sql(conn.last_insert_rowid()))
}

/// The highest `seq` so far, `0` before the first event.
pub(crate) fn max_seq(conn: &Connection) -> Result<u64, DbError> {
    let seq: i64 = conn.query_row("SELECT COALESCE(MAX(seq), 0) FROM events", [], |r| r.get(0))?;
    Ok(from_sql(seq))
}

/// Records which channels a user can see now: a channel that is new to the user starts at
/// the current `seq`, a channel the user lost is forgotten (regaining it starts over).
pub(crate) fn update_membership(
    conn: &mut Connection,
    user_id: u64,
    visible: &BTreeSet<u64>,
) -> Result<(), DbError> {
    let tx = conn.transaction()?;
    let current = to_sql(max_seq(&tx)?);
    {
        // The SELECT skips a channel removed meanwhile instead of failing on its foreign key.
        let mut insert = tx.prepare_cached(
            "INSERT OR IGNORE INTO channel_members (user_id, channel_id, joined_seq)
             SELECT ?1, id, ?3 FROM channels WHERE id = ?2",
        )?;
        for &channel in visible {
            insert.execute(params![to_sql(user_id), to_sql(channel), current])?;
        }
        let mut known =
            tx.prepare_cached("SELECT channel_id FROM channel_members WHERE user_id = ?1")?;
        let lost: Vec<i64> = known
            .query_map([to_sql(user_id)], |r| r.get::<_, i64>(0))?
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .filter(|&channel| !visible.contains(&from_sql(channel)))
            .collect();
        let mut delete = tx
            .prepare_cached("DELETE FROM channel_members WHERE user_id = ?1 AND channel_id = ?2")?;
        for channel in lost {
            delete.execute(params![to_sql(user_id), channel])?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// The `seq` after which the user sees a channel's events, if the user is a member.
pub(crate) fn joined_seq(
    conn: &Connection,
    user_id: u64,
    channel_id: u64,
) -> Result<Option<u64>, DbError> {
    let seq: Option<i64> = conn
        .query_row(
            "SELECT joined_seq FROM channel_members WHERE user_id = ?1 AND channel_id = ?2",
            params![to_sql(user_id), to_sql(channel_id)],
            |r| r.get(0),
        )
        .optional()?;
    Ok(seq.map(from_sql))
}

/// The 16 random bytes sent in `HelloOk.history_id` (decision D12 of the phase 3 plan).
pub(crate) fn history_id(conn: &Connection) -> Result<Vec<u8>, DbError> {
    Ok(conn.query_row(
        "SELECT value FROM server_meta WHERE key = 'history_id'",
        [],
        |r| r.get(0),
    )?)
}
