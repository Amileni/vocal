//! Voice during a file transfer (T3.7). In a process of its own: the other file tests hash and
//! write megabytes at the same time, which pushes the p99 over its limit now and then.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::time::{Duration, Instant};

use common::e2e::E2e;
use common::files::*;
use common::*;

#[tokio::test]
async fn voice_relay_unaffected_by_transfer() {
    let (_dir, server) = start_with("max_upload_mib = 8\nmax_transfer_mib_per_s = 1\n").await;
    let endpoint = client_endpoint(&server);
    let mut alice = E2e::login(&endpoint, &server, "alice").await;
    let mut bob = Client::login(&endpoint, &server, "bob").await;
    let (file, body) = shared_file(&mut alice, 4 * MIB, 15).await;
    alice.join(LOBBY).await;
    bob.join(LOBBY).await;

    // Alice downloads on the connection she speaks on, as in P-01.
    let conn = alice.conn.clone();
    let transfer = tokio::spawn(async move { download(&conn, file).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let base = Instant::now();
    let sender = tokio::spawn({
        let conn = alice.conn.clone();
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
            tokio::time::timeout(Duration::from_millis(500), bob.conn.read_datagram()).await
        else {
            break;
        };
        let received = base.elapsed().as_micros();
        let (_, _, payload) = vocal_protocol::decode_server_voice(&datagram).unwrap();
        let sent = u64::from_be_bytes(payload.try_into().unwrap());
        delays.push(u64::try_from(received).unwrap() - sent);
    }
    sender.await.unwrap();
    assert!(
        !transfer.is_finished(),
        "the transfer must overlap the voice"
    );
    assert_eq!(transfer.await.unwrap().unwrap(), body);

    assert!(delays.len() >= 390, "only {} packets arrived", delays.len());
    delays.sort_unstable();
    let p99 = delays[(delays.len() * 99).div_ceil(100) - 1];
    eprintln!("relay p99 {p99} µs during the transfer");
    assert!(p99 < 5_000, "relay p99 {p99} µs during the transfer");
}
