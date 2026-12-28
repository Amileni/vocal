//! Channels stored in the database, each user's permissions in them, and the
//! `vocal-server channel` commands (decision D5).

use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};
use vocal_protocol::pb;
use vocal_protocol::perm::{JOIN_VOICE, SPEAK, VIEW_CHANNEL};
use vocal_protocol::{MAX_BITRATE_KBPS, MIN_BITRATE_KBPS};

use crate::db::{self, Db, DbError};
use crate::perm::{self, EVERYONE, GroupPerms, Override};

/// Longest channel name, in characters.
pub const NAME_MAX: usize = 64;
/// Key of `server_meta`: the highest channel id in use when a channel was last removed.
const LAST_REMOVED: &str = "last_channel_id";
/// Key of `server_meta`: the highest message id in use at that time. Clients keep what they
/// decrypted by message id, so an id used again would show them the old message.
pub(crate) const LAST_REMOVED_MESSAGE: &str = "last_message_id";
/// File in `data_dir` that the running server keeps locked.
pub const LOCK_FILE: &str = "vocal.lock";

/// One channel row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Channel {
    pub id: u64,
    /// `0` for a root channel.
    pub parent_id: u64,
    pub name: String,
    pub position: u32,
    pub profile: pb::AudioProfile,
    /// Voice bitrate; `0` = the profile's own.
    pub bitrate_kbps: u32,
}

/// Why a channel command failed.
#[derive(Debug, thiserror::Error)]
pub enum ChannelError {
    #[error("no channel with id {0}")]
    NotFound(u64),
    #[error("a channel name has 1 to {NAME_MAX} characters and no control characters")]
    InvalidName,
    #[error(
        "a bitrate is {MIN_BITRATE_KBPS} to {MAX_BITRATE_KBPS} kb/s, or 0 for the profile's own"
    )]
    InvalidBitrate,
    #[error("a sub-channel cannot have sub-channels")]
    TooDeep,
    #[error(transparent)]
    Db(#[from] DbError),
}

impl From<rusqlite::Error> for ChannelError {
    fn from(error: rusqlite::Error) -> Self {
        ChannelError::Db(error.into())
    }
}

/// Every channel, parents before children, siblings by position then id.
pub fn list(conn: &Connection) -> Result<Vec<Channel>, DbError> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, parent_id, name, position, profile, bitrate_kbps
         FROM channels ORDER BY position, id",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(Channel {
            id: from_sql(row.get(0)?),
            parent_id: row.get::<_, Option<i64>>(1)?.map_or(0, from_sql),
            name: row.get(2)?,
            position: u32::try_from(row.get::<_, i64>(3)?).unwrap_or(0),
            profile: pb::AudioProfile::try_from(row.get::<_, i32>(4)?).unwrap_or_default(),
            bitrate_kbps: row.get(5)?,
        })
    })?;
    let all = rows.collect::<Result<Vec<_>, _>>()?;
    Ok(tree_order(all))
}

/// Depth-first order: each channel is followed by its children; orphans are dropped.
fn tree_order(all: Vec<Channel>) -> Vec<Channel> {
    let mut children: BTreeMap<u64, Vec<Channel>> = BTreeMap::new();
    for channel in all {
        children.entry(channel.parent_id).or_default().push(channel);
    }
    let mut ordered = Vec::new();
    let mut stack: Vec<Channel> = children.remove(&0).unwrap_or_default();
    stack.reverse();
    while let Some(channel) = stack.pop() {
        let id = channel.id;
        ordered.push(channel);
        if let Some(mut kids) = children.remove(&id) {
            kids.reverse();
            stack.extend(kids);
        }
    }
    ordered
}

fn check_name(name: &str) -> Result<String, ChannelError> {
    let name = name.trim();
    let count = name.chars().count();
    if count == 0 || count > NAME_MAX || name.chars().any(char::is_control) {
        return Err(ChannelError::InvalidName);
    }
    Ok(name.to_owned())
}

/// Whether a new channel may go under `parent_id`: at the top or in a top channel. Deeper
/// ones made before this limit stay.
fn check_parent(conn: &Connection, parent_id: u64) -> Result<(), ChannelError> {
    if parent_id == 0 {
        return Ok(());
    }
    let grandparent: Option<Option<i64>> = conn
        .query_row(
            "SELECT parent_id FROM channels WHERE id = ?1",
            [to_sql(parent_id)],
            |row| row.get(0),
        )
        .optional()?;
    match grandparent {
        None => Err(ChannelError::NotFound(parent_id)),
        Some(Some(_)) => Err(ChannelError::TooDeep),
        Some(None) => Ok(()),
    }
}

/// Adds a channel after its siblings, at the top or in a top channel. Returns its id.
pub fn add(
    conn: &Connection,
    name: &str,
    parent_id: u64,
    profile: pb::AudioProfile,
    bitrate_kbps: u32,
) -> Result<u64, ChannelError> {
    let name = check_name(name)?;
    check_bitrate(bitrate_kbps)?;
    check_parent(conn, parent_id)?;
    let parent = (parent_id != 0).then(|| to_sql(parent_id));
    let position: i64 = conn.query_row(
        "SELECT COALESCE(MAX(position) + 1, 0) FROM channels WHERE parent_id IS ?1",
        [parent],
        |row| row.get(0),
    )?;
    conn.execute(
        "INSERT INTO channels (id, parent_id, name, position, profile, bitrate_kbps)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            next_id(conn)?,
            parent,
            name,
            position,
            profile as i32,
            bitrate_kbps
        ],
    )?;
    Ok(from_sql(conn.last_insert_rowid()))
}

/// An id no channel ever had: offline devices still hold the encrypted group of a deleted
/// channel under its id.
fn next_id(conn: &Connection) -> Result<i64, DbError> {
    Ok(conn.query_row(
        "SELECT 1 + MAX(COALESCE((SELECT MAX(id) FROM channels), 0),
                        COALESCE((SELECT MAX(channel_id) FROM events), 0),
                        COALESCE((SELECT value FROM server_meta WHERE key = ?1), 0))",
        [LAST_REMOVED],
        |row| row.get(0),
    )?)
}

/// Replaces the settings of a channel: its name, its profile and its bitrate.
pub fn update(
    conn: &Connection,
    id: u64,
    name: &str,
    profile: pb::AudioProfile,
    bitrate_kbps: u32,
) -> Result<(), ChannelError> {
    let name = check_name(name)?;
    check_bitrate(bitrate_kbps)?;
    let changed = conn.execute(
        "UPDATE channels SET name = ?2, profile = ?3, bitrate_kbps = ?4 WHERE id = ?1",
        params![to_sql(id), name, profile as i32, bitrate_kbps],
    )?;
    if changed == 0 {
        return Err(ChannelError::NotFound(id));
    }
    Ok(())
}

/// `0` (the profile's own) or a value in the allowed range.
pub fn check_bitrate(kbps: u32) -> Result<(), ChannelError> {
    if kbps == 0 || (MIN_BITRATE_KBPS..=MAX_BITRATE_KBPS).contains(&kbps) {
        Ok(())
    } else {
        Err(ChannelError::InvalidBitrate)
    }
}

/// Sets the voice bitrate of a channel; `0` goes back to the profile's own.
pub fn set_bitrate(conn: &Connection, id: u64, kbps: u32) -> Result<(), ChannelError> {
    check_bitrate(kbps)?;
    let changed = conn.execute(
        "UPDATE channels SET bitrate_kbps = ?2 WHERE id = ?1",
        params![to_sql(id), kbps],
    )?;
    if changed == 0 {
        return Err(ChannelError::NotFound(id));
    }
    Ok(())
}

pub fn rename(conn: &Connection, id: u64, name: &str) -> Result<(), ChannelError> {
    let name = check_name(name)?;
    let changed = conn.execute(
        "UPDATE channels SET name = ?2 WHERE id = ?1",
        params![to_sql(id), name],
    )?;
    if changed == 0 {
        return Err(ChannelError::NotFound(id));
    }
    Ok(())
}

/// Removes a channel and its sub-channels, with their overrides, messages and events. The
/// bytes of their files go with the next sweep.
pub fn remove(conn: &Connection, id: u64) -> Result<(), ChannelError> {
    let tx = conn.unchecked_transaction()?;
    for (key, table) in [
        (LAST_REMOVED, "channels"),
        (LAST_REMOVED_MESSAGE, "messages"),
    ] {
        tx.execute(
            &format!(
                "INSERT INTO server_meta (key, value)
                 VALUES (?1, (SELECT COALESCE(MAX(id), 0) FROM {table}))
                 ON CONFLICT (key) DO UPDATE SET value = MAX(value, excluded.value)"
            ),
            [key],
        )?;
    }
    if tx.execute("DELETE FROM channels WHERE id = ?1", [to_sql(id)])? == 0 {
        return Err(ChannelError::NotFound(id));
    }
    tx.execute(
        "DELETE FROM events
         WHERE channel_id <> 0 AND channel_id NOT IN (SELECT id FROM channels)",
        [],
    )?;
    tx.commit()?;
    Ok(())
}

/// What one user may do: global bits, bits per visible channel, and badges.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Access {
    pub global: u32,
    /// Resolved bits of every channel the user can see; hidden channels are absent.
    pub channels: BTreeMap<u64, u32>,
    /// The user's groups other than Everyone, by group position.
    pub badges: Vec<pb::Badge>,
}

impl Access {
    /// Bits in a channel; `0` if it is hidden or unknown.
    pub fn in_channel(&self, channel_id: u64) -> u32 {
        self.channels.get(&channel_id).copied().unwrap_or(0)
    }

    pub fn can_see(&self, channel_id: u64) -> bool {
        self.in_channel(channel_id) & VIEW_CHANNEL != 0
    }

    /// Member of the built-in Administrator group.
    pub fn is_administrator(&self) -> bool {
        self.badges
            .iter()
            .any(|badge| badge.group_id == perm::ADMINISTRATOR)
    }

    /// Every channel the user can see.
    pub fn visible(&self) -> std::collections::BTreeSet<u64> {
        self.channels
            .iter()
            .filter(|&(_, &bits)| bits & VIEW_CHANNEL != 0)
            .map(|(&id, _)| id)
            .collect()
    }

    /// Seeing the channel and `JOIN_VOICE` there: needed to join and to stay.
    pub fn can_join(&self, channel_id: u64) -> bool {
        let bits = self.in_channel(channel_id);
        bits & VIEW_CHANNEL != 0 && bits & JOIN_VOICE != 0
    }

    pub fn can_speak(&self, channel_id: u64) -> bool {
        self.can_join(channel_id) && self.in_channel(channel_id) & SPEAK != 0
    }
}

/// Resolves a user's permissions in every channel of `channels`.
pub fn access(conn: &Connection, user_id: u64, channels: &[Channel]) -> Result<Access, DbError> {
    let groups: Vec<GroupPerms> = perm::user_groups(conn, user_id)?;
    let overrides = all_overrides(conn)?;
    let none = Vec::new();
    let mut visible = BTreeMap::new();
    for channel in channels {
        let bits = perm::resolve(&groups, overrides.get(&channel.id).unwrap_or(&none));
        if bits & VIEW_CHANNEL != 0 {
            visible.insert(channel.id, bits);
        }
    }
    Ok(Access {
        global: perm::resolve(&groups, &[]),
        channels: visible,
        badges: badges(conn, user_id)?,
    })
}

fn all_overrides(conn: &Connection) -> Result<BTreeMap<u64, Vec<Override>>, DbError> {
    let mut stmt =
        conn.prepare_cached("SELECT channel_id, group_id, allow, deny FROM channel_overrides")?;
    let mut map: BTreeMap<u64, Vec<Override>> = BTreeMap::new();
    let rows = stmt.query_map([], |row| {
        Ok((
            from_sql(row.get(0)?),
            Override {
                group_id: from_sql(row.get(1)?),
                allow: bits(row.get(2)?),
                deny: bits(row.get(3)?),
            },
        ))
    })?;
    for row in rows {
        let (channel, o) = row?;
        map.entry(channel).or_default().push(o);
    }
    Ok(map)
}

fn badges(conn: &Connection, user_id: u64) -> Result<Vec<pb::Badge>, DbError> {
    let mut stmt = conn.prepare_cached(
        "SELECT g.id, g.name, g.color, g.icon FROM groups g
         JOIN user_groups ug ON ug.group_id = g.id
         WHERE ug.user_id = ?1 AND g.id <> ?2
         ORDER BY g.position, g.id",
    )?;
    let rows = stmt.query_map(params![to_sql(user_id), to_sql(EVERYONE)], |row| {
        Ok(pb::Badge {
            group_id: from_sql(row.get(0)?),
            name: row.get(1)?,
            color: row
                .get::<_, Option<i64>>(2)?
                .map(|c| format!("#{:06x}", c & 0xFF_FFFF))
                .unwrap_or_default(),
            icon: row.get::<_, Option<String>>(3)?.unwrap_or_default(),
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Whether a connected session must end: its account is disabled or its token is revoked or
/// expired.
pub fn session_ended(
    conn: &Connection,
    token_hash: &[u8; 32],
    now_ms: i64,
) -> Result<bool, DbError> {
    let alive = conn
        .query_row(
            "SELECT 1 FROM sessions s JOIN users u ON u.id = s.user_id
             WHERE s.token_hash = ?1 AND s.expires_at > ?2 AND u.disabled = 0",
            params![token_hash.as_slice(), now_ms],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    Ok(!alive)
}

// ------------------------------------------------------------------ data_dir lock

/// Held by the running server; the channel commands take it too, so they never change a
/// database a server is using.
#[derive(Debug)]
pub struct DataDirLock {
    _file: File,
}

/// Why the lock cannot be taken.
#[derive(Debug, thiserror::Error)]
pub enum LockError {
    #[error("a vocal-server is running on {0}; stop it first")]
    InUse(PathBuf),
    #[error("cannot lock {0}: {1}")]
    Io(PathBuf, #[source] std::io::Error),
}

pub fn lock_data_dir(data_dir: &Path) -> Result<DataDirLock, LockError> {
    let path = data_dir.join(LOCK_FILE);
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|e| LockError::Io(path.clone(), e))?;
    match file.try_lock() {
        Ok(()) => Ok(DataDirLock { _file: file }),
        Err(std::fs::TryLockError::WouldBlock) => Err(LockError::InUse(data_dir.to_owned())),
        Err(std::fs::TryLockError::Error(e)) => Err(LockError::Io(path, e)),
    }
}

// ------------------------------------------------------------------ commands

/// `vocal-server channel ...`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChannelCommand {
    List,
    Add {
        name: String,
        parent_id: u64,
        profile: pb::AudioProfile,
        bitrate_kbps: u32,
    },
    /// `kbps`: `0` for the profile's own.
    Bitrate {
        id: u64,
        kbps: u32,
    },
    Rename {
        id: u64,
        name: String,
    },
    Remove {
        id: u64,
    },
}

/// Runs a channel command on `data_dir`'s database, refused while a server uses it. Returns
/// the text to print.
pub async fn run_command(data_dir: &Path, command: ChannelCommand) -> anyhow::Result<String> {
    std::fs::create_dir_all(data_dir)?;
    let _lock = lock_data_dir(data_dir)?;
    let db = Db::open(&db::path_in(data_dir))?;
    let text = db
        .call(move |conn| {
            let result = match command {
                ChannelCommand::List => Ok(format_list(&list(conn)?)),
                ChannelCommand::Add {
                    name,
                    parent_id,
                    profile,
                    bitrate_kbps,
                } => add(conn, &name, parent_id, profile, bitrate_kbps)
                    .map(|id| format!("added channel {id}")),
                ChannelCommand::Bitrate { id, kbps } => {
                    set_bitrate(conn, id, kbps).map(|()| format!("set the bitrate of channel {id}"))
                }
                ChannelCommand::Rename { id, name } => {
                    rename(conn, id, &name).map(|()| format!("renamed channel {id}"))
                }
                ChannelCommand::Remove { id } => {
                    remove(conn, id).map(|()| format!("removed channel {id}"))
                }
            };
            Ok(result)
        })
        .await??;
    Ok(text)
}

fn format_list(channels: &[Channel]) -> String {
    let mut depth: BTreeMap<u64, usize> = BTreeMap::new();
    let mut out = String::new();
    for channel in channels {
        let level = if channel.parent_id == 0 {
            0
        } else {
            depth.get(&channel.parent_id).map_or(0, |d| d + 1)
        };
        depth.insert(channel.id, level);
        let bitrate = match channel.bitrate_kbps {
            0 => String::new(),
            kbps => format!(", {kbps} kb/s"),
        };
        out.push_str(&format!(
            "{:>4}  {}{}  ({}{bitrate})\n",
            channel.id,
            "  ".repeat(level),
            channel.name,
            profile_name(channel.profile)
        ));
    }
    out
}

/// Names used on the command line.
pub fn profile_name(profile: pb::AudioProfile) -> &'static str {
    match profile {
        pb::AudioProfile::Voice => "voice",
        pb::AudioProfile::LowLatency => "low-latency",
        pb::AudioProfile::Eco => "eco",
        pb::AudioProfile::Music => "music",
        pb::AudioProfile::Lossy => "lossy",
    }
}

pub fn parse_profile(text: &str) -> Option<pb::AudioProfile> {
    [
        pb::AudioProfile::Voice,
        pb::AudioProfile::LowLatency,
        pb::AudioProfile::Eco,
        pb::AudioProfile::Music,
        pb::AudioProfile::Lossy,
    ]
    .into_iter()
    .find(|&p| profile_name(p).eq_ignore_ascii_case(text))
}

fn to_sql(id: u64) -> i64 {
    i64::try_from(id).unwrap_or(i64::MAX)
}

fn from_sql(id: i64) -> u64 {
    u64::try_from(id).unwrap_or(0)
}

fn bits(value: i64) -> u32 {
    (value & i64::from(vocal_protocol::perm::ALL)) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn channel(id: u64, parent_id: u64, position: u32) -> Channel {
        Channel {
            id,
            parent_id,
            name: format!("c{id}"),
            position,
            profile: pb::AudioProfile::Voice,
            bitrate_kbps: 0,
        }
    }

    #[test]
    fn tree_order_puts_children_after_parents() {
        // `list` reads rows sorted by position, then id.
        let rows = vec![
            channel(1, 0, 0),
            channel(4, 1, 0),
            channel(2, 0, 1),
            channel(5, 2, 0),
            channel(3, 1, 1),
        ];
        let ids: Vec<u64> = tree_order(rows).iter().map(|c| c.id).collect();
        assert_eq!(ids, vec![1, 4, 3, 2, 5]);
    }

    #[test]
    fn names_are_checked() {
        assert!(check_name("").is_err());
        assert!(check_name("   ").is_err());
        assert!(check_name("a\nb").is_err());
        assert!(check_name(&"x".repeat(NAME_MAX + 1)).is_err());
        assert_eq!(check_name("  Games ").unwrap(), "Games");
    }

    #[test]
    fn profiles_parse() {
        assert_eq!(
            parse_profile("Low-Latency"),
            Some(pb::AudioProfile::LowLatency)
        );
        assert_eq!(parse_profile("loud"), None);
    }
}
