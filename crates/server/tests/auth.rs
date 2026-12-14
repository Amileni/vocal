//! Connection and development authentication against a real server on 127.0.0.1.

// `clippy.toml` allows these in `#[test]` functions only; the helpers are test code too.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::time::Duration;

use common::*;
use vocal_protocol::pb::{client_message, server_message};
use vocal_protocol::{PROTOCOL_VERSION, pb};

// ---------------------------------------------------------------- tests

#[tokio::test]
async fn dev_auth_succeeds() {
    let (_dir, server) = start_server(DEV_KEY).await;
    let endpoint = client_endpoint(&server);
    let conn = connect(&endpoint, &server).await.unwrap();
    let mut control = Control::open(&conn).await;

    control.hello(PROTOCOL_VERSION).await;
    let msg = control.recv().await.unwrap();
    assert_eq!(msg.request_id, 1);
    let Some(server_message::Body::HelloOk(hello_ok)) = msg.body else {
        panic!("expected HelloOk, got {msg:?}");
    };
    assert_eq!(hello_ok.protocol_version, PROTOCOL_VERSION);

    control.dev_auth(DEV_KEY, "Alice").await;
    let msg = control.recv().await.unwrap();
    assert_eq!(msg.request_id, 2);
    let Some(server_message::Body::AuthOk(auth_ok)) = msg.body else {
        panic!("expected AuthOk, got {msg:?}");
    };
    assert_ne!(auth_ok.session_id, 0);
    assert_eq!(auth_ok.user_id, u64::from(auth_ok.session_id));

    let msg = control.recv().await.unwrap();
    assert_eq!(msg.request_id, 0);
    let Some(server_message::Body::ServerState(state)) = msg.body else {
        panic!("expected ServerState, got {msg:?}");
    };
    let channels: Vec<_> = state
        .channels
        .iter()
        .map(|c| (c.id, c.parent_id, c.name.as_str(), c.profile()))
        .collect();
    assert_eq!(
        channels,
        [
            (1, 0, "Voice", pb::AudioProfile::Voice),
            (2, 0, "LowLatency", pb::AudioProfile::LowLatency),
            (3, 0, "Eco", pb::AudioProfile::Eco),
            (4, 0, "Music", pb::AudioProfile::Music),
            (5, 0, "Lossy", pb::AudioProfile::Lossy),
        ]
    );
    let me = state
        .members
        .iter()
        .find(|m| m.session_id == auth_ok.session_id)
        .expect("the new session is listed");
    assert_eq!(me.display_name, "Alice");
    assert_eq!(me.channel_id, 0);
    assert!(me.connected);

    control
        .send(
            3,
            client_message::Body::Ping(pb::Ping { client_time_ms: 42 }),
        )
        .await;
    let msg = control.recv().await.unwrap();
    assert_eq!(msg.request_id, 3);
    assert_eq!(
        msg.body,
        Some(server_message::Body::Pong(pb::Pong { client_time_ms: 42 }))
    );

    server.shutdown().await;
}

#[tokio::test]
async fn wrong_or_empty_dev_key_is_rejected() {
    // Wrong key.
    let (_dir, server) = start_server(DEV_KEY).await;
    let endpoint = client_endpoint(&server);
    let conn = connect(&endpoint, &server).await.unwrap();
    let mut control = Control::open(&conn).await;
    control.hello(PROTOCOL_VERSION).await;
    control.recv().await.unwrap();
    control.dev_auth("wrong-key", "Mallory").await;
    expect_error(control.recv().await, 2, pb::ErrorCode::AuthFailed);
    assert_closed_by_server(&conn).await;
    server.shutdown().await;

    // Empty key on the server: development authentication is disabled.
    let (_dir, server) = start_server("").await;
    let endpoint = client_endpoint(&server);
    let conn = connect(&endpoint, &server).await.unwrap();
    let mut control = Control::open(&conn).await;
    control.hello(PROTOCOL_VERSION).await;
    control.recv().await.unwrap();
    control.dev_auth("", "Mallory").await;
    expect_error(control.recv().await, 2, pb::ErrorCode::AuthFailed);
    assert_closed_by_server(&conn).await;
    server.shutdown().await;
}

#[tokio::test]
async fn wrong_protocol_version() {
    let (_dir, server) = start_server(DEV_KEY).await;
    let endpoint = client_endpoint(&server);
    let conn = connect(&endpoint, &server).await.unwrap();
    let mut control = Control::open(&conn).await;

    control.hello(PROTOCOL_VERSION + 1).await;
    expect_error(control.recv().await, 1, pb::ErrorCode::UnsupportedVersion);
    assert_closed_by_server(&conn).await;
    server.shutdown().await;
}

#[tokio::test]
async fn message_before_hello_closes_connection() {
    let (_dir, server) = start_server(DEV_KEY).await;
    let endpoint = client_endpoint(&server);
    let conn = connect(&endpoint, &server).await.unwrap();
    let mut control = Control::open(&conn).await;

    control
        .send(
            1,
            client_message::Body::Ping(pb::Ping { client_time_ms: 1 }),
        )
        .await;
    assert_closed_by_server(&conn).await;
    server.shutdown().await;
}

#[tokio::test]
async fn dev_auth_before_hello_closes_connection() {
    let (_dir, server) = start_server(DEV_KEY).await;
    let endpoint = client_endpoint(&server);
    let conn = connect(&endpoint, &server).await.unwrap();
    let mut control = Control::open(&conn).await;

    control.dev_auth(DEV_KEY, "Alice").await;
    assert_closed_by_server(&conn).await;
    server.shutdown().await;
}

#[tokio::test]
async fn silent_connection_is_closed() {
    let dir = tempfile::tempdir().unwrap();
    let server = start_in(dir.path(), DEV_KEY, Duration::from_millis(200)).await;
    let endpoint = client_endpoint(&server);
    let conn = connect(&endpoint, &server).await.unwrap();

    assert_closed_by_server(&conn).await;
    server.shutdown().await;
}

#[tokio::test]
async fn twenty_first_unauthenticated_connection_is_refused() {
    let (_dir, server) = start_server(DEV_KEY).await;
    let endpoint = client_endpoint(&server);

    let mut held = Vec::new();
    for _ in 0..20 {
        held.push(connect(&endpoint, &server).await.unwrap());
    }
    assert!(connect(&endpoint, &server).await.is_err());

    // An authenticated session frees its slot.
    let mut control = Control::open(&held[0]).await;
    control.hello(PROTOCOL_VERSION).await;
    control.recv().await.unwrap();
    control.dev_auth(DEV_KEY, "Alice").await;
    control.recv().await.unwrap();
    assert!(connect(&endpoint, &server).await.is_ok());

    server.shutdown().await;
}

#[tokio::test]
async fn self_signed_cert_is_reused() {
    let dir = tempfile::tempdir().unwrap();
    let first = start_in(dir.path(), DEV_KEY, Duration::from_secs(10)).await;
    let fingerprint = first.cert_fingerprint();
    first.shutdown().await;

    let second = start_in(dir.path(), DEV_KEY, Duration::from_secs(10)).await;
    assert_eq!(second.cert_fingerprint(), fingerprint);

    // The pinned fingerprint is accepted by a client.
    let endpoint = client_endpoint(&second);
    connect(&endpoint, &second).await.unwrap();
    second.shutdown().await;
}
