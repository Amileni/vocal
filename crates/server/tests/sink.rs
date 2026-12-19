//! Test sink: a `0x7F` stream whose bytes the server reads and discards (phase 1).

// `clippy.toml` allows these in `#[test]` functions only; the helpers are test code too.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::*;
use vocal_protocol::pb;
use vocal_protocol::pb::{client_message, server_message};

/// Opens a stream of type `kind`, writes `len` bytes after the type and finishes it.
/// Returns the stop code if the server stopped it, `None` if it read everything.
async fn send_stream(client: &Client, kind: u8, len: usize) -> Option<quinn::VarInt> {
    let (mut send, _recv) = client.conn.open_bi().await.unwrap();
    send.write_all(&[kind]).await.unwrap();
    let chunk = vec![0u8; 64 * 1024];
    let mut left = len;
    while left > 0 {
        let n = left.min(chunk.len());
        if send.write_all(&chunk[..n]).await.is_err() {
            break;
        }
        left -= n;
    }
    let _ = send.finish();
    tokio::time::timeout(STEP, send.stopped())
        .await
        .expect("the server neither read nor stopped the stream")
        .unwrap()
}

#[tokio::test]
async fn sink_reads_and_discards() {
    let (_dir, server) = start_server(DEV_KEY).await;
    let endpoint = client_endpoint(&server);
    let mut alice = Client::login(&endpoint, &server, "Alice").await;

    assert_eq!(send_stream(&alice, 0x7F, 4 << 20).await, None);

    // The session goes on.
    let reply = alice
        .request(client_message::Body::Ping(pb::Ping { client_time_ms: 7 }))
        .await;
    assert_eq!(
        reply,
        server_message::Body::Pong(pb::Pong { client_time_ms: 7 })
    );
}

#[tokio::test]
async fn unknown_stream_type_is_stopped() {
    let (_dir, server) = start_server(DEV_KEY).await;
    let endpoint = client_endpoint(&server);
    let mut alice = Client::login(&endpoint, &server, "Alice").await;

    assert!(send_stream(&alice, 0x42, 1 << 20).await.is_some());

    let reply = alice
        .request(client_message::Body::Ping(pb::Ping { client_time_ms: 1 }))
        .await;
    assert!(matches!(reply, server_message::Body::Pong(_)));
}
