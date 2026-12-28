//! Invitations: single-use links that create an account (`docs/spec/06-security.md`), and the
//! first administrator's invitation written at startup.

use std::io::Write;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, ErrorCode, OptionalExtension, params};
use tracing::info;

use crate::accounts::now_ms;
use crate::auth::{self, TOKEN_LEN};
use crate::db::{Db, DbError};
use crate::perm::ADMINISTRATOR;
use crate::profiles;

/// An invitation is valid 7 days.
pub const INVITE_LIFETIME_MS: i64 = 7 * 24 * 60 * 60 * 1000;
/// File, in `data_dir`, that holds the first administrator's invitation link.
pub const FIRST_ADMIN_FILE: &str = "first-admin.url";

/// A new invitation: the token goes into the link and is never stored.
#[derive(Clone, PartialEq, Eq)]
pub struct NewInvite {
    pub token: [u8; TOKEN_LEN],
    pub url: String,
    pub expires_at_ms: i64,
}

/// Why an invitation cannot be redeemed.
#[derive(Debug, thiserror::Error)]
pub enum RedeemError {
    /// Unknown, already used or expired: the three are not told apart.
    #[error("this invitation is invalid, used or expired")]
    Invalid,
    #[error("this username is already taken")]
    UsernameTaken,
    #[error(transparent)]
    Db(#[from] DbError),
}

impl From<rusqlite::Error> for RedeemError {
    fn from(error: rusqlite::Error) -> Self {
        RedeemError::Db(error.into())
    }
}

pub fn token_hex(token: &[u8]) -> String {
    token.iter().map(|b| format!("{b:02x}")).collect()
}

/// A token as it appears in a link: 64 lowercase or uppercase hexadecimal digits.
pub fn parse_token(text: &str) -> Option<[u8; TOKEN_LEN]> {
    if text.len() != TOKEN_LEN * 2 {
        return None;
    }
    let mut token = [0u8; TOKEN_LEN];
    for (i, byte) in token.iter_mut().enumerate() {
        *byte = u8::from_str_radix(text.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(token)
}

/// `<base>/invite/<token>`.
pub fn invite_url(base: &str, token: &[u8]) -> String {
    format!("{}/invite/{}", base.trim_end_matches('/'), token_hex(token))
}

fn id_to_sql(id: u64) -> i64 {
    i64::try_from(id).unwrap_or(i64::MAX)
}

/// Stores the hash of a new invitation into `group_id`, valid 7 days from `now_ms`. Returns
/// the expiry.
pub fn insert(
    conn: &Connection,
    created_by: Option<u64>,
    group_id: u64,
    token_hash: &[u8; 32],
    now_ms: i64,
) -> Result<i64, DbError> {
    let expires_at = now_ms.saturating_add(INVITE_LIFETIME_MS);
    conn.execute(
        "INSERT INTO invites (token_hash, created_by, group_id, expires_at) VALUES (?1, ?2, ?3, ?4)",
        params![
            token_hash.as_slice(),
            created_by.map(id_to_sql),
            id_to_sql(group_id),
            expires_at
        ],
    )?;
    Ok(expires_at)
}

/// Makes a new invitation into `group_id`.
pub async fn create(
    db: &Db,
    base_url: &str,
    created_by: Option<u64>,
    group_id: u64,
) -> Result<NewInvite, DbError> {
    let token = auth::new_token().map_err(|_| DbError::Random)?;
    let hash = auth::token_hash(&token);
    let expires_at_ms = db
        .call(move |conn| insert(conn, created_by, group_id, &hash, now_ms()))
        .await?;
    Ok(NewInvite {
        token,
        url: invite_url(base_url, &token),
        expires_at_ms,
    })
}

/// Whether the invitation exists, is unused and has not expired at `now_ms`.
pub fn is_valid(conn: &Connection, token_hash: &[u8; 32], now_ms: i64) -> Result<bool, DbError> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM invites WHERE token_hash = ?1 AND used_by IS NULL AND expires_at > ?2",
            params![token_hash.as_slice(), now_ms],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

/// Creates the account and marks the invitation used, in one transaction. The account joins
/// the invitation's group. Returns the new user id.
pub fn redeem(
    conn: &mut Connection,
    token_hash: &[u8; 32],
    username: &str,
    password_hash: &str,
    now_ms: i64,
) -> Result<u64, RedeemError> {
    let tx = conn.transaction()?;
    let group: Option<i64> = tx
        .query_row(
            "SELECT group_id FROM invites
             WHERE token_hash = ?1 AND used_by IS NULL AND expires_at > ?2",
            params![token_hash.as_slice(), now_ms],
            |row| row.get(0),
        )
        .optional()?;
    let group = group.ok_or(RedeemError::Invalid)?;
    if profiles::is_taken(&tx, 0, username)? {
        return Err(RedeemError::UsernameTaken);
    }
    let inserted = tx.execute(
        "INSERT INTO users (username, password_hash, display_name, disabled, created_at)
         VALUES (?1, ?2, ?1, 0, ?3)",
        params![username, password_hash, now_ms],
    );
    match inserted {
        Ok(_) => {}
        Err(rusqlite::Error::SqliteFailure(e, _)) if e.code == ErrorCode::ConstraintViolation => {
            return Err(RedeemError::UsernameTaken);
        }
        Err(e) => return Err(e.into()),
    }
    let user_id = tx.last_insert_rowid();
    tx.execute(
        "INSERT INTO user_groups (user_id, group_id) VALUES (?1, ?2)",
        params![user_id, group],
    )?;
    tx.execute(
        "UPDATE invites SET used_by = ?2, used_at = ?3 WHERE token_hash = ?1",
        params![token_hash.as_slice(), user_id, now_ms],
    )?;
    tx.commit()?;
    Ok(u64::try_from(user_id).unwrap_or(0))
}

/// Whether some account that is not disabled belongs to the Administrator group.
pub fn has_active_admin(conn: &Connection) -> Result<bool, DbError> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM user_groups g JOIN users u ON u.id = g.user_id
             WHERE g.group_id = ?1 AND u.disabled = 0 LIMIT 1",
            [id_to_sql(ADMINISTRATOR)],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

/// Deletes the unused first-administrator invitations (made by the server, into
/// Administrator) except `keep`. Returns how many were deleted.
pub fn revoke_first_admin_invites(
    conn: &Connection,
    keep: Option<&[u8; 32]>,
) -> Result<usize, DbError> {
    Ok(conn.execute(
        "DELETE FROM invites
         WHERE created_by IS NULL AND group_id = ?1 AND used_by IS NULL
           AND token_hash IS NOT ?2",
        params![id_to_sql(ADMINISTRATOR), keep.map(|h| h.as_slice())],
    )?)
}

pub fn first_admin_path(data_dir: &Path) -> PathBuf {
    data_dir.join(FIRST_ADMIN_FILE)
}

/// The token in the first-administrator file, if it holds a readable link.
fn first_admin_token(data_dir: &Path) -> Option<[u8; TOKEN_LEN]> {
    let text = std::fs::read_to_string(first_admin_path(data_dir)).ok()?;
    let (_, token) = text.trim().rsplit_once("/invite/")?;
    parse_token(token)
}

/// At startup: without an active administrator, makes sure `data_dir/first-admin.url` holds a
/// valid single-use invitation into the Administrator group (keeping a still valid one, with
/// the current base URL), and
/// logs only the file's path. With an administrator, removes a leftover file.
pub async fn ensure_first_admin(db: &Db, data_dir: &Path, base_url: &str) -> anyhow::Result<()> {
    let path = first_admin_path(data_dir);
    if db.call(|conn| has_active_admin(conn)).await? {
        db.call(|conn| revoke_first_admin_invites(conn, None))
            .await?;
        if path.exists() {
            std::fs::remove_file(&path)?;
        }
        return Ok(());
    }
    if let Some(token) = first_admin_token(data_dir) {
        let hash = auth::token_hash(&token);
        let kept = db
            .call(move |conn| {
                let valid = is_valid(conn, &hash, now_ms())?;
                if valid {
                    revoke_first_admin_invites(conn, Some(&hash))?;
                }
                Ok(valid)
            })
            .await?;
        if kept {
            // Rewritten with the current base URL: `public_url` may have changed since.
            write_private(
                &path,
                format!("{}\n", invite_url(base_url, &token)).as_bytes(),
            )?;
            info!(path = %path.display(), "no administrator yet: open the invitation link in this file");
            return Ok(());
        }
    }
    // Only the link written below may grant the Administrator group.
    db.call(|conn| revoke_first_admin_invites(conn, None))
        .await?;
    let invite = create(db, base_url, None, ADMINISTRATOR).await?;
    write_private(&path, format!("{}\n", invite.url).as_bytes())?;
    info!(path = %path.display(), "no administrator yet: open the invitation link in this file");
    Ok(())
}

/// After a redemption: deletes the first-administrator file if it held this token.
pub fn forget_first_admin(data_dir: &Path, token: &[u8; TOKEN_LEN]) -> std::io::Result<()> {
    if first_admin_token(data_dir).as_ref() == Some(token) {
        std::fs::remove_file(first_admin_path(data_dir))?;
    }
    Ok(())
}

#[cfg(unix)]
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    file.write_all(bytes)
}

#[cfg(not(unix))]
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::File::create(path)?.write_all(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_round_trip_through_links() {
        let token = [0xAB; TOKEN_LEN];
        let url = invite_url("https://vocal.example.org/", &token);
        assert_eq!(
            url,
            format!("https://vocal.example.org/invite/{}", "ab".repeat(32))
        );
        assert_eq!(parse_token(&"AB".repeat(32)), Some(token));
        assert_eq!(parse_token("abc"), None);
        assert_eq!(parse_token(&"zz".repeat(32)), None);
        assert_eq!(parse_token(&"é".repeat(32)), None);
    }
}
