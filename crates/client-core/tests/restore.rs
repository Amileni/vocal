//! A server restored from a backup while its clients are ahead of it (T3.11, decision D12):
//! clients drop their sync position, start new groups, read the old messages through their
//! key backups and chat on.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::*;
use vocal_client_core::ClientEvent;

fn texts(items: &[vocal_client_core::ChatItem]) -> Vec<String> {
    items
        .iter()
        .filter_map(|item| body_text(item).map(str::to_owned))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restore_round_trip() {
    let mut server = TestServer::start().await;
    let stores = tempfile::tempdir().unwrap();
    let mut alice = Chatter::join(&server, "alice", stores.path()).await;
    let mut bob = Chatter::join(&server, "bob", stores.path()).await;
    let one = alice.say("before one").await;
    bob.hears(one, "before one").await;
    let two = bob.say("before two").await;
    alice.hears(two, "before two").await;

    // Each reader uploads its key backups in the background: wait for all four, since a
    // message whose key backup is not in the server's backup cannot be read after a restore.
    let deadline = std::time::Instant::now() + STEP;
    loop {
        let count: i64 = server
            .handle()
            .db()
            .call(|conn| Ok(conn.query_row("SELECT COUNT(*) FROM key_backups", [], |r| r.get(0))?))
            .await
            .unwrap();
        if count == 4 {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{count} key backups");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    // Backed up while running; then a message the backup does not hold.
    let data = server.dir.path().join("data");
    let backups = tempfile::tempdir().unwrap();
    let backup = backups.path().join("backup");
    vocal_server::backup::backup(&data, &backup).unwrap();
    let lost = alice.say("after the backup").await;
    bob.hears(lost, "after the backup").await;

    server.stop().await;
    vocal_server::backup::restore(&data, &backup).unwrap();
    server.restart().await;

    // Both reconnect on their own, see the new history and get ready again.
    for chatter in [&mut alice, &mut bob] {
        wait_event(&mut chatter.events, |e| matches!(e, ClientEvent::ChatReady)).await;
    }
    // The old messages are readable from the key backups; the lost one is not in this history
    // (it stays in the old cache, kept apart).
    for chatter in [&alice, &bob] {
        assert_eq!(texts(&chatter.lobby().await), ["before one", "before two"]);
    }

    // Chatting goes on, in new groups: the first sender creates one, the other joins it.
    let three = bob.say("after the restore").await;
    alice.hears(three, "after the restore").await;
    let four = alice.say("still here").await;
    bob.hears(four, "still here").await;
    assert_eq!(
        texts(&bob.lobby().await),
        [
            "before one",
            "before two",
            "after the restore",
            "still here"
        ]
    );
}
