//! Numbered schema migrations, tracked with SQLite's `user_version`.

use rusqlite::Connection;

use super::DbError;

/// Migration scripts, in order. Migration `n` (counted from 1) brings `user_version` to `n`.
const MIGRATIONS: &[&str] = &[
    include_str!("../../migrations/0001_initial.sql"),
    include_str!("../../migrations/0002_chat.sql"),
    include_str!("../../migrations/0003_e2e.sql"),
    include_str!("../../migrations/0004_files.sql"),
    include_str!("../../migrations/0005_channel_bitrate.sql"),
    include_str!("../../migrations/0006_chat_password.sql"),
    include_str!("../../migrations/0007_profiles.sql"),
];

/// Schema version of a fully migrated database: the number of migrations.
pub const SCHEMA_VERSION: u32 = MIGRATIONS.len() as u32;

/// Reads the schema version without writing anything.
pub(super) fn version(conn: &Connection) -> Result<u32, DbError> {
    Ok(conn.pragma_query_value(None, "user_version", |row| row.get(0))?)
}

/// Refuses a database written by a newer server, before anything touches the file.
pub(super) fn check_not_newer(conn: &Connection) -> Result<(), DbError> {
    let found = version(conn)?;
    if found > SCHEMA_VERSION {
        return Err(DbError::NewerSchema {
            found,
            supported: SCHEMA_VERSION,
        });
    }
    Ok(())
}

/// Applies every missing migration, each in its own transaction with its version bump.
pub(super) fn apply(conn: &mut Connection) -> Result<(), DbError> {
    check_not_newer(conn)?;
    let current = version(conn)? as usize;
    for (index, script) in MIGRATIONS.iter().enumerate().skip(current) {
        let tx = conn.transaction()?;
        tx.execute_batch(script)?;
        tx.pragma_update(None, "user_version", index as u32 + 1)?;
        tx.commit()?;
    }
    Ok(())
}
