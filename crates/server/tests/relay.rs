//! Channels and voice relay against a real server on 127.0.0.1.
//!
//! "Receives nothing" is checked without fixed waits: the relay counters tell when the server
//! has handled a datagram, then a later datagram must be the first one to arrive.

// `clippy.toml` allows these in `#[test]` functions only; the helpers are test code too.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use bytes::Bytes;
use common::*;
use vocal_protocol::pb;
use vocal_protocol::pb::{client_message, server_message};

#[tokio::test]
async fn relays_only_within_channel() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut counters = server.relay_counters();
    let mut a = Client::login(&endpoint, &server, "user-a").await;
    let mut b = Client::login(&endpoint, &server, "user-b").await;
    let mut c = Client::login(&endpoint, &server, "user-c").await;
    let mut probe = Client::login(&endpoint, &server, "probe").await;
    a.join(1).await;
    b.join(1).await;
    c.join(2).await;
    probe.join(2).await;

    a.send_voice(1, b"from-a");
    let (header, speaker, payload) = b.recv_voice().await;
    assert_eq!(
        (header.seq, speaker, payload.as_slice()),
        (1, a.session_id, &b"from-a"[..])
    );
    wait_counters(&mut counters, |c| c.relayed >= 1).await;

    // C is in another channel: the first datagram it gets comes from its own channel.
    probe.send_voice(1, b"probe");
    let (_, speaker, payload) = c.recv_voice().await;
    assert_eq!(
        (speaker, payload.as_slice()),
        (probe.session_id, &b"probe"[..])
    );

    // The sender does not get its own voice back.
    b.send_voice(1, b"from-b");
    let (_, speaker, _) = a.recv_voice().await;
    assert_eq!(speaker, b.session_id);

    server.shutdown().await;
}

#[tokio::test]
async fn speaker_id_comes_from_connection() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut a = Client::login(&endpoint, &server, "user-a").await;
    let mut b = Client::login(&endpoint, &server, "user-b").await;
    a.join(1).await;
    b.join(1).await;

    // A tries to pass itself off as B: the would-be speaker id is only payload.
    let forged = b.session_id.to_be_bytes();
    a.send_voice(9, &forged);
    let datagram = b.recv_datagram().await;
    assert_eq!(datagram.len(), 12 + forged.len());
    assert_eq!(datagram[8..12], a.session_id.to_be_bytes());
    assert_eq!(datagram[12..], forged);

    server.shutdown().await;
}

#[tokio::test]
async fn deafened_member_receives_nothing() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut counters = server.relay_counters();
    let mut a = Client::login(&endpoint, &server, "user-a").await;
    let mut b = Client::login(&endpoint, &server, "user-b").await;
    let mut e = Client::login(&endpoint, &server, "user-e").await;
    for client in [&mut a, &mut b, &mut e] {
        client.join(1).await;
    }
    b.set_voice_state(false, true).await;

    a.send_voice(1, b"one");
    assert_eq!(e.recv_voice().await.0.seq, 1);
    wait_counters(&mut counters, |c| c.relayed >= 1).await;

    b.set_voice_state(false, false).await;
    a.send_voice(2, b"two");
    assert_eq!(b.recv_voice().await.0.seq, 2, "B heard while deafened");

    server.shutdown().await;
}

#[tokio::test]
async fn muted_sender_is_not_relayed() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut counters = server.relay_counters();
    let mut a = Client::login(&endpoint, &server, "user-a").await;
    let mut b = Client::login(&endpoint, &server, "user-b").await;
    a.join(1).await;
    b.join(1).await;

    a.set_voice_state(true, false).await;
    a.send_voice(1, b"muted");
    wait_counters(&mut counters, |c| c.dropped >= 1).await;

    a.set_voice_state(false, false).await;
    a.send_voice(2, b"unmuted");
    assert_eq!(b.recv_voice().await.0.seq, 2, "a muted sender was relayed");

    server.shutdown().await;
}

#[tokio::test]
async fn sender_outside_a_channel_is_not_relayed() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut counters = server.relay_counters();
    let mut a = Client::login(&endpoint, &server, "user-a").await;
    let mut b = Client::login(&endpoint, &server, "user-b").await;
    b.join(1).await;

    a.send_voice(1, b"outside");
    wait_counters(&mut counters, |c| c.dropped >= 1).await;

    a.join(1).await;
    a.send_voice(2, b"inside");
    assert_eq!(b.recv_voice().await.0.seq, 2);

    // Leaving stops the relay again.
    let reply = a
        .request(client_message::Body::LeaveVoice(pb::LeaveVoice {}))
        .await;
    assert_eq!(reply, server_message::Body::Ok(pb::Ok {}));
    a.send_voice(3, b"left");
    wait_counters(&mut counters, |c| c.dropped >= 2).await;

    server.shutdown().await;
}

#[tokio::test]
async fn invalid_datagram_is_dropped_connection_kept() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut counters = server.relay_counters();
    let mut a = Client::login(&endpoint, &server, "user-a").await;
    let mut b = Client::login(&endpoint, &server, "user-b").await;
    a.join(1).await;
    b.join(1).await;

    for bad in [
        &[2u8, 0, 0, 1, 0, 0, 0, 0, 0xAA][..], // version 2
        &[1u8; 7][..],                         // truncated header
        &[1u8, 0, 0, 1, 0, 0, 0, 0][..],       // empty payload
    ] {
        a.conn.send_datagram(Bytes::copy_from_slice(bad)).unwrap();
    }
    wait_counters(&mut counters, |c| c.dropped >= 3).await;

    a.send_voice(5, b"valid");
    assert_eq!(b.recv_voice().await.0.seq, 5);
    let reply = a
        .request(client_message::Body::Ping(pb::Ping { client_time_ms: 7 }))
        .await;
    assert_eq!(
        reply,
        server_message::Body::Pong(pb::Pong { client_time_ms: 7 })
    );

    server.shutdown().await;
}

#[tokio::test]
async fn unknown_channel_is_not_found() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut a = Client::login(&endpoint, &server, "user-a").await;

    let reply = a
        .request(client_message::Body::JoinVoice(pb::JoinVoice {
            channel_id: 6,
        }))
        .await;
    let server_message::Body::Error(error) = reply else {
        panic!("expected Error, got {reply:?}");
    };
    assert_eq!(error.code(), pb::ErrorCode::NotFound);

    server.shutdown().await;
}

#[tokio::test]
async fn disconnect_notifies_others() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut b = Client::login(&endpoint, &server, "user-b").await;
    let mut a = Client::login(&endpoint, &server, "user-a").await;

    // B learns about A's arrival and moves.
    b.wait_voice_state(a.session_id, |s| s.connected && s.display_name == "user-a")
        .await;
    a.join(3).await;
    b.wait_voice_state(a.session_id, |s| s.channel_id == 3)
        .await;

    a.conn.close(0u32.into(), b"bye");
    let gone = b.wait_voice_state(a.session_id, |s| !s.connected).await;
    assert_eq!(gone.channel_id, 0);

    server.shutdown().await;
}
