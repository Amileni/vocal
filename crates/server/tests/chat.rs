//! Chat messages, the event log and catch-up (T3.2). Senders are MLS clients (T3.5); the
//! ciphertext stays opaque to the server.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::time::Duration;

use common::e2e::E2e;
use common::*;
use vocal_protocol::pb::{self, client_message::Body as C, server_message::Body as S};
use vocal_protocol::perm::{MANAGE_MESSAGES, SEND_MESSAGES, VIEW_CHANNEL};
use vocal_server::ServerHandle;
use vocal_server::chat::{ChatStore, NewMessage};
use vocal_server::perm::MEMBER;

const LOBBY: u64 = 1;
const LOW_LATENCY: u64 = 2;
const MUSIC: u64 = 3;

async fn set_override(server: &ServerHandle, channel: u64, group: u64, allow: u32, deny: u32) {
    server
        .db()
        .call(move |conn| {
            conn.execute(
                "INSERT OR REPLACE INTO channel_overrides (channel_id, group_id, allow, deny)
                 VALUES (?1, ?2, ?3, ?4)",
                [
                    i64::try_from(channel).unwrap(),
                    i64::try_from(group).unwrap(),
                    i64::from(allow),
                    i64::from(deny),
                ],
            )?;
            Ok(())
        })
        .await
        .unwrap();
}

async fn add_group(server: &ServerHandle, user_id: u64, group: u64) {
    server
        .db()
        .call(move |conn| {
            conn.execute(
                "INSERT INTO user_groups (user_id, group_id) VALUES (?1, ?2)",
                [
                    i64::try_from(user_id).unwrap(),
                    i64::try_from(group).unwrap(),
                ],
            )?;
            Ok(())
        })
        .await
        .unwrap();
}

/// A group with no permission of its own, for per-channel overrides.
async fn create_group(server: &ServerHandle, name: &str) -> u64 {
    let name = name.to_owned();
    server
        .db()
        .call(move |conn| {
            conn.execute(
                "INSERT INTO groups (name, position, permissions) VALUES (?1, 10, 0)",
                [name],
            )?;
            Ok(u64::try_from(conn.last_insert_rowid()).unwrap())
        })
        .await
        .unwrap()
}

fn send_body(channel_id: u64, text: &[u8]) -> C {
    C::SendMessage(pb::SendMessage {
        channel_id,
        reply_to: 0,
        file_ids: Vec::new(),
        mls_message: b"mls".to_vec(),
        ciphertext: text.to_vec(),
        mentions: Vec::new(),
    })
}

fn message_of(body: S) -> (u64, pb::ChatMessage) {
    match body {
        S::MessageEvent(pb::MessageEvent {
            seq,
            event: Some(pb::message_event::Event::Message(message)),
        }) => (seq, message),
        other => panic!("expected a message event, got {other:?}"),
    }
}

fn error_code(body: &S) -> pb::ErrorCode {
    match body {
        S::Error(e) => e.code(),
        other => panic!("expected an error, got {other:?}"),
    }
}

async fn send(client: &mut E2e, channel_id: u64, text: &[u8]) -> (u64, pb::ChatMessage) {
    message_of(client.send_text(channel_id, text).await)
}

fn edit_body(client: &mut E2e, channel_id: u64, id: u64, text: &[u8], mentions: Vec<u64>) -> C {
    C::EditMessage(pb::EditMessage {
        message_id: id,
        mls_message: client.encrypt(channel_id, text),
        ciphertext: text.to_vec(),
        mentions,
    })
}

/// The next chat event, skipping voice and state events.
async fn next_chat(client: &mut Client) -> (u64, pb::ChatMessage) {
    loop {
        let msg = tokio::time::timeout(STEP, client.next_event())
            .await
            .expect("timed out waiting for a chat event");
        if let Some(S::MessageEvent(pb::MessageEvent {
            seq,
            event: Some(pb::message_event::Event::Message(message)),
        })) = msg.body
        {
            return (seq, message);
        }
    }
}

/// Fails if a chat, typing or read-state event arrives within `wait`.
async fn no_chat_event(client: &mut Client, wait: Duration) {
    let deadline = tokio::time::Instant::now() + wait;
    while let Ok(msg) = tokio::time::timeout_at(deadline, client.next_event()).await {
        assert!(
            !matches!(
                msg.body,
                Some(S::MessageEvent(_) | S::TypingEvent(_) | S::ReadState(_))
            ),
            "unexpected event {msg:?}"
        );
    }
}

async fn sync(client: &mut Client, after_seq: u64) -> pb::SyncBatch {
    match client.request(C::Sync(pb::Sync { after_seq })).await {
        S::SyncBatch(batch) => batch,
        other => panic!("expected SyncBatch, got {other:?}"),
    }
}

fn texts(batch: &pb::SyncBatch) -> Vec<Vec<u8>> {
    batch
        .events
        .iter()
        .filter_map(|e| match &e.event {
            Some(pb::message_event::Event::Message(m)) => Some(m.ciphertext.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn send_requires_send_messages() {
    let (_dir, server) = start_server().await;
    set_override(&server, MUSIC, MEMBER, 0, SEND_MESSAGES).await;
    set_override(&server, LOW_LATENCY, MEMBER, 0, VIEW_CHANNEL).await;
    let endpoint = client_endpoint(&server);
    let mut alice = E2e::login(&endpoint, &server, "alice").await;

    let (_, message) = send(&mut alice, LOBBY, b"hello").await;
    assert_eq!(message.author_device_id, alice.device_id);
    assert_eq!(message.channel_id, LOBBY);
    assert_eq!(message.author_id, alice.user_id);
    assert_eq!(message.ciphertext, b"hello");
    assert!(message.created_at_ms > 0);

    let refused = alice.request(send_body(MUSIC, b"x")).await;
    assert_eq!(error_code(&refused), pb::ErrorCode::Forbidden);
    let hidden = alice.request(send_body(LOW_LATENCY, b"x")).await;
    assert_eq!(error_code(&hidden), pb::ErrorCode::NotFound);
    let unknown = alice.request(send_body(99, b"x")).await;
    assert_eq!(error_code(&unknown), pb::ErrorCode::NotFound);
    let large = alice
        .request(send_body(LOBBY, &vec![0; 16 * 1024 + 1]))
        .await;
    assert_eq!(error_code(&large), pb::ErrorCode::TooLarge);
    let empty = alice.request(send_body(LOBBY, b"")).await;
    assert_eq!(error_code(&empty), pb::ErrorCode::BadRequest);
    let at_limit = alice.send_text(LOBBY, &vec![0; 16 * 1024]).await;
    assert!(matches!(at_limit, S::MessageEvent(_)));
    // Without a registered device, nothing is sent.
    let mut nobody = Client::login(&endpoint, &server, "nobody").await;
    let refused = nobody.request(send_body(LOBBY, b"x")).await;
    assert_eq!(error_code(&refused), pb::ErrorCode::Forbidden);
}

#[tokio::test]
async fn edit_only_by_author_and_delete_by_author_or_manage_messages() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut alice = E2e::login(&endpoint, &server, "alice").await;
    let mut bob = E2e::login(&endpoint, &server, "bob").await;
    let (_, first) = send(&mut alice, LOBBY, b"first").await;
    let (_, second) = send(&mut alice, LOBBY, b"second").await;

    let refused = bob
        .request(edit_body(&mut alice, LOBBY, first.id, b"bob", vec![7]))
        .await;
    assert_eq!(error_code(&refused), pb::ErrorCode::Forbidden);
    let body = edit_body(&mut alice, LOBBY, first.id, b"first, edited", vec![7]);
    let C::EditMessage(sent) = &body else {
        unreachable!()
    };
    let sent_mls = sent.mls_message.clone();
    let (_, edited) = message_of(alice.request(body).await);
    assert_eq!(edited.ciphertext, b"first, edited");
    assert_eq!(edited.mls_message, sent_mls);
    assert_eq!(edited.mentions, vec![7]);
    assert!(edited.edited_at_ms >= edited.created_at_ms);

    let delete = |id: u64| C::DeleteMessage(pb::DeleteMessage { message_id: id });
    let refused = bob.request(delete(first.id)).await;
    assert_eq!(error_code(&refused), pb::ErrorCode::Forbidden);
    let (_, deleted) = message_of(alice.request(delete(first.id)).await);
    assert_eq!(deleted.id, first.id);
    assert!(deleted.deleted);
    assert!(deleted.ciphertext.is_empty() && deleted.mls_message.is_empty());
    let body = edit_body(&mut alice, LOBBY, first.id, b"back", vec![]);
    let again = alice.request(body).await;
    assert_eq!(error_code(&again), pb::ErrorCode::NotFound);

    // A moderator group with MANAGE_MESSAGES in the Lobby deletes other people's messages.
    let moderators = create_group(&server, "Moderators").await;
    set_override(&server, LOBBY, moderators, MANAGE_MESSAGES, 0).await;
    add_group(&server, bob.user_id, moderators).await;
    server.reload_permissions().await.unwrap();
    let (_, removed) = message_of(bob.request(delete(second.id)).await);
    assert!(removed.deleted);

    // The deleted rows keep their ids, without payloads, in the history.
    let S::History(history) = alice
        .request(C::GetHistory(pb::GetHistory {
            channel_id: LOBBY,
            before_message_id: 0,
            limit: 10,
        }))
        .await
    else {
        panic!("expected History");
    };
    let ids: Vec<u64> = history.messages.iter().map(|m| m.id).collect();
    assert_eq!(ids, vec![first.id, second.id]);
    assert!(
        history
            .messages
            .iter()
            .all(|m| m.deleted && m.ciphertext.is_empty())
    );
}

#[tokio::test]
async fn seq_is_global_and_increasing() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut alice = E2e::login(&endpoint, &server, "alice").await;
    let (s1, m1) = send(&mut alice, LOBBY, b"a").await;
    let (s2, _) = send(&mut alice, MUSIC, b"b").await;
    let body = edit_body(&mut alice, LOBBY, m1.id, b"a2", Vec::new());
    let (s3, _) = message_of(alice.request(body).await);
    let (s4, _) = message_of(
        alice
            .request(C::DeleteMessage(pb::DeleteMessage { message_id: m1.id }))
            .await,
    );
    let (s5, _) = send(&mut alice, LOBBY, b"c").await;
    assert!(
        s1 < s2 && s2 < s3 && s3 < s4 && s4 < s5,
        "{s1} {s2} {s3} {s4} {s5}"
    );
}

#[tokio::test]
async fn sync_returns_batches_of_500() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut alice = Client::login(&endpoint, &server, "alice").await;
    let store = ChatStore::new(server.db().clone());
    for i in 0..1200u32 {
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
    let first = sync(&mut alice, 0).await;
    assert_eq!(first.events.len(), 500);
    assert!(first.has_more);
    assert_eq!(first.last_seq, first.events.last().unwrap().seq);
    let second = sync(&mut alice, first.last_seq).await;
    assert_eq!(second.events.len(), 500);
    assert!(second.has_more);
    let third = sync(&mut alice, second.last_seq).await;
    assert_eq!(third.events.len(), 200);
    assert!(!third.has_more);
    let all: Vec<Vec<u8>> = [first, second, third].iter().flat_map(texts).collect();
    let expected: Vec<Vec<u8>> = (0..1200u32).map(|i| i.to_be_bytes().to_vec()).collect();
    assert_eq!(all, expected);
    let empty = sync(&mut alice, u64::MAX / 2).await;
    assert!(empty.events.is_empty() && !empty.has_more);
}

#[tokio::test]
async fn sync_filters_by_current_permissions() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut alice = E2e::login(&endpoint, &server, "alice").await;
    let mut bob = Client::login(&endpoint, &server, "bob").await;
    send(&mut alice, LOBBY, b"lobby").await;
    send(&mut alice, MUSIC, b"music").await;
    assert_eq!(
        texts(&sync(&mut bob, 0).await),
        vec![b"lobby".to_vec(), b"music".to_vec()]
    );

    set_override(&server, MUSIC, MEMBER, 0, VIEW_CHANNEL).await;
    server.reload_permissions().await.unwrap();
    assert_eq!(texts(&sync(&mut bob, 0).await), vec![b"lobby".to_vec()]);
}

#[tokio::test]
async fn live_events_reach_online_viewers_only() {
    let (_dir, server) = start_server().await;
    let carol_group = create_group(&server, "Outsiders").await;
    let endpoint = client_endpoint(&server);
    let mut alice = E2e::login(&endpoint, &server, "alice").await;
    let mut alice_phone = Client::login_existing(&endpoint, &server, "alice").await;
    let mut bob = Client::login(&endpoint, &server, "bob").await;
    let mut carol = Client::login(&endpoint, &server, "carol").await;
    set_override(&server, LOBBY, carol_group, 0, VIEW_CHANNEL).await;
    add_group(&server, carol.user_id, carol_group).await;
    server.reload_permissions().await.unwrap();
    for client in [&mut alice_phone, &mut bob, &mut carol] {
        assert!(!sync(client, 0).await.has_more);
    }

    let (seq, sent) = send(&mut alice, LOBBY, b"hi").await;
    let (bob_seq, bob_sees) = next_chat(&mut bob).await;
    assert_eq!((bob_seq, bob_sees.id), (seq, sent.id));
    let (_, phone_sees) = next_chat(&mut alice_phone).await;
    assert_eq!(phone_sees.id, sent.id);
    // The author's own session gets the reply only, not the event again.
    no_chat_event(&mut alice, Duration::from_millis(300)).await;
    no_chat_event(&mut carol, Duration::from_millis(300)).await;
}

#[tokio::test]
async fn live_events_start_once_the_session_has_caught_up() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut alice = E2e::login(&endpoint, &server, "alice").await;
    let mut bob = Client::login(&endpoint, &server, "bob").await;
    let store = ChatStore::new(server.db().clone());
    for i in 0..600u32 {
        let message = NewMessage {
            channel_id: LOBBY,
            mls_message: b"m".to_vec(),
            ciphertext: i.to_be_bytes().to_vec(),
            ..NewMessage::default()
        };
        store.send(alice.user_id, message).await.unwrap();
    }
    // Before any Sync, and while a Sync still has more, nothing is pushed live: the event
    // comes in a later batch, in seq order.
    send(&mut alice, LOBBY, b"before sync").await;
    no_chat_event(&mut bob, Duration::from_millis(200)).await;
    let first = sync(&mut bob, 0).await;
    assert!(first.has_more);
    let (pending_seq, _) = send(&mut alice, LOBBY, b"during sync").await;
    no_chat_event(&mut bob, Duration::from_millis(200)).await;
    let last = sync(&mut bob, first.last_seq).await;
    assert!(!last.has_more);
    assert_eq!(last.last_seq, pending_seq);
    let seqs: Vec<u64> = [&first, &last]
        .iter()
        .flat_map(|b| b.events.iter().map(|e| e.seq))
        .collect();
    assert!(seqs.windows(2).all(|w| w[0] < w[1]));
    assert_eq!(seqs.len(), 602);
    // Caught up: the next one is live.
    let (seq, _) = send(&mut alice, LOBBY, b"live").await;
    assert_eq!(next_chat(&mut bob).await.0, seq);
}

#[tokio::test]
async fn mentions_and_reply_to_are_stored_in_clear() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut alice = E2e::login(&endpoint, &server, "alice").await;
    let mut bob = Client::login(&endpoint, &server, "bob").await;
    let (_, parent) = send(&mut alice, LOBBY, b"parent").await;
    let (_, other) = send(&mut alice, MUSIC, b"elsewhere").await;
    sync(&mut bob, 0).await;
    let (alice_id, bob_id) = (alice.user_id, bob.user_id);
    let reply = move |client: &mut E2e, reply_to: u64| {
        C::SendMessage(pb::SendMessage {
            channel_id: LOBBY,
            reply_to,
            file_ids: Vec::new(),
            mls_message: client.encrypt(LOBBY, b"reply"),
            ciphertext: b"reply".to_vec(),
            mentions: vec![bob_id, alice_id],
        })
    };
    let body = reply(&mut alice, parent.id);
    let (_, answer) = message_of(alice.request(body).await);
    assert_eq!(answer.reply_to, parent.id);
    assert_eq!(answer.mentions, vec![bob.user_id, alice.user_id]);
    let (_, seen) = loop {
        let event = next_chat(&mut bob).await;
        if event.1.id == answer.id {
            break event;
        }
    };
    assert_eq!(seen.mentions, vec![bob.user_id, alice.user_id]);
    // reply_to must be a message of the same channel.
    let body = reply(&mut alice, other.id);
    let wrong = alice.request(body).await;
    assert_eq!(error_code(&wrong), pb::ErrorCode::BadRequest);
    let body = reply(&mut alice, 9999);
    let missing = alice.request(body).await;
    assert_eq!(error_code(&missing), pb::ErrorCode::BadRequest);

    // In clear in the database too: the server needs them for unread counts.
    let row: (i64, Vec<u8>) = server
        .db()
        .call(move |conn| {
            Ok(conn.query_row(
                "SELECT reply_to, mentions FROM messages WHERE id = ?1",
                [i64::try_from(answer.id).unwrap()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?)
        })
        .await
        .unwrap();
    assert_eq!(row.0, i64::try_from(parent.id).unwrap());
    assert_eq!(row.1.len(), 16);
}

#[tokio::test]
async fn read_state_is_shared_between_sessions() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut alice = Client::login(&endpoint, &server, "alice").await;
    let mut alice_phone = Client::login_existing(&endpoint, &server, "alice").await;
    let mut bob = E2e::login(&endpoint, &server, "bob").await;
    let (seq, _) = send(&mut bob, LOBBY, b"x").await;

    let reply = alice
        .request(C::MarkRead(pb::MarkRead {
            channel_id: LOBBY,
            last_read_seq: seq,
        }))
        .await;
    assert_eq!(reply, S::Ok(pb::Ok {}));
    let pushed = loop {
        let msg = tokio::time::timeout(STEP, alice_phone.next_event())
            .await
            .unwrap();
        if let Some(S::ReadState(state)) = msg.body {
            break state;
        }
    };
    assert_eq!(
        pushed.channels,
        vec![pb::ChannelRead {
            channel_id: LOBBY,
            last_read_seq: seq
        }]
    );
    no_chat_event(&mut bob, Duration::from_millis(200)).await;
    let S::ReadState(state) = alice_phone
        .request(C::GetReadState(pb::GetReadState {}))
        .await
    else {
        panic!("expected ReadState");
    };
    assert_eq!(state.channels, pushed.channels);
    // The position never goes back.
    alice
        .request(C::MarkRead(pb::MarkRead {
            channel_id: LOBBY,
            last_read_seq: 0,
        }))
        .await;
    let S::ReadState(state) = alice.request(C::GetReadState(pb::GetReadState {})).await else {
        panic!("expected ReadState");
    };
    assert_eq!(state.channels[0].last_read_seq, seq);
    let hidden = alice
        .request(C::MarkRead(pb::MarkRead {
            channel_id: 99,
            last_read_seq: 1,
        }))
        .await;
    assert_eq!(error_code(&hidden), pb::ErrorCode::NotFound);
}

#[tokio::test]
async fn typing_reaches_other_viewers_only() {
    let (_dir, server) = start_server().await;
    set_override(&server, MUSIC, MEMBER, 0, SEND_MESSAGES).await;
    let outsiders = create_group(&server, "Outsiders").await;
    let endpoint = client_endpoint(&server);
    let mut alice = Client::login(&endpoint, &server, "alice").await;
    let mut alice_phone = Client::login_existing(&endpoint, &server, "alice").await;
    let mut bob = Client::login(&endpoint, &server, "bob").await;
    let mut carol = Client::login(&endpoint, &server, "carol").await;
    set_override(&server, LOBBY, outsiders, 0, VIEW_CHANNEL).await;
    add_group(&server, carol.user_id, outsiders).await;
    server.reload_permissions().await.unwrap();

    let typing = |channel_id| C::Typing(pb::Typing { channel_id });
    alice.control.send(0, typing(LOBBY)).await;
    let event = loop {
        let msg = tokio::time::timeout(STEP, bob.next_event()).await.unwrap();
        if let Some(S::TypingEvent(event)) = msg.body {
            break event;
        }
    };
    assert_eq!(
        event,
        pb::TypingEvent {
            channel_id: LOBBY,
            user_id: alice.user_id
        }
    );
    // A second one within 2 s is dropped; none for the typist's own sessions or hidden
    // channels; none without SEND_MESSAGES; never in the event log.
    alice.control.send(0, typing(LOBBY)).await;
    alice.control.send(0, typing(MUSIC)).await;
    no_chat_event(&mut bob, Duration::from_millis(400)).await;
    no_chat_event(&mut alice_phone, Duration::from_millis(100)).await;
    no_chat_event(&mut carol, Duration::from_millis(100)).await;
    no_chat_event(&mut alice, Duration::from_millis(100)).await;
    assert!(sync(&mut bob, 0).await.events.is_empty());
}

#[tokio::test]
async fn granted_access_does_not_replay_old_seq_and_revoked_access_stops_events() {
    let (_dir, server) = start_server().await;
    let djs = create_group(&server, "DJ").await;
    set_override(&server, MUSIC, MEMBER, 0, VIEW_CHANNEL).await;
    set_override(&server, MUSIC, djs, VIEW_CHANNEL | SEND_MESSAGES, 0).await;
    let endpoint = client_endpoint(&server);
    let mut alice = E2e::login(&endpoint, &server, "alice").await;
    let mut bob = Client::login(&endpoint, &server, "bob").await;
    add_group(&server, alice.user_id, djs).await;
    server.reload_permissions().await.unwrap();
    send(&mut alice, MUSIC, b"before bob").await;

    add_group(&server, bob.user_id, djs).await;
    server.reload_permissions().await.unwrap();
    assert!(texts(&sync(&mut bob, 0).await).is_empty());
    let (_, after) = send(&mut alice, MUSIC, b"after bob").await;
    assert_eq!(next_chat(&mut bob).await.1.id, after.id);
    assert_eq!(texts(&sync(&mut bob, 0).await), vec![b"after bob".to_vec()]);
    let S::History(history) = bob
        .request(C::GetHistory(pb::GetHistory {
            channel_id: MUSIC,
            before_message_id: 0,
            limit: 50,
        }))
        .await
    else {
        panic!("expected History");
    };
    assert_eq!(history.messages.len(), 1);
    assert_eq!(history.messages[0].id, after.id);

    let bob_id = bob.user_id;
    server
        .db()
        .call(move |conn| {
            conn.execute(
                "DELETE FROM user_groups WHERE group_id = ?1 AND user_id = ?2",
                [i64::try_from(djs).unwrap(), i64::try_from(bob_id).unwrap()],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    server.reload_permissions().await.unwrap();
    send(&mut alice, MUSIC, b"after revoke").await;
    no_chat_event(&mut bob, Duration::from_millis(300)).await;
    assert!(texts(&sync(&mut bob, 0).await).is_empty());
    let hidden = bob
        .request(C::GetHistory(pb::GetHistory {
            channel_id: MUSIC,
            before_message_id: 0,
            limit: 50,
        }))
        .await;
    assert_eq!(error_code(&hidden), pb::ErrorCode::NotFound);
}

#[tokio::test]
async fn history_pages_backwards() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut alice = Client::login(&endpoint, &server, "alice").await;
    let store = ChatStore::new(server.db().clone());
    let mut ids = Vec::new();
    for i in 0..30u8 {
        let event = store
            .send(
                alice.user_id,
                NewMessage {
                    channel_id: LOBBY,
                    author_device_id: 0,
                    reply_to: 0,
                    mentions: Vec::new(),
                    mls_message: b"m".to_vec(),
                    ciphertext: vec![i],
                    file_ids: Vec::new(),
                },
            )
            .await
            .unwrap();
        let Some(pb::message_event::Event::Message(m)) = event.event else {
            panic!()
        };
        ids.push(m.id);
    }
    let page = |before| {
        C::GetHistory(pb::GetHistory {
            channel_id: LOBBY,
            before_message_id: before,
            limit: 20,
        })
    };
    let S::History(last) = alice.request(page(0)).await else {
        panic!()
    };
    assert_eq!(
        last.messages.iter().map(|m| m.id).collect::<Vec<_>>(),
        ids[10..]
    );
    assert!(last.has_more);
    let S::History(first) = alice.request(page(ids[10])).await else {
        panic!()
    };
    assert_eq!(
        first.messages.iter().map(|m| m.id).collect::<Vec<_>>(),
        ids[..10]
    );
    assert!(!first.has_more);
}

#[tokio::test]
async fn control_messages_are_limited_to_30_per_second() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut alice = Client::login(&endpoint, &server, "alice").await;
    let mut limited = 0;
    for _ in 0..40 {
        let reply = alice.request(C::Ping(pb::Ping { client_time_ms: 1 })).await;
        if let S::Error(e) = reply {
            assert_eq!(e.code(), pb::ErrorCode::RateLimited);
            limited += 1;
        }
    }
    assert!(limited >= 5, "{limited}");
    // Chat messages count too.
    let reply = alice.request(send_body(LOBBY, b"x")).await;
    assert_eq!(error_code(&reply), pb::ErrorCode::RateLimited);
}

#[tokio::test]
async fn hello_ok_carries_a_stable_history_id() {
    let dir = tempfile::tempdir().unwrap();
    let mut ids = Vec::new();
    for _ in 0..2 {
        let server = start_in(dir.path(), Duration::from_secs(10)).await;
        let endpoint = client_endpoint(&server);
        let conn = connect(&endpoint, &server).await.unwrap();
        let mut control = Control::open(&conn).await;
        ids.push(control.hello_ok().await.history_id);
        conn.close(0u32.into(), b"");
        server.shutdown().await;
    }
    assert_eq!(ids[0].len(), 16);
    assert_eq!(ids[0], ids[1]);
}
