//! Connection and authentication against a real server on 127.0.0.1.

// `clippy.toml` allows these in `#[test]` functions only; the helpers are test code too.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::time::{Duration, Instant};

use common::*;
use vocal_protocol::pb::{client_message, server_message};
use vocal_protocol::{PROTOCOL_VERSION, pb};

fn auth_ok(msg: &pb::ServerMessage) -> &pb::AuthOk {
    match &msg.body {
        Some(server_message::Body::AuthOk(ok)) => ok,
        other => panic!("expected AuthOk, got {other:?}"),
    }
}

fn error_of(msg: &pb::ServerMessage) -> &pb::Error {
    match &msg.body {
        Some(server_message::Body::Error(e)) => e,
        other => panic!("expected Error, got {other:?}"),
    }
}

/// Opens a connection and tries a password login; returns the reply and the connection.
async fn try_login(
    endpoint: &quinn::Endpoint,
    server: &vocal_server::ServerHandle,
    username: &str,
    password: &str,
) -> (pb::ServerMessage, quinn::Connection) {
    let conn = connect(endpoint, server).await.unwrap();
    let mut control = Control::open(&conn).await;
    let reply = control.hello_and_login(username, password).await;
    (reply, conn)
}

async fn try_token(
    endpoint: &quinn::Endpoint,
    server: &vocal_server::ServerHandle,
    token: &[u8],
) -> (pb::ServerMessage, quinn::Connection) {
    let conn = connect(endpoint, server).await.unwrap();
    let mut control = Control::open(&conn).await;
    control.hello(PROTOCOL_VERSION).await;
    control.recv().await.unwrap();
    control.token_auth(token).await;
    (control.recv().await.unwrap(), conn)
}

// ---------------------------------------------------------------- tests

#[tokio::test]
async fn password_auth_returns_token() {
    let (_dir, server) = start_server().await;
    let user_id = create_user(&server, "alice").await;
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

    // The username is matched without case.
    control.password_auth("Alice", PASSWORD).await;
    let msg = control.recv().await.unwrap();
    assert_eq!(msg.request_id, 2);
    let ok = auth_ok(&msg).clone();
    assert_ne!(ok.session_id, 0);
    assert_eq!(ok.user_id, user_id);
    assert_eq!(ok.token.len(), 32);
    // Member: bits 0 to 4, no global bit.
    assert_eq!(ok.global_permissions, 0b1_1111);

    let msg = control.recv().await.unwrap();
    assert_eq!(msg.request_id, 0);
    let Some(server_message::Body::ServerState(state)) = msg.body else {
        panic!("expected ServerState, got {msg:?}");
    };
    let me = state
        .members
        .iter()
        .find(|m| m.session_id == ok.session_id)
        .expect("the new session is listed");
    assert_eq!((me.user_id, me.display_name.as_str()), (user_id, "alice"));
    assert_eq!(me.channel_id, 0);
    assert!(me.connected);

    // The database keeps only the SHA-256 of the token.
    let token = ok.token.clone();
    let stored: Vec<Vec<u8>> = server
        .db()
        .call(|conn| {
            let mut stmt = conn.prepare("SELECT token_hash FROM sessions")?;
            let rows = stmt
                .query_map([], |row| row.get(0))?
                .collect::<Result<Vec<Vec<u8>>, _>>()?;
            Ok(rows)
        })
        .await
        .unwrap();
    let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, &token);
    assert_eq!(stored, vec![digest.as_ref().to_vec()]);
    assert_ne!(stored[0], token);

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
async fn token_auth_accepts_it() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let alice = Client::login(&endpoint, &server, "alice").await;

    let (reply, _conn) = try_token(&endpoint, &server, &alice.token).await;
    let ok = auth_ok(&reply);
    assert_eq!(ok.user_id, alice.user_id);
    assert_ne!(ok.session_id, alice.session_id);
    assert!(ok.token.is_empty(), "no new token after TokenAuth");

    // A token the server never issued is refused.
    let (reply, conn) = try_token(&endpoint, &server, &[7u8; 32]).await;
    assert_eq!(error_of(&reply).code(), pb::ErrorCode::AuthFailed);
    assert_closed_by_server(&conn).await;
    server.shutdown().await;
}

#[tokio::test]
async fn logout_revokes_token() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut alice = Client::login(&endpoint, &server, "alice").await;
    let token = alice.token.clone();

    let reply = alice
        .request(client_message::Body::Logout(pb::Logout {}))
        .await;
    assert_eq!(reply, server_message::Body::Ok(pb::Ok {}));
    assert_closed_by_server(&alice.conn).await;

    let (reply, _conn) = try_token(&endpoint, &server, &token).await;
    assert_eq!(error_of(&reply).code(), pb::ErrorCode::AuthFailed);
    server.shutdown().await;
}

#[tokio::test]
async fn disabled_user_is_refused() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let alice = Client::login(&endpoint, &server, "alice").await;
    server
        .db()
        .call(|conn| {
            conn.execute("UPDATE users SET disabled = 1 WHERE username = 'alice'", [])?;
            Ok(())
        })
        .await
        .unwrap();

    let (reply, conn) = try_login(&endpoint, &server, "alice", PASSWORD).await;
    assert_eq!(error_of(&reply).code(), pb::ErrorCode::AuthFailed);
    assert_closed_by_server(&conn).await;

    let (reply, _conn) = try_token(&endpoint, &server, &alice.token).await;
    assert_eq!(error_of(&reply).code(), pb::ErrorCode::AuthFailed);
    server.shutdown().await;
}

#[tokio::test]
async fn unknown_user_and_wrong_password_look_the_same() {
    let (_dir, server) = start_server().await;
    create_user(&server, "alice").await;
    let endpoint = client_endpoint(&server);

    let started = Instant::now();
    let (wrong_password, _c1) = try_login(&endpoint, &server, "alice", "wrong password").await;
    let wrong_password_time = started.elapsed();
    let started = Instant::now();
    let (unknown_user, _c2) = try_login(&endpoint, &server, "nobody", "wrong password").await;
    let unknown_user_time = started.elapsed();

    assert_eq!(error_of(&wrong_password), error_of(&unknown_user));
    assert_eq!(error_of(&unknown_user).code(), pb::ErrorCode::AuthFailed);
    // The unknown user also costs a hash verification (loose bound: timings vary on CI).
    assert!(
        unknown_user_time * 3 >= wrong_password_time,
        "unknown user {unknown_user_time:?}, wrong password {wrong_password_time:?}"
    );
    server.shutdown().await;
}

#[tokio::test]
async fn sixth_failure_in_a_minute_is_refused() {
    let (_dir, server) = start_server().await;
    create_user(&server, "alice").await;
    create_user(&server, "bob").await;
    let endpoint = client_endpoint(&server);

    for _ in 0..5 {
        let (reply, _conn) = try_login(&endpoint, &server, "alice", "wrong password").await;
        assert_eq!(error_of(&reply).code(), pb::ErrorCode::AuthFailed);
    }
    // Even the right password is refused now.
    let (reply, conn) = try_login(&endpoint, &server, "alice", PASSWORD).await;
    assert_eq!(error_of(&reply).code(), pb::ErrorCode::RateLimited);
    assert_closed_by_server(&conn).await;

    // Another username from the same address is unaffected.
    let (reply, _conn) = try_login(&endpoint, &server, "bob", PASSWORD).await;
    auth_ok(&reply);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parallel_failures_are_limited_too() {
    let (_dir, server) = start_server().await;
    create_user(&server, "alice").await;
    let endpoint = client_endpoint(&server);

    // Every connection waits after `Hello`, then the ten wrong passwords leave together.
    let mut ready = Vec::new();
    for _ in 0..10 {
        let conn = connect(&endpoint, &server).await.unwrap();
        let mut control = Control::open(&conn).await;
        control.hello(PROTOCOL_VERSION).await;
        control.recv().await.unwrap();
        ready.push((conn, control));
    }
    let attempts: Vec<_> = ready
        .into_iter()
        .map(|(conn, mut control)| {
            tokio::spawn(async move {
                control.password_auth("alice", "wrong password").await;
                let reply = control.recv().await.unwrap();
                drop(conn);
                error_of(&reply).code()
            })
        })
        .collect();
    let mut codes = Vec::new();
    for attempt in attempts {
        codes.push(attempt.await.unwrap());
    }
    let failed = codes
        .iter()
        .filter(|&&c| c == pb::ErrorCode::AuthFailed)
        .count();
    let limited = codes
        .iter()
        .filter(|&&c| c == pb::ErrorCode::RateLimited)
        .count();
    assert_eq!((failed, limited), (5, 5), "{codes:?}");
    server.shutdown().await;
}

#[tokio::test]
async fn invalid_usernames_are_not_tracked() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    // 100 KiB, far outside the username rules: refused like any unknown user, and never
    // counted, so the sixth attempt is still `AUTH_FAILED` rather than `RATE_LIMITED`.
    let huge = "x".repeat(100 * 1024);
    for _ in 0..6 {
        let (reply, _conn) = try_login(&endpoint, &server, &huge, "wrong password").await;
        assert_eq!(error_of(&reply).code(), pb::ErrorCode::AuthFailed);
    }
    server.shutdown().await;
}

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

#[tokio::test]
async fn wrong_protocol_version() {
    let (_dir, server) = start_server().await;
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
    let (_dir, server) = start_server().await;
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
async fn auth_before_hello_closes_connection() {
    let (_dir, server) = start_server().await;
    create_user(&server, "alice").await;
    let endpoint = client_endpoint(&server);
    let conn = connect(&endpoint, &server).await.unwrap();
    let mut control = Control::open(&conn).await;

    control.password_auth("alice", PASSWORD).await;
    assert_closed_by_server(&conn).await;
    server.shutdown().await;
}

#[tokio::test]
async fn silent_connection_is_closed() {
    let dir = tempfile::tempdir().unwrap();
    let server = start_in(dir.path(), Duration::from_millis(200)).await;
    let endpoint = client_endpoint(&server);
    let conn = connect(&endpoint, &server).await.unwrap();

    assert_closed_by_server(&conn).await;
    server.shutdown().await;
}

#[tokio::test]
async fn twenty_first_unauthenticated_connection_is_refused() {
    let (_dir, server) = start_server().await;
    create_user(&server, "alice").await;
    let endpoint = client_endpoint(&server);

    let mut held = Vec::new();
    for _ in 0..20 {
        held.push(connect(&endpoint, &server).await.unwrap());
    }
    assert!(connect(&endpoint, &server).await.is_err());

    // An authenticated session frees its slot.
    let mut control = Control::open(&held[0]).await;
    auth_ok(&control.hello_and_login("alice", PASSWORD).await);
    assert!(connect(&endpoint, &server).await.is_ok());

    server.shutdown().await;
}

#[tokio::test]
async fn self_signed_cert_is_reused() {
    let dir = tempfile::tempdir().unwrap();
    let first = start_in(dir.path(), Duration::from_secs(10)).await;
    let fingerprint = first.cert_fingerprint();
    first.shutdown().await;

    let second = start_in(dir.path(), Duration::from_secs(10)).await;
    assert_eq!(second.cert_fingerprint(), fingerprint);

    // The pinned fingerprint is accepted by a client.
    let endpoint = client_endpoint(&second);
    connect(&endpoint, &second).await.unwrap();
    second.shutdown().await;
}

/// Opens a stream of type `kind`, writes a few bytes and finishes it; returns the stop code.
async fn send_stream(client: &Client, kind: u8) -> Option<quinn::VarInt> {
    let (mut send, _recv) = client.conn.open_bi().await.unwrap();
    send.write_all(&[kind]).await.unwrap();
    let _ = send.write_all(&vec![0u8; 1 << 20]).await;
    let _ = send.finish();
    tokio::time::timeout(STEP, send.stopped())
        .await
        .expect("the server neither read nor stopped the stream")
        .unwrap()
}

#[tokio::test]
async fn other_stream_types_are_stopped() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut alice = Client::login(&endpoint, &server, "alice").await;

    // 0x7F was the phase 1 test sink; it is gone.
    for kind in [0x42, 0x7F, 0x01] {
        assert!(send_stream(&alice, kind).await.is_some(), "type {kind:#x}");
    }

    let reply = alice
        .request(client_message::Body::Ping(pb::Ping { client_time_ms: 1 }))
        .await;
    assert!(matches!(reply, server_message::Body::Pong(_)));
    server.shutdown().await;
}
