//! The encrypted chat between real clients and a real server: catch-up, races, unread counts,
//! access changes, and voice during a long catch-up.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::time::{Duration, Instant};

use common::*;
use vocal_client_core::{ChatBody, ClientEvent, Draft, MembershipChange};
use vocal_protocol::VoiceHeader;
use vocal_server::chat::{ChatStore, NewMessage};

/// The lobby as each reader sees it: ids, authors, replies, mentions and texts.
fn view(items: &[vocal_client_core::ChatItem]) -> Vec<(u64, u64, u64, Vec<u64>, ChatBody)> {
    items
        .iter()
        .map(|i| {
            (
                i.id,
                i.author_id,
                i.reply_to,
                i.mentions.clone(),
                i.body.clone(),
            )
        })
        .collect()
}

#[tokio::test]
async fn absent_member_gets_everything_back() {
    let server = TestServer::start().await;
    let stores = tempfile::tempdir().unwrap();
    let alice = Chatter::join(&server, "alice", stores.path()).await;
    let bob = Chatter::join(&server, "bob", stores.path()).await;
    let bob_id = bob.user_id;
    let options = bob.options.clone();
    bob.close().await;

    let first = alice.say("first").await;
    let second = alice
        .client
        .send_message(
            LOBBY,
            Draft {
                text: "@bob look at this".to_owned(),
                reply_to: first,
                mentions: vec![bob_id],
                ..Draft::default()
            },
        )
        .await
        .unwrap();
    let third = alice.say("to be deleted").await;
    alice
        .client
        .edit_message(first, "first, edited".to_owned())
        .await
        .unwrap();
    alice.client.delete_message(third).await.unwrap();

    let mut bob = Chatter::connect(options).await;
    let mut seen_deleted = false;
    let mut texts = Vec::new();
    loop {
        match next_event(&mut bob.events).await {
            ClientEvent::ChatReady => break,
            ClientEvent::Chat(item) => texts.push((item.id, body_text(&item).map(str::to_owned))),
            ClientEvent::ChatDeleted { message_id, .. } => seen_deleted |= message_id == third,
            ClientEvent::IdentityNeeded(status) => panic!("identity needed: {status:?}"),
            _ => {}
        }
    }
    assert!(seen_deleted, "the deletion reaches Bob");
    assert!(
        texts.contains(&(first, Some("first, edited".to_owned()))),
        "{texts:?}"
    );
    assert!(texts.contains(&(second, Some("@bob look at this".to_owned()))));

    let (alice_view, bob_view) = (alice.lobby().await, bob.lobby().await);
    assert_eq!(view(&bob_view), view(&alice_view));
    assert_eq!(bob_view.len(), 3);
    assert_eq!(bob_view[1].reply_to, first);
    assert_eq!(bob_view[1].mentions, vec![bob_id]);
    assert_eq!(bob_view[2].body, ChatBody::Deleted);
    assert!(bob_view[0].edited_at_ms > 0);
}

#[tokio::test]
async fn commit_race_between_two_clients() {
    let server = TestServer::start().await;
    let stores = tempfile::tempdir().unwrap();
    let mut alice = Chatter::join(&server, "alice", stores.path()).await;
    let mut bob = Chatter::join(&server, "bob", stores.path()).await;
    let carol = Chatter::join(&server, "carol", stores.path()).await;
    let carol_id = carol.user_id;

    // Carol loses the lobby: the server proposes her removal, and both senders must commit it
    // before sending. One commit wins, the other client applies it and sends again.
    server.hide_lobby(carol_id).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (from_alice, from_bob) = tokio::join!(
        alice.client.send_message(LOBBY, text("from alice")),
        bob.client.send_message(LOBBY, text("from bob")),
    );
    let (from_alice, from_bob) = (from_alice.unwrap(), from_bob.unwrap());
    // Whoever won the race committed Carol's removal: both report it, along with the message.
    for chatter in [&mut alice, &mut bob] {
        let (mut removed, mut heard) = (false, false);
        let other = if chatter.user_id == 1 {
            from_bob
        } else {
            from_alice
        };
        while !(removed && heard) {
            match next_event(&mut chatter.events).await {
                ClientEvent::Membership {
                    channel_id: LOBBY,
                    change: MembershipChange::Removed(s),
                } => removed |= s.user_id == carol_id,
                ClientEvent::Chat(item) => heard |= item.id == other,
                _ => {}
            }
        }
    }
    let lobby = bob.lobby().await;
    assert_eq!(lobby.len(), 2);
    assert!(lobby.iter().all(|i| matches!(i.body, ChatBody::Content(_))));
    drop(carol);
}

fn text(text: &str) -> Draft {
    Draft {
        text: text.to_owned(),
        ..Draft::default()
    }
}

/// Waits for the lobby's unread count to become `(count, mentions)`.
async fn unread_becomes(chatter: &mut Chatter, count: u32, mentions: u32) {
    wait_event(&mut chatter.events, |e| {
        matches!(e, ClientEvent::Unread { channel_id: LOBBY, count: c, mentions: m } if (*c, *m) == (count, mentions))
    })
    .await;
}

#[tokio::test]
async fn unread_and_mentions_follow_read_state() {
    let server = TestServer::start().await;
    let stores = tempfile::tempdir().unwrap();
    let alice = Chatter::join(&server, "alice", stores.path()).await;
    let mut bob = Chatter::join(&server, "bob", stores.path()).await;
    let phrase = bob.phrase.take().unwrap();
    let laptop_dir = tempfile::tempdir().unwrap();
    let mut laptop = Chatter::connect(server.chat_options("bob", laptop_dir.path()).await).await;
    wait_event(&mut laptop.events, |e| {
        matches!(e, ClientEvent::IdentityNeeded(_))
    })
    .await;
    laptop.client.recover_identity(&phrase).await.unwrap();

    alice.say("one").await;
    alice
        .client
        .send_message(
            LOBBY,
            Draft {
                text: "two, @bob".to_owned(),
                reply_to: 0,
                mentions: vec![bob.user_id],
                ..Draft::default()
            },
        )
        .await
        .unwrap();
    let three = alice.say("three").await;
    let item = bob.hears(three, "three").await;
    unread_becomes(&mut bob, 3, 1).await;
    unread_becomes(&mut laptop, 3, 1).await;

    bob.client.mark_read(LOBBY, item.seq).await.unwrap();
    unread_becomes(&mut bob, 0, 0).await;
    unread_becomes(&mut laptop, 0, 0).await;

    // Bob's own messages never count.
    bob.say("mine").await;
    let four = alice.say("four").await;
    laptop.hears(four, "four").await;
    unread_becomes(&mut laptop, 1, 0).await;
}

#[tokio::test]
async fn granted_access_joins_and_loads_history_from_arrival() {
    let server = TestServer::start().await;
    let stores = tempfile::tempdir().unwrap();
    let mut alice = Chatter::join(&server, "alice", stores.path()).await;
    let bob_options = server.chat_options("bob", stores.path()).await;
    let mut bob = Chatter::connect(bob_options).await;
    let hidden = server.hide_lobby(bob.user_id).await;
    bob.until_ready().await;

    alice.say("before bob").await;
    server.leave_group(bob.user_id, hidden).await;
    let bob_id = bob.user_id;
    wait_event(&mut alice.events, |e| {
        matches!(e, ClientEvent::Membership { channel_id: LOBBY, change: MembershipChange::Joined(s) } if s.user_id == bob_id)
    })
    .await;
    let after = alice.say("after bob").await;
    bob.hears(after, "after bob").await;

    let lobby = bob.lobby().await;
    let texts: Vec<_> = lobby.iter().map(body_text).collect();
    assert_eq!(texts, vec![Some("after bob")]);
}

/// Client and server run apart in real life: several threads here, so one's work does not
/// hold the other's.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn voice_keeps_working_while_a_catch_up_runs() {
    let server = TestServer::start().await;
    let stores = tempfile::tempdir().unwrap();
    let alice = Chatter::join(&server, "alice", stores.path()).await;
    let bob = Chatter::join(&server, "bob", stores.path()).await;
    let mut carol = Chatter::join(&server, "carol", stores.path()).await;
    let bob_options = bob.options.clone();
    bob.close().await;

    // 5,000 events Bob has not seen (opaque payloads: the catch-up cannot decrypt them).
    let store = ChatStore::new(server.handle().db().clone());
    for i in 0..5000u32 {
        store
            .send(
                alice.user_id,
                NewMessage {
                    channel_id: LOBBY,
                    author_device_id: 0,
                    reply_to: 0,
                    mentions: Vec::new(),
                    mls_message: b"m".to_vec(),
                    ciphertext: i.to_be_bytes().to_vec(),
                    file_ids: Vec::new(),
                },
            )
            .await
            .unwrap();
    }
    alice.client.join(LOBBY).await.unwrap();
    carol.client.join(LOBBY).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;

    let base = Instant::now();
    let catch_up = tokio::spawn(async move {
        let mut bob = Chatter::connect(bob_options).await;
        let started = Instant::now();
        let mut events = 0;
        loop {
            match next_event(&mut bob.events).await {
                ClientEvent::ChatReady => break,
                ClientEvent::Chat(_) => events += 1,
                _ => {}
            }
        }
        (bob, events, started.elapsed())
    });
    let sender = tokio::spawn({
        let client = alice.client;
        async move {
            let mut ticks = tokio::time::interval(Duration::from_millis(5));
            for seq in 0..400u16 {
                ticks.tick().await;
                let sent = u64::try_from(base.elapsed().as_micros()).unwrap();
                let header = VoiceHeader {
                    flags: 0,
                    seq,
                    timestamp: u32::from(seq) * 240,
                };
                client.send_voice(header, &sent.to_be_bytes()).unwrap();
            }
            client
        }
    });
    let mut delays = Vec::new();
    while delays.len() < 400 {
        let Ok(Some(event)) =
            tokio::time::timeout(Duration::from_millis(500), carol.events.recv()).await
        else {
            break;
        };
        if let ClientEvent::Voice { payload, .. } = event {
            let received = u64::try_from(base.elapsed().as_micros()).unwrap();
            let sent = u64::from_be_bytes(payload.as_ref().try_into().unwrap());
            delays.push(received - sent);
        }
    }
    let _alice = sender.await.unwrap();
    let (_bob, events, took) = catch_up.await.unwrap();
    eprintln!("catch-up of {events} messages took {took:?}");
    assert!(events >= 5000, "only {events} messages caught up");

    assert!(delays.len() >= 390, "only {} packets arrived", delays.len());
    delays.sort_unstable();
    let p99 = delays[(delays.len() * 99).div_ceil(100) - 1];
    eprintln!("voice p99 {p99} µs during the catch-up");
    assert!(p99 < 5_000, "voice p99 {p99} µs during the catch-up");
}

#[tokio::test]
async fn local_values_are_kept_in_the_encrypted_store() {
    let server = TestServer::start().await;
    let stores = tempfile::tempdir().unwrap();
    let alice = Chatter::join(&server, "alice", stores.path()).await;
    assert_eq!(alice.client.local_value("draft/1").await.unwrap(), None);
    alice
        .client
        .set_local_value("draft/1", Some(b"hello there".to_vec()))
        .await
        .unwrap();
    let options = alice.options.clone();
    alice.close().await;

    // Kept across connections, and never in clear in the file.
    let store = std::fs::read(stores.path().join("alice.store")).unwrap();
    assert!(!store.windows(11).any(|w| w == b"hello there"));
    let mut alice = Chatter::connect(options).await;
    alice.until_ready().await;
    assert_eq!(
        alice
            .client
            .local_value("draft/1")
            .await
            .unwrap()
            .as_deref(),
        Some(&b"hello there"[..])
    );
    alice.client.set_local_value("draft/1", None).await.unwrap();
    assert_eq!(alice.client.local_value("draft/1").await.unwrap(), None);
}
