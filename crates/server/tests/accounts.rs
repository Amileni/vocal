//! Accounts and session tokens in the database (T2.3), with an injected clock.

// `clippy.toml` allows these in `#[test]` functions only; the helpers are test code too.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use vocal_server::accounts::{
    self, AccountError, SessionUser, TOKEN_LIFETIME_MS, create_session, use_session,
};
use vocal_server::auth::{AuthError, token_hash};
use vocal_server::db::Db;
use vocal_server::perm::MEMBER;

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const T0: i64 = 1_800_000_000_000;

async fn open() -> (tempfile::TempDir, Db) {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("vocal.db")).unwrap();
    (dir, db)
}

async fn session_at(db: &Db, user_id: u64, token: [u8; 32], now: i64) {
    db.call(move |conn| create_session(conn, user_id, "laptop", &token_hash(&token), now))
        .await
        .unwrap();
}

async fn use_at(db: &Db, token: [u8; 32], now: i64) -> Option<SessionUser> {
    db.call(move |conn| use_session(conn, &token_hash(&token), now))
        .await
        .unwrap()
}

#[tokio::test]
async fn token_expires_after_90_days_without_use() {
    let (_dir, db) = open().await;
    let user_id = accounts::create_user(&db, "alice", "correct horse battery", &[MEMBER])
        .await
        .unwrap();
    session_at(&db, user_id, [1; 32], T0).await;

    let user = use_at(&db, [1; 32], T0 + 90 * DAY_MS - 1).await;
    assert_eq!(user.map(|u| u.user_id), Some(user_id));

    session_at(&db, user_id, [2; 32], T0).await;
    assert_eq!(use_at(&db, [2; 32], T0 + TOKEN_LIFETIME_MS).await, None);
    assert_eq!(use_at(&db, [3; 32], T0).await, None, "unknown token");
}

#[tokio::test]
async fn token_use_slides_expiry() {
    let (_dir, db) = open().await;
    let user_id = accounts::create_user(&db, "alice", "correct horse battery", &[MEMBER])
        .await
        .unwrap();
    session_at(&db, user_id, [1; 32], T0).await;

    // Used every 60 days, it never expires.
    let mut now = T0;
    for _ in 0..4 {
        now += 60 * DAY_MS;
        assert!(use_at(&db, [1; 32], now).await.is_some(), "at {now}");
    }
    let (last_used, expires): (i64, i64) = db
        .call(|conn| {
            Ok(
                conn.query_row("SELECT last_used_at, expires_at FROM sessions", [], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })?,
            )
        })
        .await
        .unwrap();
    assert_eq!((last_used, expires), (now, now + TOKEN_LIFETIME_MS));
    assert!(
        use_at(&db, [1; 32], now + TOKEN_LIFETIME_MS)
            .await
            .is_none()
    );
}

#[tokio::test]
async fn revoked_token_is_refused() {
    let (_dir, db) = open().await;
    let user_id = accounts::create_user(&db, "alice", "correct horse battery", &[MEMBER])
        .await
        .unwrap();
    session_at(&db, user_id, [1; 32], T0).await;
    let revoked = db
        .call(|conn| accounts::revoke_session(conn, &token_hash(&[1; 32])))
        .await
        .unwrap();
    assert!(revoked);
    assert_eq!(use_at(&db, [1; 32], T0).await, None);
}

#[tokio::test]
async fn create_user_checks_the_policy_and_case_insensitive_uniqueness() {
    let (_dir, db) = open().await;
    let user_id = accounts::create_user(&db, "alice", "correct horse battery", &[MEMBER])
        .await
        .unwrap();
    let groups: Vec<i64> = db
        .call(move |conn| {
            let mut stmt = conn.prepare("SELECT group_id FROM user_groups WHERE user_id = ?1")?;
            let rows = stmt
                .query_map([i64::try_from(user_id).unwrap()], |row| row.get(0))?
                .collect::<Result<_, _>>()?;
            Ok(rows)
        })
        .await
        .unwrap();
    assert_eq!(groups, [3]);

    assert!(matches!(
        accounts::create_user(&db, "alice", "another password", &[]).await,
        Err(AccountError::UsernameTaken)
    ));
    // Uppercase is not a valid username; the database also compares without case.
    assert!(matches!(
        accounts::create_user(&db, "Alice", "another password", &[]).await,
        Err(AccountError::Auth(AuthError::InvalidUsername))
    ));
    let duplicate = db
        .call(|conn| {
            Ok(conn
                .execute(
                    "INSERT INTO users (username, password_hash, display_name, created_at)
                     VALUES ('ALICE', 'x', 'x', 0)",
                    [],
                )
                .is_err())
        })
        .await
        .unwrap();
    assert!(duplicate, "usernames are unique without case");
    assert!(matches!(
        accounts::create_user(&db, "bob", "short", &[]).await,
        Err(AccountError::Auth(AuthError::InvalidPassword))
    ));
}

#[tokio::test]
async fn long_device_names_are_cut() {
    let (_dir, db) = open().await;
    let user_id = accounts::create_user(&db, "alice", "correct horse battery", &[MEMBER])
        .await
        .unwrap();
    let long = "d".repeat(1000);
    let stored: String = db
        .call(move |conn| {
            create_session(conn, user_id, &long, &token_hash(&[9; 32]), T0)?;
            Ok(conn.query_row("SELECT device_name FROM sessions", [], |row| row.get(0))?)
        })
        .await
        .unwrap();
    assert_eq!(stored.len(), accounts::DEVICE_NAME_MAX);
}
