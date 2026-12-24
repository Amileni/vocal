//! Identities and encryption between real clients and a real server: recovery with the
//! phrase, what the server keeps, removal, identity changes.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::Path;
use std::time::Duration;

use common::*;
use vocal_client_core::{ChatBody, ClientError, ClientEvent, IdentityStatus, RecoveryPhrase};

#[tokio::test]
async fn new_device_recovers_history_with_phrase() {
    let server = TestServer::start().await;
    let stores = tempfile::tempdir().unwrap();
    let mut alice = Chatter::join(&server, "alice", stores.path()).await;
    let bob = Chatter::join(&server, "bob", stores.path()).await;
    let mut ids = vec![alice.say("from alice's first device").await];
    let from_bob = bob.say("from bob").await;
    alice.hears(from_bob, "from bob").await;
    ids.push(from_bob);
    let edited = alice.say("typo").await;
    alice
        .client
        .edit_message(edited, "fixed".to_owned())
        .await
        .unwrap();
    ids.push(edited);

    let second = tempfile::tempdir().unwrap();
    let mut phone = Chatter::connect(server.chat_options("alice", second.path()).await).await;
    let status = wait_event(&mut phone.events, |e| {
        matches!(e, ClientEvent::IdentityNeeded(_))
    })
    .await;
    assert!(matches!(
        status,
        ClientEvent::IdentityNeeded(IdentityStatus::NeedsRecovery)
    ));
    assert_eq!(
        phone.client.identity_status(),
        IdentityStatus::NeedsRecovery
    );
    let wrong = RecoveryPhrase::generate().unwrap();
    assert!(matches!(
        phone.client.recover_identity(&wrong).await,
        Err(ClientError::WrongPhrase)
    ));
    let phrase = alice.phrase.take().unwrap();
    phone.client.recover_identity(&phrase).await.unwrap();
    assert_eq!(phone.client.identity_status(), IdentityStatus::Ready);

    let lobby = phone.lobby().await;
    let texts: Vec<_> = lobby.iter().map(|i| (i.id, body_text(i))).collect();
    assert_eq!(
        texts,
        vec![
            (ids[0], Some("from alice's first device")),
            (ids[1], Some("from bob")),
            (ids[2], Some("fixed")),
        ]
    );
    // The new device is in the group too.
    let after = bob.say("for both devices").await;
    phone.hears(after, "for both devices").await;
}

/// Every file under `dir`, read whole; a file removed meanwhile is skipped.
fn files(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            match std::fs::read(&path) {
                Ok(bytes) => found.push((path.display().to_string(), bytes)),
                // SQLite removes its `-wal` and `-shm` files when the database thread closes,
                // which may still be happening after the server has stopped: what they held is
                // in the database file by then.
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => panic!("cannot read {}: {error}", path.display()),
            }
        }
    }
    found
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

#[tokio::test]
async fn database_alone_reveals_no_message() {
    let mut server = TestServer::start().await;
    let stores = tempfile::tempdir().unwrap();
    let alice = Chatter::join(&server, "alice", stores.path()).await;
    let mut bob = Chatter::join(&server, "bob", stores.path()).await;
    let secrets = [
        "the eagle lands at midnight",
        "Zanzibar-7731 is the code",
        "an edited secret: periwinkle",
    ];
    let first = alice.say(secrets[0]).await;
    let second = alice.say(secrets[1]).await;
    alice
        .client
        .edit_message(first, secrets[2].to_owned())
        .await
        .unwrap();
    bob.hears(second, secrets[1]).await;
    bob.hears(first, secrets[2]).await;
    alice.close().await;
    bob.close().await;
    server.stop().await;

    let all = files(&server.dir.path().join("data"));
    assert!(all.iter().any(|(name, _)| name.ends_with("vocal.db")));
    for (name, bytes) in &all {
        for secret in secrets {
            assert!(
                !contains(bytes, secret.as_bytes()),
                "{secret:?} found in {name}"
            );
        }
    }
    // The clients' own stores are encrypted too.
    for (name, bytes) in files(stores.path()) {
        for secret in secrets {
            assert!(
                !contains(&bytes, secret.as_bytes()),
                "{secret:?} found in {name}"
            );
        }
    }
}

#[tokio::test]
async fn removed_member_reads_nothing_new() {
    let server = TestServer::start().await;
    let stores = tempfile::tempdir().unwrap();
    let alice = Chatter::join(&server, "alice", stores.path()).await;
    let mut bob = Chatter::join(&server, "bob", stores.path()).await;
    let before = alice.say("before").await;
    bob.hears(before, "before").await;

    server.hide_lobby(bob.user_id).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let after = alice.say("after").await;
    let got = tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if let Some(ClientEvent::Chat(item)) = bob.events.recv().await
                && item.id == after
            {
                return item;
            }
        }
    })
    .await;
    assert!(got.is_err(), "Bob got a message sent after his removal");
    assert!(
        matches!(
            bob.client.load_history(LOBBY, 0).await,
            Err(ClientError::Server { .. })
        ) || bob
            .client
            .load_history(LOBBY, 0)
            .await
            .unwrap()
            .items
            .is_empty()
    );
    // Alice's message was encrypted for the group without Bob: she committed his removal.
    let lobby = alice.lobby().await;
    assert!(matches!(lobby.last().unwrap().body, ChatBody::Content(_)));
}

#[tokio::test]
async fn identity_change_is_shown_and_must_be_accepted() {
    let server = TestServer::start().await;
    let stores = tempfile::tempdir().unwrap();
    let mut alice = Chatter::join(&server, "alice", stores.path()).await;
    let mut bob = Chatter::join(&server, "bob", stores.path()).await;
    let hello = bob.say("hello").await;
    alice.hears(hello, "hello").await;
    let bob_id = bob.user_id;
    // Both see the same safety code for Bob, and Alice has nothing to accept.
    let code = bob.client.safety_code(bob_id).await.unwrap().unwrap();
    assert_eq!(code.split(' ').count(), 12);
    assert_eq!(
        alice.client.safety_code(bob_id).await.unwrap(),
        Some(code.clone())
    );
    assert_eq!(alice.client.safety_code(999).await.unwrap(), None);
    assert!(
        alice
            .client
            .pending_identity_changes()
            .await
            .unwrap()
            .is_empty()
    );

    // Bob lost his phrase: a reset revokes his other devices and warns everyone.
    bob.phrase = Some(bob.client.reset_identity().await.unwrap());
    wait_event(
        &mut alice.events,
        |e| matches!(e, ClientEvent::IdentityChanged { user_id } if *user_id == bob_id),
    )
    .await;
    let refused = alice
        .client
        .send_message(
            LOBBY,
            vocal_client_core::Draft {
                text: "still there?".to_owned(),
                ..Default::default()
            },
        )
        .await;
    assert!(
        matches!(
            refused,
            Err(ClientError::E2e(vocal_e2e::E2eError::IdentityChangePending))
        ),
        "{refused:?}"
    );
    // The new code is shown to compare before accepting.
    assert_eq!(
        alice.client.pending_identity_changes().await.unwrap(),
        [bob_id]
    );
    let new_code = alice.client.safety_code(bob_id).await.unwrap().unwrap();
    assert_ne!(new_code, code);
    assert_eq!(
        bob.client.safety_code(bob_id).await.unwrap(),
        Some(new_code)
    );
    alice.client.accept_identity_change(bob_id).await.unwrap();
    assert!(
        alice
            .client
            .pending_identity_changes()
            .await
            .unwrap()
            .is_empty()
    );
    let again = alice.say("still there?").await;
    bob.hears(again, "still there?").await;
    let back = bob.say("yes, new identity").await;
    alice.hears(back, "yes, new identity").await;
}

#[test]
fn chat_types_never_print_text_or_keys() {
    let options = vocal_client_core::ChatOptions {
        store_path: "store.db".into(),
        store_key: zeroize::Zeroizing::new([0xAB; 32]),
        device_name: "desk".to_owned(),
        upload_pacer: std::sync::Arc::new(vocal_client_core::Pacer::mib_per_second(1)),
    };
    let body = ChatBody::Content(vocal_protocol::pb::MessageContent {
        text: "a private text".to_owned(),
        attachments: Vec::new(),
    });
    let printed = format!("{options:?} {body:?}");
    assert!(!printed.contains("private"), "{printed}");
    assert!(!printed.contains("171"), "{printed}");
}
