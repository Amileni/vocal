//! Permission resolution (`docs/spec/05-data-permissions.md`, "Resolution").

use rusqlite::{Connection, params};
use vocal_protocol::perm::{ALL, CHANNEL_SCOPE, GLOBAL_SCOPE, VIEW_CHANNEL};

use crate::db::DbError;

/// Built-in group: every permission, everywhere.
pub const ADMINISTRATOR: u64 = 1;
/// Built-in group every user implicitly belongs to.
pub const EVERYONE: u64 = 2;
/// Built-in group given to invited people.
pub const MEMBER: u64 = 3;

/// One of the user's groups and its server-wide permissions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroupPerms {
    pub group_id: u64,
    pub permissions: u32,
}

/// A channel override for one group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Override {
    pub group_id: u64,
    pub allow: u32,
    pub deny: u32,
}

/// Resolves the permissions of a user in a channel.
///
/// `groups` are the user's groups, Everyone included; `overrides` are the channel's overrides
/// (empty outside a channel). Overrides of groups the user is not in are ignored. Only
/// channel-scope bits follow overrides; global bits come from the groups alone.
pub fn resolve(groups: &[GroupPerms], overrides: &[Override]) -> u32 {
    if groups.iter().any(|g| g.group_id == ADMINISTRATOR) {
        return ALL;
    }
    let base = groups.iter().fold(0, |acc, g| acc | g.permissions) & ALL;
    let (allow, deny) = overrides
        .iter()
        .filter(|o| groups.iter().any(|g| g.group_id == o.group_id))
        .fold((0, 0), |(allow, deny), o| (allow | o.allow, deny | o.deny));

    let mut channel = (allow | (base & !deny)) & CHANNEL_SCOPE;
    if channel & VIEW_CHANNEL == 0 {
        channel = 0;
    }
    channel | (base & GLOBAL_SCOPE)
}

/// Reads a user's groups (plus Everyone) and, with `channel_id`, that channel's overrides,
/// then resolves them. Without a channel, only the groups count.
pub fn user_permissions(
    conn: &Connection,
    user_id: u64,
    channel_id: Option<u64>,
) -> Result<u32, DbError> {
    let groups = user_groups(conn, user_id)?;
    let overrides = match channel_id {
        Some(channel_id) => channel_overrides(conn, channel_id)?,
        None => Vec::new(),
    };
    Ok(resolve(&groups, &overrides))
}

/// The user's groups with their permissions, Everyone always included.
pub fn user_groups(conn: &Connection, user_id: u64) -> Result<Vec<GroupPerms>, DbError> {
    let mut stmt = conn.prepare_cached(
        "SELECT g.id, g.permissions FROM groups g
         WHERE g.id = ?2
            OR g.id IN (SELECT group_id FROM user_groups WHERE user_id = ?1)
         ORDER BY g.id",
    )?;
    let rows = stmt.query_map(params![to_sql(user_id), to_sql(EVERYONE)], |row| {
        Ok(GroupPerms {
            group_id: from_sql(row.get(0)?),
            permissions: bits(row.get(1)?),
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Every override of one channel.
pub fn channel_overrides(conn: &Connection, channel_id: u64) -> Result<Vec<Override>, DbError> {
    let mut stmt = conn.prepare_cached(
        "SELECT group_id, allow, deny FROM channel_overrides WHERE channel_id = ?1
         ORDER BY group_id",
    )?;
    let rows = stmt.query_map([to_sql(channel_id)], |row| {
        Ok(Override {
            group_id: from_sql(row.get(0)?),
            allow: bits(row.get(1)?),
            deny: bits(row.get(2)?),
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// SQLite stores integers as `i64`; ids are positive.
fn to_sql(id: u64) -> i64 {
    i64::try_from(id).unwrap_or(i64::MAX)
}

fn from_sql(id: i64) -> u64 {
    u64::try_from(id).unwrap_or(0)
}

/// Keeps the defined bits of a stored permission value.
fn bits(value: i64) -> u32 {
    (value & i64::from(ALL)) as u32
}
