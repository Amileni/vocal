//! Profiles: the name an account shows, with its personal message and its picture
//! (`docs/spec/03-protocol.md`, profiles).

use std::collections::{BTreeSet, HashMap};
use std::time::{Duration, Instant};

use rusqlite::{Connection, OptionalExtension, params};
use unicode_normalization::UnicodeNormalization;
use vocal_protocol::pb;
use vocal_protocol::perm::VIEW_CHANNEL;

use crate::db::DbError;
use crate::perm;
use crate::rate::RateWindow;

/// Longest personal message, in Unicode scalar values.
const MAX_MESSAGE_CHARS: usize = 80;
/// Longest display name, in Unicode scalar values: as long as a username may be.
const MAX_NAME_CHARS: usize = 32;
/// Largest picture, in bytes.
const MAX_AVATAR_LEN: usize = 64 * 1024;
/// Accounts asked for at once.
const MAX_PROFILE_IDS: usize = 100;
/// Changes accepted from one account in [`CHANGE_WINDOW`].
const MAX_CHANGES: usize = 5;
const CHANGE_WINDOW: Duration = Duration::from_secs(60);
/// First bytes of every JPEG file.
const JPEG_START: [u8; 3] = [0xFF, 0xD8, 0xFF];

/// Why a profile request is refused.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ProfileError {
    #[error("{0}")]
    BadRequest(&'static str),
    #[error("the picture is larger than 64 KiB")]
    TooLarge,
    #[error(transparent)]
    Db(#[from] DbError),
}

impl From<rusqlite::Error> for ProfileError {
    fn from(error: rusqlite::Error) -> Self {
        ProfileError::Db(error.into())
    }
}

/// The profile fields of a `VoiceState`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Profile {
    pub display_name: String,
    pub personal_message: String,
    /// BLAKE3 of the picture, empty without one.
    pub avatar_hash: Vec<u8>,
}

/// A checked `SetProfile`.
#[derive(Debug)]
pub(crate) struct Change {
    /// `None`: unchanged; empty: removed.
    personal_message: Option<String>,
    avatar: Option<Vec<u8>>,
    /// `None`: unchanged; empty: the username again.
    display_name: Option<String>,
}

impl Change {
    pub(crate) fn check(request: pb::SetProfile) -> Result<Change, ProfileError> {
        let personal_message = request
            .personal_message
            .as_deref()
            .map(check_message)
            .transpose()?;
        let display_name = request
            .display_name
            .as_deref()
            .map(check_name)
            .transpose()?;
        if let Some(avatar) = &request.avatar {
            check_avatar(avatar)?;
        }
        Ok(Change {
            personal_message,
            avatar: request.avatar,
            display_name,
        })
    }
}

/// One line that cannot disturb the text around it, without the spaces at its ends.
fn check_message(message: &str) -> Result<String, ProfileError> {
    if message.chars().any(breaks_the_line) {
        return Err(ProfileError::BadRequest(
            "the personal message must be a single line without control characters",
        ));
    }
    let message = message.trim();
    if message.chars().count() > MAX_MESSAGE_CHARS {
        return Err(ProfileError::BadRequest(
            "the personal message is longer than 80 characters",
        ));
    }
    Ok(message.to_owned())
}

/// Same rules as a personal message, and something to see.
fn check_name(name: &str) -> Result<String, ProfileError> {
    if name.chars().any(breaks_the_line) {
        return Err(ProfileError::BadRequest(
            "the display name must be a single line without control characters",
        ));
    }
    let name = name.trim();
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(ProfileError::BadRequest(
            "the display name is longer than 32 characters",
        ));
    }
    if !name.is_empty() && name_key(name).is_empty() {
        return Err(ProfileError::BadRequest(
            "the display name has only invisible characters",
        ));
    }
    Ok(name.to_owned())
}

/// What makes two names the same: neither case, spaces, invisible characters nor the way an
/// accent is written count.
fn name_key(name: &str) -> String {
    name.nfkc()
        .filter(|&c| !c.is_whitespace() && !is_invisible(c))
        .flat_map(char::to_lowercase)
        .nfkc()
        .collect()
}

/// The default-ignorable code points of Unicode, and the blank braille pattern.
fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{115F}'..='\u{1160}'
            | '\u{17B4}'..='\u{17B5}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{2800}'
            | '\u{3164}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF0}'..='\u{FFF8}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0000}'..='\u{E0FFF}'
    )
}

/// Whether another account shows this name or signs in with it. Disabled accounts count:
/// their messages are still there. `user_id` is 0 for an account to come.
pub(crate) fn is_taken(conn: &Connection, user_id: i64, name: &str) -> Result<bool, DbError> {
    let key = name_key(name);
    let mut statement = conn.prepare("SELECT username, display_name FROM users WHERE id <> ?1")?;
    let mut rows = statement.query([user_id])?;
    while let Some(row) = rows.next()? {
        for column in 0..2 {
            if name_key(&row.get::<_, String>(column)?) == key {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Control characters, line and paragraph separators, bidirectional controls.
fn breaks_the_line(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{2028}'
                | '\u{2029}'
                | '\u{061C}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
        )
}

fn check_avatar(avatar: &[u8]) -> Result<(), ProfileError> {
    if avatar.len() > MAX_AVATAR_LEN {
        return Err(ProfileError::TooLarge);
    }
    if !avatar.is_empty() && !avatar.starts_with(&JPEG_START) {
        return Err(ProfileError::BadRequest("the picture is not a JPEG"));
    }
    Ok(())
}

fn id_to_sql(id: u64) -> i64 {
    i64::try_from(id).unwrap_or(i64::MAX)
}

/// The profile of one account, empty for an unknown one.
pub(crate) fn of_user(conn: &Connection, user_id: u64) -> Result<Profile, DbError> {
    Ok(conn
        .query_row(
            "SELECT u.display_name, u.personal_message, a.hash FROM users u
             LEFT JOIN avatars a ON a.user_id = u.id WHERE u.id = ?1",
            [id_to_sql(user_id)],
            |row| {
                Ok(Profile {
                    display_name: row.get(0)?,
                    personal_message: row.get(1)?,
                    avatar_hash: row.get::<_, Option<Vec<u8>>>(2)?.unwrap_or_default(),
                })
            },
        )
        .optional()?
        .unwrap_or_default())
}

/// Stores a change, all of it or nothing, and returns the profile it gives.
pub(crate) fn apply(
    conn: &mut Connection,
    user_id: u64,
    change: &Change,
) -> Result<Profile, ProfileError> {
    let id = id_to_sql(user_id);
    let tx = conn.transaction()?;
    if let Some(name) = &change.display_name {
        if name.is_empty() {
            tx.execute(
                "UPDATE users SET display_name = username WHERE id = ?1",
                [id],
            )?;
        } else if is_taken(&tx, id, name)? {
            return Err(ProfileError::BadRequest(
                "someone else already has this name",
            ));
        } else {
            tx.execute(
                "UPDATE users SET display_name = ?2 WHERE id = ?1",
                params![id, name],
            )?;
        }
    }
    if let Some(message) = &change.personal_message {
        tx.execute(
            "UPDATE users SET personal_message = ?2 WHERE id = ?1",
            params![id, message],
        )?;
    }
    match change.avatar.as_deref() {
        None => {}
        Some([]) => {
            tx.execute("DELETE FROM avatars WHERE user_id = ?1", [id])?;
        }
        Some(data) => {
            tx.execute(
                "INSERT INTO avatars (user_id, hash, data) VALUES (?1, ?2, ?3)
                 ON CONFLICT (user_id) DO UPDATE SET hash = excluded.hash, data = excluded.data",
                params![id, blake3::hash(data).as_bytes().as_slice(), data],
            )?;
        }
    }
    let profile = of_user(&tx, user_id)?;
    tx.commit()?;
    Ok(profile)
}

/// The profiles of these accounts; unknown and disabled ones are left out.
pub(crate) fn list(conn: &Connection, user_ids: &[u64]) -> Result<Vec<pb::Profile>, ProfileError> {
    if user_ids.len() > MAX_PROFILE_IDS {
        return Err(ProfileError::BadRequest("more than 100 accounts"));
    }
    let mut statement = conn.prepare(
        "SELECT u.display_name, u.personal_message, a.hash FROM users u
         LEFT JOIN avatars a ON a.user_id = u.id WHERE u.id = ?1 AND u.disabled = 0",
    )?;
    let mut profiles = Vec::new();
    for &user_id in user_ids.iter().collect::<BTreeSet<_>>() {
        let profile = statement
            .query_row([id_to_sql(user_id)], |row| {
                Ok(pb::Profile {
                    user_id,
                    display_name: row.get(0)?,
                    personal_message: row.get(1)?,
                    avatar_hash: row.get::<_, Option<Vec<u8>>>(2)?.unwrap_or_default(),
                })
            })
            .optional()?;
        profiles.extend(profile);
    }
    Ok(profiles)
}

/// The active accounts that may see a channel, by name.
pub(crate) fn of_channel(conn: &Connection, channel_id: u64) -> Result<Vec<pb::Profile>, DbError> {
    let mut statement = conn.prepare(
        "SELECT u.id, u.display_name, u.personal_message, a.hash FROM users u
         LEFT JOIN avatars a ON a.user_id = u.id WHERE u.disabled = 0
         ORDER BY u.display_name COLLATE NOCASE, u.id",
    )?;
    let accounts = statement
        .query_map([], |row| {
            Ok(pb::Profile {
                user_id: u64::try_from(row.get::<_, i64>(0)?).unwrap_or(0),
                display_name: row.get(1)?,
                personal_message: row.get(2)?,
                avatar_hash: row.get::<_, Option<Vec<u8>>>(3)?.unwrap_or_default(),
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut profiles = Vec::new();
    for account in accounts {
        let bits = perm::user_permissions(conn, account.user_id, Some(channel_id))?;
        if bits & VIEW_CHANNEL != 0 {
            profiles.push(account);
        }
    }
    Ok(profiles)
}

/// A picture that an active account shows, by its BLAKE3.
pub(crate) fn avatar(conn: &Connection, hash: &[u8]) -> Result<Option<Vec<u8>>, ProfileError> {
    if hash.len() != blake3::OUT_LEN {
        return Err(ProfileError::BadRequest("invalid picture hash"));
    }
    Ok(conn
        .query_row(
            "SELECT a.data FROM avatars a JOIN users u ON u.id = a.user_id
             WHERE a.hash = ?1 AND u.disabled = 0 LIMIT 1",
            [hash],
            |row| row.get(0),
        )
        .optional()?)
}

/// Changes of each account over the last minute.
#[derive(Debug, Default)]
pub(crate) struct ChangeLimiter {
    accounts: HashMap<u64, RateWindow>,
}

impl ChangeLimiter {
    /// Whether a change of `user_id` at `now` is accepted.
    pub(crate) fn allow(&mut self, user_id: u64, now: Instant) -> bool {
        self.accounts.retain(|_, window| !window.is_idle(now));
        self.accounts
            .entry(user_id)
            .or_insert_with(|| RateWindow::over(CHANGE_WINDOW, MAX_CHANGES))
            .allow(now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_that_look_the_same_are_the_same() {
        for name in [
            "Alice",
            " al ice ",
            "alice\u{2800}",
            "alice\u{3164}",
            "alice\u{FE0F}",
            "al\u{34F}ice",
            "alice\u{2063}",
            "alice\u{E0061}",
            "ａｌｉｃｅ",
        ] {
            assert_eq!(name_key(name), "alice", "{name:?}");
        }
        assert_eq!(name_key("Zoe\u{301}"), name_key("ZOÉ"));
        assert_ne!(name_key("Zoe"), name_key("Zoé"));
    }

    #[test]
    fn five_changes_a_minute_then_the_window_slides() {
        let t0 = Instant::now();
        let mut limiter = ChangeLimiter::default();
        for _ in 0..5 {
            assert!(limiter.allow(1, t0));
        }
        assert!(!limiter.allow(1, t0 + Duration::from_secs(59)));
        assert!(limiter.allow(2, t0 + Duration::from_secs(59)));
        assert!(limiter.allow(1, t0 + Duration::from_secs(60)));
        // Accounts without a recent change take no memory.
        assert!(limiter.allow(3, t0 + Duration::from_secs(300)));
        assert_eq!(limiter.accounts.len(), 1);
    }
}
