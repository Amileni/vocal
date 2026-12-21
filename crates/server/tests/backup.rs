//! `vocal-server backup` and `restore` (T3.11, decision D12): what a backup holds, what a
//! restore refuses, and the state it leaves for clients. The round trip with real clients is in
//! `crates/client-core/tests/restore.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use common::e2e::E2e;
use common::*;
use vocal_protocol::pb::server_message::Body as S;
use vocal_server::backup::{self, BackupError, MANIFEST};
use vocal_server::channels::LockError;

const LOBBY: u64 = 1;

fn data(dir: &Path) -> PathBuf {
    dir.join("data")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Every file under `dir`, relative paths.
fn tree(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_owned()];
    while let Some(next) = stack.pop() {
        for entry in std::fs::read_dir(&next).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                stack.push(entry.path());
            } else {
                let path = entry.path();
                out.push(
                    path.strip_prefix(dir)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/"),
                );
            }
        }
    }
    out.sort();
    out
}

fn query_i64(db: &Path, sql: &str) -> i64 {
    rusqlite::Connection::open(db)
        .unwrap()
        .query_row(sql, [], |r| r.get(0))
        .unwrap()
}

fn history_id(db: &Path) -> Vec<u8> {
    rusqlite::Connection::open(db)
        .unwrap()
        .query_row(
            "SELECT value FROM server_meta WHERE key = 'history_id'",
            [],
            |r| r.get(0),
        )
        .unwrap()
}

/// A running server with a group in the lobby, two messages and one stored file.
async fn busy_server() -> (tempfile::TempDir, vocal_server::ServerHandle, Vec<u8>) {
    let (dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut alice = E2e::login(&endpoint, &server, "alice").await;
    assert!(matches!(alice.create_group(LOBBY).await, S::Ok(_)));
    for text in [b"one".as_slice(), b"two"] {
        let reply = alice.send_text(LOBBY, text).await;
        assert!(matches!(reply, S::MessageEvent(_)), "{reply:?}");
    }
    // A stored (encrypted) file: its bytes and its row.
    let content = b"ciphertext of a file".to_vec();
    let blake3 = blake3::hash(&content).as_bytes().to_vec();
    std::fs::write(data(dir.path()).join("files").join(hex(&blake3)), &content).unwrap();
    let row = blake3.clone();
    server
        .db()
        .call(move |conn| {
            conn.execute(
                "INSERT INTO files (blake3, size, channel_id, uploader_id, created_at)
                 VALUES (?1, 20, 1, 1, 0)",
                [row],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    (dir, server, blake3)
}

#[tokio::test]
async fn backup_while_running_holds_database_files_and_sender_key_only() {
    let (dir, server, blake3) = busy_server().await;
    let target = tempfile::tempdir().unwrap();
    let out = target.path().join("backup");

    let manifest = backup::backup(&data(dir.path()), &out).unwrap();

    assert_eq!(manifest.schema_version, vocal_server::db::SCHEMA_VERSION);
    assert_eq!(manifest.files, 1);
    assert_eq!(
        tree(&out),
        [
            format!("files/{}", hex(&blake3)),
            MANIFEST.to_owned(),
            "mls-external-sender.key".to_owned(),
            "vocal.db".to_owned(),
        ]
    );
    let db = out.join("vocal.db");
    assert_eq!(query_i64(&db, "SELECT COUNT(*) FROM messages"), 2);
    assert_eq!(query_i64(&db, "SELECT COUNT(*) FROM mls_groups"), 1);
    assert_eq!(
        history_id(&db),
        history_id(&data(dir.path()).join("vocal.db"))
    );
    // Never the TLS key.
    let tls_key = tree(&data(dir.path()))
        .into_iter()
        .find(|name| name.ends_with("self-signed.key"))
        .unwrap();
    let tls_key = std::fs::read(data(dir.path()).join(tls_key)).unwrap();
    for name in tree(&out) {
        let bytes = std::fs::read(out.join(&name)).unwrap();
        assert!(
            !bytes.windows(tls_key.len()).any(|w| w == tls_key),
            "{name}"
        );
    }
    // Password hashes and the sender key are in it: private to the server's account.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&out), 0o700);
        assert_eq!(mode(&out.join("files")), 0o700);
        assert_eq!(mode(&out.join("vocal.db")), 0o600);
        assert_eq!(mode(&out.join("mls-external-sender.key")), 0o600);
    }
    // The server went on running.
    let endpoint = client_endpoint(&server);
    let mut bob = E2e::login(&endpoint, &server, "bob").await;
    bob.catch_up().await;

    // A directory that is not empty is refused.
    assert!(matches!(
        backup::backup(&data(dir.path()), &out),
        Err(BackupError::NotEmpty(_))
    ));
}

#[tokio::test]
async fn restore_needs_the_server_stopped_and_resets_groups() {
    let (dir, server, blake3) = busy_server().await;
    let target = tempfile::tempdir().unwrap();
    let out = target.path().join("backup");
    backup::backup(&data(dir.path()), &out).unwrap();
    let before = history_id(&data(dir.path()).join("vocal.db"));

    // While the server runs: refused, nothing changed.
    assert!(matches!(
        backup::restore(&data(dir.path()), &out),
        Err(BackupError::Lock(LockError::InUse(_)))
    ));
    server.shutdown().await;

    // Changes after the backup are undone by the restore.
    std::fs::remove_dir_all(data(dir.path()).join("files")).unwrap();
    let manifest = backup::restore(&data(dir.path()), &out).unwrap();
    assert_eq!(manifest.files, 1);

    let db = data(dir.path()).join("vocal.db");
    assert_ne!(history_id(&db), before);
    assert_eq!(query_i64(&db, "SELECT COUNT(*) FROM messages"), 2);
    for table in ["mls_groups", "mls_handshakes", "mls_public_state"] {
        assert_eq!(
            query_i64(&db, &format!("SELECT COUNT(*) FROM {table}")),
            0,
            "{table}"
        );
    }
    assert_eq!(
        query_i64(&db, "SELECT COUNT(*) FROM events WHERE kind = 'handshake'"),
        0
    );
    assert!(data(dir.path()).join("files").join(hex(&blake3)).is_file());
    assert!(!data(dir.path()).join("restore.tmp").exists());

    // The server starts on the restored data, with the same certificate, and a client sees
    // the new history id and no group.
    let server = start_in(dir.path(), Duration::from_secs(10)).await;
    let endpoint = client_endpoint(&server);
    let conn = connect(&endpoint, &server).await.unwrap();
    let mut control = Control::open(&conn).await;
    assert_eq!(control.hello_ok().await.history_id, history_id(&db));
    let mut alice = E2e::login(&endpoint, &server, "carol").await;
    assert!(alice.group_info(LOBBY).await.is_none());
    alice.catch_up().await;
    server.shutdown().await;
}

#[tokio::test]
async fn restore_refuses_newer_schema_and_missing_files() {
    let (dir, server, blake3) = busy_server().await;
    let target = tempfile::tempdir().unwrap();
    let out = target.path().join("backup");
    backup::backup(&data(dir.path()), &out).unwrap();
    server.shutdown().await;
    let untouched = history_id(&data(dir.path()).join("vocal.db"));

    // A file missing from the backup.
    let file = out.join("files").join(hex(&blake3));
    let content = std::fs::read(&file).unwrap();
    std::fs::remove_file(&file).unwrap();
    assert!(matches!(
        backup::restore(&data(dir.path()), &out),
        Err(BackupError::MissingFiles(1))
    ));
    std::fs::write(&file, content).unwrap();

    // A backup made by a newer server.
    let manifest_path = out.join(MANIFEST);
    let text = std::fs::read_to_string(&manifest_path).unwrap();
    let mut manifest: backup::Manifest = serde_json::from_str(&text).unwrap();
    manifest.schema_version = 99;
    std::fs::write(&manifest_path, serde_json::to_string(&manifest).unwrap()).unwrap();
    assert!(matches!(
        backup::restore(&data(dir.path()), &out),
        Err(BackupError::NewerSchema { found: 99, .. })
    ));

    // Not a backup at all.
    std::fs::remove_file(&manifest_path).unwrap();
    assert!(matches!(
        backup::restore(&data(dir.path()), &out),
        Err(BackupError::NoManifest(_))
    ));

    // Every refusal left the data as it was.
    assert_eq!(history_id(&data(dir.path()).join("vocal.db")), untouched);
    assert!(data(dir.path()).join("files").join(hex(&blake3)).is_file());
}
