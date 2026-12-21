//! Key backups (`docs/spec/06-security.md`): each account stores, per message, the content
//! key sealed with its own backup key, so that a new device reads the history without the
//! MLS group state. A backup is only ever returned to its own account, in `History`.

use rusqlite::{Connection, OptionalExtension, params};
use vocal_protocol::pb;

use crate::channels::Access;
use crate::events::{self, from_sql, to_sql};
use crate::mls::MlsError;

/// Most backups in one `PutKeyBackups`.
pub const MAX_BACKUPS: usize = 500;
/// Largest sealed backup: a `KeyBackupPayload` is about 120 bytes, plus nonce and tag.
pub const MAX_BACKUP: usize = 1024;

/// Stores the user's backups, each replacing the previous one for its message. Backups of
/// messages the user cannot read (unknown, deleted, hidden, older than the user's arrival in
/// the channel) are skipped: the message may have been deleted meanwhile.
pub(crate) fn put(
    conn: &Connection,
    user_id: u64,
    backups: &[pb::KeyBackup],
    access: &Access,
) -> Result<(), MlsError> {
    if backups.len() > MAX_BACKUPS
        || backups
            .iter()
            .any(|backup| backup.encrypted_key.len() > MAX_BACKUP)
    {
        return Err(MlsError::TooLarge);
    }
    if backups.iter().any(|backup| backup.encrypted_key.is_empty()) {
        return Err(MlsError::BadRequest("empty key backup"));
    }
    let mut message = conn.prepare_cached(
        "SELECT channel_id, created_seq FROM messages WHERE id = ?1 AND deleted_at IS NULL",
    )?;
    let mut insert = conn.prepare_cached(
        "INSERT OR REPLACE INTO key_backups (user_id, message_id, encrypted_key)
         VALUES (?1, ?2, ?3)",
    )?;
    for backup in backups {
        let found: Option<(i64, i64)> = message
            .query_row([to_sql(backup.message_id)], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let Some((channel, created_seq)) = found else {
            continue;
        };
        let channel = from_sql(channel);
        let readable = access.can_see(channel)
            && events::joined_seq(conn, user_id, channel)?
                .is_some_and(|joined| from_sql(created_seq) > joined);
        if readable {
            insert.execute(params![
                to_sql(user_id),
                to_sql(backup.message_id),
                backup.encrypted_key
            ])?;
        }
    }
    Ok(())
}

/// Forgets every account's backup of a message (it was edited or deleted).
pub(crate) fn forget(conn: &Connection, message_id: u64) -> Result<(), rusqlite::Error> {
    conn.execute(
        "DELETE FROM key_backups WHERE message_id = ?1",
        [to_sql(message_id)],
    )?;
    Ok(())
}
