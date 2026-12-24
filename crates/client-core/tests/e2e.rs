//! Identities and encryption between real clients and a real server: new devices with
//! the chat password or a recovery phrase, what the server keeps, removal, identity changes.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::Path;
use std::time::Duration;

use common::*;
use vocal_client_core::{
    ChatBody, ClientError, ClientEvent, Credentials, IdentityStatus, PasswordStatus, RecoveryPhrase,
};

#[tokio::test]
async fn new_device_reads_history_with_chat_password() {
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
    assert_eq!(
        phone.client.chat_password().await.unwrap(),
        PasswordStatus::Set
    );
    assert!(matches!(
        phone
            .client
            .unlock_identity("marmotte 48 sous la neige")
            .await,
        Err(ClientError::WrongChatPassword)
    ));
    let wrong = RecoveryPhrase::generate().unwrap();
    assert!(matches!(
        phone.client.recover_identity(&wrong, None).await,
        Err(ClientError::WrongPhrase)
    ));
    phone.client.unlock_identity(CHAT_PASSWORD).await.unwrap();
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

const NEW_PASSWORD: &str = "sept renards bleus au quai";

/// Connects `name` with a new store and waits until the chat asks for its identity.
async fn new_device(server: &TestServer, name: &str, store: &Path) -> Chatter {
    let mut device = Chatter::connect(server.chat_options(name, store).await).await;
    wait_event(&mut device.events, |e| {
        matches!(e, ClientEvent::IdentityNeeded(_))
    })
    .await;
    device
}

#[tokio::test]
async fn chat_password_changes_without_losing_anything() {
    let server = TestServer::start().await;
    let stores = tempfile::tempdir().unwrap();
    let alice = Chatter::join(&server, "alice", stores.path()).await;
    let id = alice.say("before the change").await;
    let code = alice.client.safety_code(alice.user_id).await.unwrap();
    // Forgotten on a device that still works: no need for the old one.
    assert!(alice.client.keeps_account_secret().await.unwrap());
    alice
        .client
        .change_chat_password(None, NEW_PASSWORD)
        .await
        .unwrap();
    assert_eq!(alice.client.identity_status(), IdentityStatus::Ready);

    let second = tempfile::tempdir().unwrap();
    let phone = new_device(&server, "alice", second.path()).await;
    assert!(matches!(
        phone.client.unlock_identity(CHAT_PASSWORD).await,
        Err(ClientError::WrongChatPassword)
    ));
    phone.client.unlock_identity(NEW_PASSWORD).await.unwrap();
    let lobby = phone.lobby().await;
    assert_eq!(
        lobby.last().map(|i| (i.id, body_text(i))),
        Some((id, Some("before the change")))
    );
    // Same identity: nobody has anything to accept.
    assert_eq!(phone.client.safety_code(alice.user_id).await.unwrap(), code);
}

#[tokio::test]
async fn weak_and_account_passwords_are_refused() {
    let server = TestServer::start().await;
    let store = tempfile::tempdir().unwrap();
    let mut options = server.chat_options("zorblaxquux", store.path()).await;
    // Good enough for the chat, but the server receives it at each sign-in.
    let Credentials::Password { password, .. } = &mut options.credentials else {
        panic!("tests sign in with a password");
    };
    let account_password = password.clone();
    let mut alice = Chatter::connect(options).await;
    wait_event(&mut alice.events, |e| {
        matches!(e, ClientEvent::IdentityNeeded(IdentityStatus::NeedsSetup))
    })
    .await;
    assert!(matches!(
        alice.client.create_identity(&account_password).await,
        Err(ClientError::SamePassword)
    ));
    for weak in ["1234", "1234567890", "Zorblaxquux-41"] {
        assert!(matches!(
            alice.client.create_identity(weak).await,
            Err(ClientError::E2e(_))
        ));
    }
    assert_eq!(alice.client.identity_status(), IdentityStatus::NeedsSetup);
    alice.client.create_identity(CHAT_PASSWORD).await.unwrap();
}

/// An account as 0.3.0-rc.1 made it: an identity key, no sealed secret.
async fn phrase_account(server: &TestServer, user_id: u64) -> RecoveryPhrase {
    let phrase = RecoveryPhrase::generate().unwrap();
    let key = phrase.secret().derive().unwrap().identity.public_key();
    server
        .handle()
        .db()
        .call(move |conn| {
            conn.execute(
                "INSERT INTO identity_keys (user_id, public_key, changed_at) VALUES (?1, ?2, 0)",
                (i64::try_from(user_id).unwrap(), key.as_slice()),
            )?;
            Ok(())
        })
        .await
        .unwrap();
    phrase
}

#[tokio::test]
async fn phrase_accounts_move_to_a_chat_password() {
    let server = TestServer::start().await;
    let stores = tempfile::tempdir().unwrap();
    // The account exists once it has signed in; its identity is then written as rc.1 did.
    let alice = new_device(&server, "alice", stores.path()).await;
    let phrase = phrase_account(&server, alice.user_id).await;
    alice.close().await;

    let first = new_device(&server, "alice", stores.path()).await;
    assert_eq!(
        first.client.identity_status(),
        IdentityStatus::NeedsRecovery
    );
    assert_eq!(
        first.client.chat_password().await.unwrap(),
        PasswordStatus::PhraseOnly
    );
    assert!(matches!(
        first.client.unlock_identity(CHAT_PASSWORD).await,
        Err(ClientError::NoChatPassword)
    ));
    // The phrase still works alone, as in rc.1; then, on the unlocked device, it sets the
    // password.
    first.client.recover_identity(&phrase, None).await.unwrap();
    let id = first.say("from the phrase account").await;
    assert_eq!(
        first.client.chat_password().await.unwrap(),
        PasswordStatus::PhraseOnly
    );
    first
        .client
        .recover_identity(&phrase, Some(CHAT_PASSWORD))
        .await
        .unwrap();

    let second_store = tempfile::tempdir().unwrap();
    let second = new_device(&server, "alice", second_store.path()).await;
    second.client.unlock_identity(CHAT_PASSWORD).await.unwrap();
    assert_eq!(second.lobby().await.last().map(|i| i.id), Some(id));

    // Password forgotten, phrase kept: a new device unlocks and gets a new password.
    let third_store = tempfile::tempdir().unwrap();
    let third = new_device(&server, "alice", third_store.path()).await;
    third
        .client
        .recover_identity(&phrase, Some(NEW_PASSWORD))
        .await
        .unwrap();
    assert_eq!(
        body_text(third.lobby().await.last().unwrap()),
        Some("from the phrase account")
    );
    second
        .client
        .change_chat_password(None, CHAT_PASSWORD)
        .await
        .unwrap();
}

/// Replaces the sealed secret the server keeps for `user_id`.
async fn serve_sealed(server: &TestServer, user_id: u64, sealed: Vec<u8>) {
    server
        .handle()
        .db()
        .call(move |conn| {
            conn.execute(
                "UPDATE identity_keys SET sealed_secret = ?2 WHERE user_id = ?1",
                (i64::try_from(user_id).unwrap(), sealed),
            )?;
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_secret_of_another_identity_is_not_a_wrong_password() {
    let server = TestServer::start().await;
    let stores = tempfile::tempdir().unwrap();
    let alice = Chatter::join(&server, "alice", stores.path()).await;
    let other = vocal_e2e::AccountSecret::generate()
        .unwrap()
        .seal(
            &vocal_e2e::ChatPassword::typed(CHAT_PASSWORD),
            alice.user_id,
        )
        .unwrap();
    serve_sealed(&server, alice.user_id, other).await;
    let store = tempfile::tempdir().unwrap();
    let phone = new_device(&server, "alice", store.path()).await;
    assert!(matches!(
        phone.client.unlock_identity(CHAT_PASSWORD).await,
        Err(ClientError::WrongSealedSecret)
    ));
    assert_eq!(
        phone.client.identity_status(),
        IdentityStatus::NeedsRecovery
    );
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
        CHAT_PASSWORD,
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

    // Bob forgot his chat password: a reset revokes his other devices and warns everyone.
    bob.client.reset_identity(NEW_PASSWORD).await.unwrap();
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
