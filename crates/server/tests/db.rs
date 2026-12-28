//! Database opening and migrations (T2.1).

// `clippy.toml` allows these in `#[test]` functions only; the helpers are test code too.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use rusqlite::Connection;
use vocal_server::db::{self, Db, DbError, SCHEMA_VERSION};

fn user_version(path: &Path) -> u32 {
    Connection::open(path)
        .unwrap()
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap()
}

/// Every table and row of the database, as text, to compare two states.
async fn dump(db: &Db) -> Vec<String> {
    db.call(|conn| {
        let mut out = Vec::new();
        let tables: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_schema WHERE type = 'table' ORDER BY name")?
            .query_map([], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        for table in tables {
            let mut stmt = conn.prepare(&format!("SELECT * FROM \"{table}\" ORDER BY 1"))?;
            let columns = stmt.column_count();
            let rows = stmt.query_map([], |row| {
                let mut line = table.clone();
                for i in 0..columns {
                    let value: rusqlite::types::Value = row.get(i)?;
                    line.push_str(&format!(" {value:?}"));
                }
                Ok(line)
            })?;
            for row in rows {
                out.push(row?);
            }
        }
        Ok(out)
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn migrations_apply_on_empty_database() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vocal.db");
    let db = Db::open(&path).unwrap();

    let version = db
        .call(|conn| Ok(conn.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))?))
        .await
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    assert_eq!(SCHEMA_VERSION, 7);

    let groups = db
        .call(|conn| {
            let mut stmt =
                conn.prepare("SELECT id, name, permissions, builtin FROM groups ORDER BY id")?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, u32>(2)?,
                        row.get::<_, bool>(3)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .await
        .unwrap();
    assert_eq!(
        groups,
        vec![
            (1, "Administrator".to_owned(), 0xFFF, true),
            (2, "Everyone".to_owned(), 0, true),
            (3, "Member".to_owned(), 0b1_1111, true),
        ]
    );

    let channels = db
        .call(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, parent_id, name, position, profile FROM channels ORDER BY id",
            )?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, Option<i64>>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, i32>(4)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .await
        .unwrap();
    use vocal_protocol::pb::AudioProfile;
    assert_eq!(
        channels,
        vec![
            (1, None, "Lobby".to_owned(), 0, AudioProfile::Voice as i32),
            (
                2,
                None,
                "Low latency".to_owned(),
                1,
                AudioProfile::LowLatency as i32
            ),
            (3, None, "Music".to_owned(), 2, AudioProfile::Music as i32),
        ]
    );

    let tables = db
        .call(|conn| {
            let mut stmt = conn.prepare(
                "SELECT name FROM sqlite_schema WHERE type = 'table' \
                 AND name NOT LIKE 'sqlite_%' ORDER BY name",
            )?;
            let rows = stmt
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .await
        .unwrap();
    assert_eq!(
        tables,
        [
            "avatars",
            "channel_members",
            "channel_overrides",
            "channels",
            "devices",
            "events",
            "files",
            "groups",
            "identity_keys",
            "invites",
            "key_backups",
            "message_files",
            "messages",
            "mls_groups",
            "mls_handshakes",
            "mls_public_state",
            "read_state",
            "server_meta",
            "sessions",
            "user_groups",
            "users",
        ]
    );
}

#[tokio::test]
async fn migrations_are_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vocal.db");
    let first = {
        let db = Db::open(&path).unwrap();
        dump(&db).await
    };
    let db = Db::open(&path).unwrap();
    assert_eq!(dump(&db).await, first);
    drop(db);
    assert_eq!(user_version(&path), SCHEMA_VERSION);
}

#[tokio::test]
async fn newer_schema_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vocal.db");
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("CREATE TABLE future (x INTEGER);")
            .unwrap();
        conn.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
            .unwrap();
    }
    let before = std::fs::read(&path).unwrap();

    match Db::open(&path) {
        Err(DbError::NewerSchema { found, supported }) => {
            assert_eq!(found, SCHEMA_VERSION + 1);
            assert_eq!(supported, SCHEMA_VERSION);
        }
        Err(other) => panic!("unexpected error: {other}"),
        Ok(_) => panic!("a newer schema must be refused"),
    }

    assert_eq!(std::fs::read(&path).unwrap(), before);
    let mut names: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    names.sort();
    assert_eq!(names, ["vocal.db"]);
}

#[tokio::test]
async fn foreign_keys_are_enforced() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("vocal.db")).unwrap();
    let result = db
        .call(|conn| {
            conn.execute(
                "INSERT INTO user_groups (user_id, group_id) VALUES (42, 3)",
                [],
            )?;
            Ok(())
        })
        .await;
    match result {
        Err(DbError::Sqlite(rusqlite::Error::SqliteFailure(error, _))) => {
            assert_eq!(error.code, rusqlite::ErrorCode::ConstraintViolation);
        }
        other => panic!("expected a foreign key violation, got {other:?}"),
    }
}

#[tokio::test]
async fn journal_mode_is_wal() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("vocal.db")).unwrap();
    let mode = db
        .call(|conn| {
            Ok(conn.pragma_query_value(None, "journal_mode", |row| row.get::<_, String>(0))?)
        })
        .await
        .unwrap();
    assert_eq!(mode, "wal");
}

#[tokio::test]
async fn ping_answers_while_the_thread_runs() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("vocal.db")).unwrap();
    db.ping().await.unwrap();
    let clone = db.clone();
    clone.ping().await.unwrap();
}

#[tokio::test]
async fn database_lives_in_data_dir() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    std::fs::create_dir(&data_dir).unwrap();
    assert_eq!(db::path_in(&data_dir), data_dir.join("vocal.db"));

    let db = Db::open(&db::path_in(&data_dir)).unwrap();
    db.ping().await.unwrap();

    let top: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(top, ["data"]);
    for entry in std::fs::read_dir(&data_dir).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        assert!(
            ["vocal.db", "vocal.db-wal", "vocal.db-shm"].contains(&name.as_str()),
            "unexpected file {name}"
        );
    }
}

mod common;

#[tokio::test]
async fn server_start_opens_the_database_in_data_dir() {
    let (dir, server) = common::start_server().await;
    assert!(dir.path().join("data").join("vocal.db").is_file());
    server.db().ping().await.unwrap();
    server.shutdown().await;
}
