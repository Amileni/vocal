//! Client library against a real server: trust, reconnection, authentication refusal.

// `clippy.toml` allows these in `#[test]` functions only; the helpers are test code too.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::time::Duration;

use common::*;
use tokio::sync::mpsc;
use vocal_client_core::{Client, ClientError, ClientEvent, ServerTrust};
use vocal_protocol::{VoiceHeader, pb};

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
    let (client, mut events) = connect(server.options("alice")).await;
    let ClientEvent::State(state) = next_event(&mut events).await else {
        panic!("first event must be the server state");
    };
    assert_eq!(state.channels.len(), 5);
    assert!(client.session_id().is_some());
    client.close().await;
}

#[tokio::test]
async fn fingerprint_mismatch_fails() {
    let server = TestServer::start().await;
    let mut wrong = server.fingerprint;
    wrong[0] ^= 0xFF;
    let mut options = server.options("alice");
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
    let mut options = server.options("alice");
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
    let (alice, mut alice_events) = connect(server.options("alice")).await;
    let (bob, mut bob_events) = connect(server.options("bob")).await;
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

#[tokio::test]
async fn reconnects_and_rejoins() {
    let mut server = TestServer::start().await;
    let (alice, mut events) = connect(server.options("alice")).await;
    alice.join(1).await.unwrap();

    server.stop().await;
    wait_event(&mut events, |e| matches!(e, ClientEvent::Reconnecting)).await;
    assert_eq!(alice.session_id(), None);
    assert!(matches!(
        alice.send_voice(HEADER, b"opus"),
        Err(ClientError::NotConnected)
    ));
    server.restart(DEV_KEY).await;

    // Fresh state first, then the rejoin, then `Reconnected`.
    let ClientEvent::State(state) = next_event(&mut events).await else {
        panic!("expected the new server state");
    };
    assert_eq!(state.channels.len(), 5);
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
    let (bob, mut bob_events) = connect(server.options("bob")).await;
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
    let mut options = server.options("mallory");
    options.dev_key = "wrong-key".to_owned();
    assert!(matches!(
        Client::connect(options).await,
        Err(ClientError::AuthFailed(_))
    ));

    // During reconnection: the server comes back with another key.
    let (alice, mut events) = connect(server.options("alice")).await;
    server.stop().await;
    wait_event(&mut events, |e| matches!(e, ClientEvent::Reconnecting)).await;
    server.restart("another-key").await;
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
async fn sink_transfer_completes() {
    let server = TestServer::start().await;
    let (client, _events) = connect(server.options("Alice")).await;
    tokio::time::timeout(STEP, client.send_to_sink(3 << 20))
        .await
        .expect("transfer timed out")
        .unwrap();
    // The session is still usable.
    client.join(1).await.unwrap();
    client.close().await;
}
