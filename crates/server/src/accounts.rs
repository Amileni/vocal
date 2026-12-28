//! Accounts and session tokens in the database. Every function that depends on the time takes
//! `now_ms`, so tests can move the clock.

use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, ErrorCode, OptionalExtension, params};

use crate::auth::{self, AuthError, PasswordPolicy};
use crate::db::{Db, DbError};
use crate::profiles;

/// A session token stays valid this long after its last use (90 days).
pub const TOKEN_LIFETIME_MS: i64 = 90 * 24 * 60 * 60 * 1000;
/// Longest device name kept; longer ones are cut.
pub const DEVICE_NAME_MAX: usize = 64;

/// Account errors.
#[derive(Debug, thiserror::Error)]
pub enum AccountError {
    #[error(transparent)]
    Auth(#[from] AuthError),
    #[error(transparent)]
    Db(#[from] DbError),
    #[error("this username is already taken")]
    UsernameTaken,
    #[error("the hashing task failed")]
    Join,
}

/// What a login needs to know about an account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub id: u64,
    pub username: String,
    pub display_name: String,
    pub disabled: bool,
    pub password_hash: String,
}

/// The account behind a valid session token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionUser {
    pub user_id: u64,
    pub display_name: String,
}

/// Unix time in milliseconds.
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn id_to_sql(id: u64) -> i64 {
    i64::try_from(id).unwrap_or(i64::MAX)
}

fn id_from_sql(id: i64) -> u64 {
    u64::try_from(id).unwrap_or(0)
}

/// Looks an account up by username, case ignored.
pub fn find_by_username(conn: &Connection, username: &str) -> Result<Option<Account>, DbError> {
    Ok(conn
        .query_row(
            "SELECT id, username, display_name, disabled, password_hash FROM users
             WHERE username = ?1",
            [username],
            |row| {
                Ok(Account {
                    id: id_from_sql(row.get(0)?),
                    username: row.get(1)?,
                    display_name: row.get(2)?,
                    disabled: row.get(3)?,
                    password_hash: row.get(4)?,
                })
            },
        )
        .optional()?)
}

/// Inserts an account whose password is already hashed, with its groups. The display name
/// starts as the username.
pub fn insert_user(
    conn: &mut Connection,
    username: &str,
    password_hash: &str,
    groups: &[u64],
    now_ms: i64,
) -> Result<u64, AccountError> {
    let tx = conn.transaction().map_err(DbError::from)?;
    if profiles::is_taken(&tx, 0, username)? {
        return Err(AccountError::UsernameTaken);
    }
    let inserted = tx.execute(
        "INSERT INTO users (username, password_hash, display_name, disabled, created_at)
         VALUES (?1, ?2, ?1, 0, ?3)",
        params![username, password_hash, now_ms],
    );
    match inserted {
        Ok(_) => {}
        Err(rusqlite::Error::SqliteFailure(e, _)) if e.code == ErrorCode::ConstraintViolation => {
            return Err(AccountError::UsernameTaken);
        }
        Err(e) => return Err(DbError::from(e).into()),
    }
    let user_id = tx.last_insert_rowid();
    for &group in groups {
        tx.execute(
            "INSERT OR IGNORE INTO user_groups (user_id, group_id) VALUES (?1, ?2)",
            params![user_id, id_to_sql(group)],
        )
        .map_err(DbError::from)?;
    }
    tx.commit().map_err(DbError::from)?;
    Ok(id_from_sql(user_id))
}

/// Creates an account: checks the policy, hashes the password off the async runtime, then
/// inserts it with its groups. Used by invitations (phase 2) and by tests.
pub async fn create_user(
    db: &Db,
    username: &str,
    password: &str,
    groups: &[u64],
) -> Result<u64, AccountError> {
    PasswordPolicy::check_username(username)?;
    PasswordPolicy::check_password(password)?;
    let password = password.to_owned();
    let hash = tokio::task::spawn_blocking(move || auth::hash_password(&password))
        .await
        .map_err(|_| AccountError::Join)??;
    let username = username.to_owned();
    let groups = groups.to_vec();
    let now = now_ms();
    db.call(move |conn| Ok(insert_user(conn, &username, &hash, &groups, now)))
        .await?
}

/// Stores a new session for `user_id`, valid 90 days from `now_ms`.
pub fn create_session(
    conn: &Connection,
    user_id: u64,
    device_name: &str,
    token_hash: &[u8; 32],
    now_ms: i64,
) -> Result<(), DbError> {
    let device_name: String = device_name.chars().take(DEVICE_NAME_MAX).collect();
    conn.execute(
        "INSERT INTO sessions (token_hash, user_id, device_name, created_at, last_used_at,
                               expires_at)
         VALUES (?1, ?2, ?3, ?4, ?4, ?5)",
        params![
            token_hash.as_slice(),
            id_to_sql(user_id),
            device_name,
            now_ms,
            now_ms.saturating_add(TOKEN_LIFETIME_MS)
        ],
    )?;
    Ok(())
}

/// The account of a session token that is neither expired nor revoked, whose account is not
/// disabled. Each use pushes the expiry back to 90 days from `now_ms`.
pub fn use_session(
    conn: &Connection,
    token_hash: &[u8; 32],
    now_ms: i64,
) -> Result<Option<SessionUser>, DbError> {
    let user = conn
        .query_row(
            "SELECT u.id, u.display_name FROM sessions s JOIN users u ON u.id = s.user_id
             WHERE s.token_hash = ?1 AND s.expires_at > ?2 AND u.disabled = 0",
            params![token_hash.as_slice(), now_ms],
            |row| {
                Ok(SessionUser {
                    user_id: id_from_sql(row.get(0)?),
                    display_name: row.get(1)?,
                })
            },
        )
        .optional()?;
    if user.is_some() {
        conn.execute(
            "UPDATE sessions SET last_used_at = ?2, expires_at = ?3 WHERE token_hash = ?1",
            params![
                token_hash.as_slice(),
                now_ms,
                now_ms.saturating_add(TOKEN_LIFETIME_MS)
            ],
        )?;
    }
    Ok(user)
}

/// Revokes a session token. Returns whether it existed.
pub fn revoke_session(conn: &Connection, token_hash: &[u8; 32]) -> Result<bool, DbError> {
    Ok(conn.execute(
        "DELETE FROM sessions WHERE token_hash = ?1",
        [token_hash.as_slice()],
    )? > 0)
}
