//! Voice latency while the server hashes passwords.
//!
//! Alone in its file, so in its own process: `cargo test` runs the tests of one file side by
//! side, and the password hashing of the others in `auth.rs` would be measured as well.

// `clippy.toml` allows these in `#[test]` functions only; the helpers are test code too.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::time::{Duration, Instant};

use common::*;
use vocal_protocol::PROTOCOL_VERSION;
use vocal_protocol::pb::server_message;

/// 20 logins at once while two clients talk: hashing runs beside the runtime, two at a
/// time, so voice keeps flowing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hashing_does_not_block_relay() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut a = Client::login(&endpoint, &server, "alice").await;
    let mut b = Client::login(&endpoint, &server, "bob").await;
    for i in 0..20 {
        create_user(&server, &format!("user{i}")).await;
    }
    a.join(1).await;
    b.join(1).await;

    // Connections, handshakes and `Hello` first: only the logins overlap the voice.
    let mut waiting = Vec::new();
    for i in 0..20 {
        let conn = connect(&endpoint, &server).await.unwrap();
        let mut control = Control::open(&conn).await;
        control.hello(PROTOCOL_VERSION).await;
        control.recv().await.unwrap();
        waiting.push((conn, control, format!("user{i}")));
    }
    let base = Instant::now();
    let logins: Vec<_> = waiting
        .into_iter()
        .map(|(conn, mut control, username)| {
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(200)).await;
                control.password_auth(&username, PASSWORD).await;
                let reply = control.recv().await;
                drop(conn);
                matches!(
                    reply.and_then(|r| r.body),
                    Some(server_message::Body::AuthOk(_))
                )
            })
        })
        .collect();

    // One packet every 5 ms carrying its send time; B measures the one-way time.
    let sender = tokio::spawn({
        let conn = a.conn.clone();
        async move {
            let mut ticks = tokio::time::interval(Duration::from_millis(5));
            for seq in 0..400u16 {
                ticks.tick().await;
                let sent = u64::try_from(base.elapsed().as_micros()).unwrap();
                let header = vocal_protocol::VoiceHeader {
                    flags: 0,
                    seq,
                    timestamp: u32::from(seq) * 240,
                };
                let mut out = Vec::new();
                vocal_protocol::encode_client_voice(header, &sent.to_be_bytes(), &mut out).unwrap();
                conn.send_datagram(bytes::Bytes::from(out)).unwrap();
            }
        }
    });
    let mut delays = Vec::new();
    while delays.len() < 400 {
        let Ok(Ok(datagram)) =
            tokio::time::timeout(Duration::from_millis(500), b.conn.read_datagram()).await
        else {
            break;
        };
        let received = base.elapsed().as_micros();
        let (_, _, payload) = vocal_protocol::decode_server_voice(&datagram).unwrap();
        let sent = u64::from_be_bytes(payload.try_into().unwrap());
        delays.push(u64::try_from(received).unwrap() - sent);
    }
    sender.await.unwrap();
    for login in logins {
        assert!(login.await.unwrap(), "every login succeeds");
    }

    assert!(delays.len() >= 390, "only {} packets arrived", delays.len());
    delays.sort_unstable();
    let p99 = delays[(delays.len() * 99).div_ceil(100) - 1];
    assert!(p99 < 5_000, "relay p99 {p99} µs during the logins");
    server.shutdown().await;
}
