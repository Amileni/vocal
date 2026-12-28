//! Client library against a real server: trust, reconnection, authentication refusal.

// `clippy.toml` allows these in `#[test]` functions only; the helpers are test code too.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::time::Duration;

use common::*;
use tokio::sync::mpsc;
use vocal_client_core::{Client, ClientError, ClientEvent, Credentials, ServerTrust};
use vocal_protocol::perm::MANAGE_USERS;
use vocal_protocol::{VoiceHeader, pb};
use vocal_server::perm::ADMINISTRATOR;

fn member_in(event: &ClientEvent, session_id: u32, channel_id: u64) -> bool {
    matches!(event, ClientEvent::Member(m) if m.session_id == session_id && m.channel_id == channel_id && m.connected)
}

const HEADER: VoiceHeader = VoiceHeader {
    flags: 0,
    seq: 7,
    timestamp: 3360,
};

/// `from` speaks until `to` hears it. The first packets can arrive before the server has
/// processed the join, so a lost one is sent again.
async fn assert_voice_reaches(
    from: &Client,
    to_events: &mut mpsc::Receiver<ClientEvent>,
    speaker: u32,
) {
    let heard = async {
        loop {
            from.send_voice(HEADER, b"opus").unwrap();
            let wait = tokio::time::timeout(Duration::from_millis(200), async {
                loop {
                    match to_events.recv().await {
                        Some(ClientEvent::Voice {
                            speaker: s,
                            header,
                            payload,
                        }) => return (s, header, payload),
                        Some(_) => {}
                        None => panic!("event channel closed"),
                    }
                }
            });
            if let Ok(voice) = wait.await {
                return voice;
            }
        }
    };
    let (s, header, payload) = tokio::time::timeout(STEP, heard)
        .await
        .expect("voice never arrived");
    assert_eq!(s, speaker);
    assert_eq!(header, HEADER);
    assert_eq!(&payload[..], b"opus");
}

#[tokio::test]
async fn connects_with_pinned_fingerprint() {
    let server = TestServer::start().await;
    let (client, mut events) = connect(server.options("alice").await).await;
    let ClientEvent::State(state) = next_event(&mut events).await else {
        panic!("first event must be the server state");
    };
    assert_eq!(state.channels.len(), 3);
    assert!(client.session_id().is_some());
    client.close().await;
}

#[tokio::test]
async fn fingerprint_mismatch_fails() {
    let server = TestServer::start().await;
    let mut wrong = server.fingerprint;
    wrong[0] ^= 0xFF;
    let mut options = server.options("alice").await;
    options.trust = ServerTrust::Fingerprint(wrong);
    match Client::connect(options).await {
        Err(ClientError::FingerprintMismatch { actual }) => assert_eq!(actual, server.fingerprint),
        Err(other) => panic!("expected FingerprintMismatch, got {other:?}"),
        Ok(_) => panic!("connected to a server with another certificate"),
    }
}

#[tokio::test]
async fn webpki_rejects_self_signed_certificate() {
    let server = TestServer::start().await;
    let mut options = server.options("alice").await;
    options.trust = ServerTrust::WebPki {
        server_name: "localhost".to_owned(),
    };
    match Client::connect(options).await {
        Err(ClientError::Certificate(_)) => {}
        Err(other) => panic!("expected Certificate, got {other:?}"),
        Ok(_) => panic!("a self-signed certificate passed public verification"),
    }
}

#[tokio::test]
async fn voice_goes_between_clients() {
    let server = TestServer::start().await;
    let (alice, mut alice_events) = connect(server.options("alice").await).await;
    let (bob, mut bob_events) = connect(server.options("bob").await).await;
    alice.join(1).await.unwrap();
    bob.join(1).await.unwrap();
    let alice_id = alice.session_id().unwrap();
    let bob_id = bob.session_id().unwrap();
    assert_voice_reaches(&alice, &mut bob_events, alice_id).await;
    assert_voice_reaches(&bob, &mut alice_events, bob_id).await;

    // Unknown channel: the server's error comes back as is.
    match alice.join(99).await {
        Err(ClientError::Server { code, .. }) => assert_eq!(code, pb::ErrorCode::NotFound),
        other => panic!("expected NOT_FOUND, got {other:?}"),
    }

    alice.close().await;
    wait_event(
        &mut bob_events,
        |e| matches!(e, ClientEvent::Member(m) if m.session_id == alice_id && !m.connected),
    )
    .await;
    bob.close().await;
}

/// Whoever hears nothing is not heard either: what they say meanwhile is lost.
#[tokio::test]
async fn deafened_sends_no_voice() {
    let server = TestServer::start().await;
    let (alice, _alice_events) = connect(server.options("alice").await).await;
    let (bob, mut bob_events) = connect(server.options("bob").await).await;
    alice.join(1).await.unwrap();
    bob.join(1).await.unwrap();
    assert_voice_reaches(&alice, &mut bob_events, alice.session_id().unwrap()).await;

    alice.set_voice_state(false, true).await.unwrap();
    // Packets sent before are out of the way.
    tokio::time::sleep(Duration::from_millis(200)).await;
    while bob_events.try_recv().is_ok() {}
    for _ in 0..5 {
        alice.send_voice(HEADER, b"opus").unwrap();
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    while let Ok(event) = bob_events.try_recv() {
        assert!(
            !matches!(event, ClientEvent::Voice { .. }),
            "heard while deafened"
        );
    }

    alice.set_voice_state(false, false).await.unwrap();
    assert_voice_reaches(&alice, &mut bob_events, alice.session_id().unwrap()).await;
    alice.close().await;
    bob.close().await;
}

#[tokio::test]
async fn reconnects_and_rejoins() {
    let mut server = TestServer::start().await;
    let (alice, mut events) = connect(server.options("alice").await).await;
    alice.join(1).await.unwrap();

    server.stop().await;
    wait_event(&mut events, |e| matches!(e, ClientEvent::Reconnecting)).await;
    assert_eq!(alice.session_id(), None);
    assert!(matches!(
        alice.send_voice(HEADER, b"opus"),
        Err(ClientError::NotConnected)
    ));
    server.restart().await;

    // Fresh state first, then the rejoin, then `Reconnected`.
    let ClientEvent::State(state) = next_event(&mut events).await else {
        panic!("expected the new server state");
    };
    assert_eq!(state.channels.len(), 3);
    // Members seen in channel 1 before `Reconnected`: the new id is only known afterwards.
    let mut in_channel = Vec::new();
    loop {
        match next_event(&mut events).await {
            ClientEvent::Reconnected => break,
            ClientEvent::Member(m) if m.channel_id == 1 && m.connected => {
                in_channel.push(m.session_id);
            }
            _ => {}
        }
    }
    // A restarted server numbers sessions from 1 again: the id may or may not change.
    let new_id = alice.session_id().unwrap();
    let rejoined = in_channel.contains(&new_id);

    // Bob joins channel 1 of the restarted server: Alice is there and hears him.
    let (bob, mut bob_events) = connect(server.options("bob").await).await;
    let ClientEvent::State(state) = next_event(&mut bob_events).await else {
        panic!("first event must be the server state");
    };
    let alice_state = state
        .members
        .iter()
        .find(|m| m.session_id == new_id)
        .unwrap();
    assert_eq!(alice_state.channel_id, 1);
    if !rejoined {
        wait_event(&mut events, |e| member_in(e, new_id, 1)).await;
    }
    bob.join(1).await.unwrap();
    assert_voice_reaches(&bob, &mut events, bob.session_id().unwrap()).await;

    alice.close().await;
    bob.close().await;
}

#[tokio::test]
async fn auth_failure_is_not_retried() {
    let mut server = TestServer::start().await;

    // At connection time: the error is returned.
    let mut options = server.options("mallory").await;
    options.credentials = Credentials::Password {
        username: "mallory".to_owned(),
        password: "wrong password".to_owned(),
        device_name: "test".to_owned(),
    };
    assert!(matches!(
        Client::connect(options).await,
        Err(ClientError::AuthFailed(_))
    ));

    // During reconnection: the token was revoked meanwhile, so the server refuses it.
    let (alice, mut events) = connect(server.options("alice").await).await;
    wait_event(&mut events, |e| matches!(e, ClientEvent::TokenIssued(_))).await;
    server
        .handle()
        .db()
        .call(|conn| {
            conn.execute("DELETE FROM sessions", [])?;
            Ok(())
        })
        .await
        .unwrap();
    server.stop().await;
    wait_event(&mut events, |e| matches!(e, ClientEvent::Reconnecting)).await;
    server.restart().await;
    match next_event(&mut events).await {
        ClientEvent::Disconnected(ClientError::AuthFailed(_)) => {}
        other => panic!("expected Disconnected(AuthFailed), got {other:?}"),
    }
    // No further attempt: the background task has ended and closed the event channel.
    let end = tokio::time::timeout(STEP, events.recv()).await;
    assert!(matches!(end, Ok(None)), "unexpected event: {end:?}");
    assert_eq!(alice.session_id(), None);
    alice.close().await;
}

#[tokio::test]
async fn password_login_issues_a_token_used_on_reconnect() {
    let mut server = TestServer::start().await;
    let (alice, mut events) = connect(server.options("alice").await).await;
    assert!(matches!(
        next_event(&mut events).await,
        ClientEvent::State(_)
    ));
    let ClientEvent::TokenIssued(token) = next_event(&mut events).await else {
        panic!("a password login must issue a token");
    };
    assert_eq!(token.len(), 32);

    // The reconnection uses the token: no second session is created.
    server.stop().await;
    wait_event(&mut events, |e| matches!(e, ClientEvent::Reconnecting)).await;
    server.restart().await;
    wait_event(&mut events, |e| {
        assert!(
            !matches!(e, ClientEvent::TokenIssued(_)),
            "new token on reconnect"
        );
        matches!(e, ClientEvent::Reconnected)
    })
    .await;
    let sessions: i64 = server
        .handle()
        .db()
        .call(|conn| Ok(conn.query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get(0))?))
        .await
        .unwrap();
    assert_eq!(sessions, 1);

    // The token alone logs in from a new client.
    let mut options = server.options("alice").await;
    options.credentials = Credentials::Token(token);
    let (again, mut again_events) = connect(options).await;
    assert!(matches!(
        next_event(&mut again_events).await,
        ClientEvent::State(_)
    ));
    again.close().await;
    alice.close().await;
}

#[test]
fn credentials_debug_hides_secrets() {
    let password = Credentials::Password {
        username: "alice".to_owned(),
        password: "correct horse battery".to_owned(),
        device_name: "laptop".to_owned(),
    };
    let text = format!("{password:?} {:?}", Credentials::Token(vec![0xAB; 32]));
    assert!(text.contains("alice"), "{text}");
    assert!(!text.contains("correct horse"), "{text}");
    assert!(!text.contains("171"), "{text}");
}

#[tokio::test]
async fn expired_token_ends_with_auth_failed() {
    let mut server = TestServer::start().await;
    let (alice, mut events) = connect(server.options("alice").await).await;
    wait_event(&mut events, |e| matches!(e, ClientEvent::TokenIssued(_))).await;
    // The token expires while the server is away: the reconnection is refused for good.
    server
        .handle()
        .db()
        .call(|conn| {
            conn.execute("UPDATE sessions SET expires_at = 0", [])?;
            Ok(())
        })
        .await
        .unwrap();
    server.stop().await;
    wait_event(&mut events, |e| matches!(e, ClientEvent::Reconnecting)).await;
    server.restart().await;
    match next_event(&mut events).await {
        ClientEvent::Disconnected(ClientError::AuthFailed(_)) => {}
        other => panic!("expected Disconnected(AuthFailed), got {other:?}"),
    }
    let end = tokio::time::timeout(STEP, events.recv()).await;
    assert!(matches!(end, Ok(None)), "unexpected event: {end:?}");
    alice.close().await;
}

#[tokio::test]
async fn voice_state_is_shown_and_kept_after_reconnect() {
    let mut server = TestServer::start().await;
    let (alice, mut alice_events) = connect(server.options("alice").await).await;
    let (bob, mut bob_events) = connect(server.options("bob").await).await;
    alice.join(1).await.unwrap();
    alice.set_voice_state(true, false).await.unwrap();
    let alice_session = alice.session_id().unwrap();
    wait_event(
        &mut bob_events,
        |e| matches!(e, ClientEvent::Member(m) if m.session_id == alice_session && m.muted),
    )
    .await;

    server.stop().await;
    wait_event(&mut alice_events, |e| {
        matches!(e, ClientEvent::Reconnecting)
    })
    .await;
    server.restart().await;
    wait_event(&mut alice_events, |e| matches!(e, ClientEvent::Reconnected)).await;
    let alice_session = alice.session_id().unwrap();
    // Bob sees Alice muted again, either in his new state or in a member event.
    wait_event(&mut bob_events, |e| match e {
        ClientEvent::State(state) => state
            .members
            .iter()
            .any(|m| m.session_id == alice_session && m.muted && m.channel_id == 1),
        ClientEvent::Member(m) => m.session_id == alice_session && m.muted && m.channel_id == 1,
        _ => false,
    })
    .await;
    alice.close().await;
    bob.close().await;
}

#[tokio::test]
async fn invites_need_manage_users() {
    let server = TestServer::start().await;
    let (member, _events) = connect(server.options("member").await).await;
    assert_eq!(
        member.global_permissions().map(|p| p & MANAGE_USERS),
        Some(0)
    );
    assert!(matches!(
        member.create_invite().await,
        Err(ClientError::Server { .. })
    ));

    vocal_server::accounts::create_user(server.handle().db(), "admin", PASSWORD, &[ADMINISTRATOR])
        .await
        .unwrap();
    let mut options = server.options("admin").await;
    options.credentials = Credentials::Password {
        username: "admin".to_owned(),
        password: PASSWORD.to_owned(),
        device_name: "test".to_owned(),
    };
    let (admin, _admin_events) = connect(options).await;
    assert_ne!(admin.global_permissions().unwrap() & MANAGE_USERS, 0);
    let invite = admin.create_invite().await.unwrap();
    assert!(invite.url.contains("/invite/"), "{}", invite.url);
    assert!(invite.expires_at_ms > 0);
    member.close().await;
    admin.close().await;
}

/// Signs in an administrator, who may kick.
async fn connect_admin(server: &TestServer) -> (Client, mpsc::Receiver<ClientEvent>) {
    vocal_server::accounts::create_user(server.handle().db(), "admin", PASSWORD, &[ADMINISTRATOR])
        .await
        .unwrap();
    connect(server.options("admin").await).await
}

#[tokio::test]
async fn kicked_from_the_channel_does_not_rejoin_on_reconnect() {
    let mut server = TestServer::start().await;
    let (alice, mut events) = connect(server.options("alice").await).await;
    let (admin, _admin_events) = connect_admin(&server).await;
    alice.join(1).await.unwrap();
    let session = alice.session_id().unwrap();

    assert!(matches!(
        alice
            .kick(admin.session_id().unwrap(), pb::KickScope::Channel)
            .await,
        Err(ClientError::Server {
            code: pb::ErrorCode::Forbidden,
            ..
        })
    ));
    admin.kick(session, pb::KickScope::Channel).await.unwrap();
    wait_event(
        &mut events,
        |e| matches!(e, ClientEvent::Kicked { by } if by == "admin"),
    )
    .await;

    server.stop().await;
    wait_event(&mut events, |e| matches!(e, ClientEvent::Reconnecting)).await;
    server.restart().await;
    wait_event(&mut events, |e| matches!(e, ClientEvent::Reconnected)).await;
    // The state after the reconnection, seen by someone who arrives now.
    let session = alice.session_id().unwrap();
    let (bob, mut bob_events) = connect(server.options("bob").await).await;
    let ClientEvent::State(state) = next_event(&mut bob_events).await else {
        panic!("first event must be the server state");
    };
    let shown = state.members.iter().find(|m| m.session_id == session);
    assert_eq!(shown.unwrap().channel_id, 0);
    alice.close().await;
    admin.close().await;
    bob.close().await;
}

#[tokio::test]
async fn kicked_from_the_server_does_not_reconnect() {
    let server = TestServer::start().await;
    let (alice, mut events) = connect(server.options("alice").await).await;
    let (admin, _admin_events) = connect_admin(&server).await;

    admin
        .kick(alice.session_id().unwrap(), pb::KickScope::Server)
        .await
        .unwrap();
    let end = wait_event(&mut events, |e| {
        matches!(e, ClientEvent::Reconnecting | ClientEvent::Disconnected(_))
    })
    .await;
    let ClientEvent::Disconnected(error) = end else {
        panic!("reconnecting after a kick");
    };
    assert!(matches!(&error, ClientError::Kicked(by) if by == "admin"));
    assert_eq!(error.to_string(), "admin removed you from the server");
    let end = tokio::time::timeout(STEP, events.recv()).await;
    assert!(matches!(end, Ok(None)), "unexpected event: {end:?}");
    alice.close().await;
    admin.close().await;
}

/// Joins and kicks sent at the same time: whatever order the server takes them in, the client
/// ends up knowing whether it is in the channel.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_kick_racing_a_join_leaves_client_and_server_agreeing() {
    let server = TestServer::start().await;
    let (alice, mut events) = connect(server.options("alice").await).await;
    let (admin, _admin_events) = connect_admin(&server).await;
    let session = alice.session_id().unwrap();
    for round in 0..40 {
        alice.join(1).await.unwrap();
        // The kick lands before, during or after the second join.
        let (joined, kicked) = tokio::join!(
            async {
                tokio::time::sleep(Duration::from_micros(round % 10 * 40)).await;
                alice.join(2).await
            },
            admin.kick(session, pb::KickScope::Channel)
        );
        joined.unwrap();
        kicked.unwrap();
        // Muting ends the round: its event comes after every join and kick.
        let muted = round % 2 == 0;
        alice.set_voice_state(muted, false).await.unwrap();
        let last = wait_event(
            &mut events,
            |e| matches!(e, ClientEvent::Member(m) if m.session_id == session && m.muted == muted),
        )
        .await;
        let ClientEvent::Member(last) = last else {
            unreachable!()
        };
        let on_server = (last.channel_id != 0).then_some(last.channel_id);
        assert_eq!(alice.current_channel(), on_server, "round {round}");
        tokio::time::sleep(Duration::from_millis(110)).await;
    }
    alice.close().await;
    admin.close().await;
}
