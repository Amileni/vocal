//! Permission resolution (T2.2), with the cases of docs/spec/05-data-permissions.md.

// `clippy.toml` allows these in `#[test]` functions only; the helpers are test code too.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use vocal_protocol::perm::{
    ALL, ATTACH_FILES, BAN, CHANNEL_SCOPE, JOIN_VOICE, KICK_MOVE, MANAGE_CHANNELS, MANAGE_GROUPS,
    MANAGE_MESSAGES, MANAGE_SERVER, MANAGE_USERS, SEND_MESSAGES, SPEAK, VIEW_CHANNEL,
};
use vocal_server::db::Db;
use vocal_server::perm::{self, ADMINISTRATOR, EVERYONE, GroupPerms, MEMBER, Override, resolve};

const DJ: u64 = 10;
const OTHER: u64 = 11;

fn group(group_id: u64, permissions: u32) -> GroupPerms {
    GroupPerms {
        group_id,
        permissions,
    }
}

fn over(group_id: u64, allow: u32, deny: u32) -> Override {
    Override {
        group_id,
        allow,
        deny,
    }
}

const MEMBER_BITS: u32 = VIEW_CHANNEL | JOIN_VOICE | SPEAK | SEND_MESSAGES | ATTACH_FILES;

#[test]
fn bits_match_the_spec() {
    let bits = [
        VIEW_CHANNEL,
        JOIN_VOICE,
        SPEAK,
        SEND_MESSAGES,
        ATTACH_FILES,
        MANAGE_MESSAGES,
        KICK_MOVE,
        BAN,
        MANAGE_CHANNELS,
        MANAGE_USERS,
        MANAGE_GROUPS,
        MANAGE_SERVER,
    ];
    for (index, bit) in bits.iter().enumerate() {
        assert_eq!(*bit, 1 << index);
    }
    assert_eq!(CHANNEL_SCOPE, 0b11_1111);
    assert_eq!(ALL, 0xFFF);
}

#[test]
fn two_groups_only_one_grants_speak() {
    let groups = [
        group(EVERYONE, VIEW_CHANNEL | JOIN_VOICE),
        group(DJ, SPEAK),
        group(OTHER, VIEW_CHANNEL),
    ];
    assert_ne!(resolve(&groups, &[]) & SPEAK, 0);
}

#[test]
fn channel_denied_to_everyone_is_seen_by_dj_member() {
    let overrides = [over(EVERYONE, 0, VIEW_CHANNEL), over(DJ, VIEW_CHANNEL, 0)];
    let groups = [group(EVERYONE, 0), group(MEMBER, MEMBER_BITS), group(DJ, 0)];
    let resolved = resolve(&groups, &overrides);
    assert_ne!(resolved & VIEW_CHANNEL, 0);
    assert_eq!(resolved & CHANNEL_SCOPE, MEMBER_BITS);
}

#[test]
fn channel_denied_to_everyone_is_hidden_from_non_dj_member() {
    let overrides = [over(EVERYONE, 0, VIEW_CHANNEL), over(DJ, VIEW_CHANNEL, 0)];
    let groups = [group(EVERYONE, 0), group(MEMBER, MEMBER_BITS)];
    assert_eq!(resolve(&groups, &overrides) & CHANNEL_SCOPE, 0);
}

#[test]
fn administrator_ignores_deny_on_everyone() {
    let overrides = [over(EVERYONE, 0, CHANNEL_SCOPE)];
    let groups = [group(EVERYONE, 0), group(ADMINISTRATOR, 0)];
    assert_eq!(resolve(&groups, &overrides), ALL);
}

#[test]
fn view_denied_denies_send_even_if_allowed() {
    let overrides = [
        over(EVERYONE, 0, VIEW_CHANNEL),
        over(MEMBER, SEND_MESSAGES, 0),
    ];
    let groups = [group(EVERYONE, 0), group(MEMBER, MEMBER_BITS)];
    let resolved = resolve(&groups, &overrides);
    assert_eq!(resolved & SEND_MESSAGES, 0);
    assert_eq!(resolved & CHANNEL_SCOPE, 0);
}

#[test]
fn allow_wins_over_deny_from_another_group() {
    let overrides = [over(EVERYONE, 0, SPEAK), over(DJ, SPEAK, 0)];
    let groups = [group(EVERYONE, 0), group(MEMBER, MEMBER_BITS), group(DJ, 0)];
    assert_ne!(resolve(&groups, &overrides) & SPEAK, 0);
}

#[test]
fn overrides_of_other_groups_are_ignored() {
    let overrides = [over(DJ, MANAGE_MESSAGES, 0), over(OTHER, 0, SPEAK)];
    let groups = [group(EVERYONE, 0), group(MEMBER, MEMBER_BITS)];
    assert_eq!(resolve(&groups, &overrides), MEMBER_BITS);
}

#[test]
fn global_bits_ignore_channel_overrides() {
    let global = KICK_MOVE | MANAGE_USERS;
    let overrides = [
        over(EVERYONE, MANAGE_SERVER | BAN, KICK_MOVE | MANAGE_USERS),
        over(MEMBER, MANAGE_GROUPS, 0),
    ];
    let groups = [group(EVERYONE, 0), group(MEMBER, MEMBER_BITS | global)];
    let resolved = resolve(&groups, &overrides);
    assert_eq!(resolved & !CHANNEL_SCOPE, global);
    // Global bits stay even where the channel is hidden.
    let hidden = [over(EVERYONE, 0, VIEW_CHANNEL)];
    assert_eq!(resolve(&groups, &hidden), global);
}

#[test]
fn unknown_bits_are_dropped() {
    let groups = [group(EVERYONE, MEMBER_BITS | 1 << 20)];
    assert_eq!(resolve(&groups, &[]), MEMBER_BITS);
}

/// A small deterministic generator, so the property test needs no extra crate.
struct XorShift(u64);

impl XorShift {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn bits(&mut self) -> u32 {
        self.next() as u32
    }
}

#[test]
fn administrator_always_gets_every_bit() {
    let mut rng = XorShift(0x5EED_2026_1219);
    for _ in 0..10_000 {
        let mut groups: Vec<GroupPerms> = (0..rng.below(5))
            .map(|_| group(2 + rng.below(20), rng.bits()))
            .collect();
        let at = rng.below(groups.len() as u64 + 1) as usize;
        groups.insert(at, group(ADMINISTRATOR, rng.bits()));
        let overrides: Vec<Override> = (0..rng.below(6))
            .map(|_| over(1 + rng.below(20), rng.bits(), rng.bits()))
            .collect();
        assert_eq!(
            resolve(&groups, &overrides),
            ALL,
            "{groups:?} {overrides:?}"
        );
    }
}

// ---------------------------------------------------------------- from the database

async fn open() -> (tempfile::TempDir, Db) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("vocal.db")).unwrap();
    db.call(|conn| {
        conn.execute_batch(
            "INSERT INTO users (id, username, password_hash, display_name, created_at) VALUES
                 (1, 'alone', 'x', 'Alone', 0),
                 (2, 'member', 'x', 'Member', 0),
                 (3, 'admin', 'x', 'Admin', 0),
                 (4, 'dj', 'x', 'DJ', 0);
             INSERT INTO groups (id, name, position, permissions) VALUES (10, 'DJ', 3, 0);
             INSERT INTO user_groups (user_id, group_id) VALUES (2, 3), (3, 1), (4, 3), (4, 10);
             UPDATE groups SET permissions = 1 WHERE id = 2;
             INSERT INTO channel_overrides (channel_id, group_id, allow, deny) VALUES
                 (3, 2, 0, 1), (3, 10, 1, 0);",
        )?;
        Ok(())
    })
    .await
    .unwrap();
    (dir, db)
}

async fn permissions(db: &Db, user_id: u64, channel_id: Option<u64>) -> u32 {
    db.call(move |conn| perm::user_permissions(conn, user_id, channel_id))
        .await
        .unwrap()
}

#[tokio::test]
async fn everyone_is_implicit() {
    let (_dir, db) = open().await;
    // User 1 belongs to no group: Everyone's bits (VIEW_CHANNEL here) apply.
    assert_eq!(permissions(&db, 1, None).await, VIEW_CHANNEL);
    assert_eq!(permissions(&db, 1, Some(1)).await, VIEW_CHANNEL);
}

#[tokio::test]
async fn database_groups_and_overrides_are_used() {
    let (_dir, db) = open().await;
    assert_eq!(permissions(&db, 2, Some(1)).await, MEMBER_BITS);
    // Channel 3 ("Music") hides itself from Everyone but DJ allows it.
    assert_eq!(permissions(&db, 2, Some(3)).await, 0);
    assert_eq!(permissions(&db, 4, Some(3)).await, MEMBER_BITS);
    assert_eq!(permissions(&db, 3, Some(3)).await, ALL);
}

#[tokio::test]
async fn unknown_user_gets_only_everyone() {
    let (_dir, db) = open().await;
    assert_eq!(permissions(&db, 99, Some(1)).await, VIEW_CHANNEL);
}
