//! Kicking a member out of its voice channel or off the server (`KICK_MOVE`).

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::*;
use quinn::ConnectionError;
use vocal_protocol::pb::{self, KickScope, client_message, server_message};
use vocal_protocol::perm::{KICK_MOVE, VIEW_CHANNEL};
use vocal_server::perm::{ADMINISTRATOR, MEMBER};
use vocal_server::{ServerHandle, accounts};

fn kick(session_id: u32, scope: KickScope) -> client_message::Body {
    client_message::Body::Kick(pb::Kick {
        session_id,
        scope: scope.into(),
    })
}

fn code(reply: server_message::Body) -> pb::ErrorCode {
    match reply {
        server_message::Body::Error(e) => e.code(),
        other => panic!("expected an error, got {other:?}"),
    }
}

const OK: server_message::Body = server_message::Body::Ok(pb::Ok {});

async fn login_admin(endpoint: &quinn::Endpoint, server: &ServerHandle) -> Client {
    accounts::create_user(server.db(), "admin", PASSWORD, &[ADMINISTRATOR])
        .await
        .unwrap();
    Client::login_existing(endpoint, server, "admin").await
}

/// A Member who also holds `KICK_MOVE`.
async fn login_moderator(endpoint: &quinn::Endpoint, server: &ServerHandle) -> Client {
    let user = create_user(server, "moderator").await;
    let group = new_permission_group(server, "Kickers").await;
    server
        .db()
        .call(move |conn| {
            conn.execute(
                "UPDATE groups SET permissions = ?1 WHERE id = ?2",
                [i64::from(KICK_MOVE), i64::try_from(group).unwrap()],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    add_to_group(server, user, group).await;
    Client::login_existing(endpoint, server, "moderator").await
}

async fn wait_kicked(client: &mut Client) -> pb::Kicked {
    loop {
        if let Some(server_message::Body::Kicked(kicked)) = client.next_event().await.body {
            return kicked;
        }
    }
}

#[tokio::test]
async fn kick_from_the_channel_ends_voice_and_tells_the_member() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut member = Client::login(&endpoint, &server, "member").await;
    let mut moderator = login_moderator(&endpoint, &server).await;
    let session = member.session_id;
    member.join(1).await;

    let reply = moderator.request(kick(session, KickScope::Channel)).await;
    assert_eq!(reply, OK);
    assert_eq!(wait_kicked(&mut member).await.by, "moderator");
    member
        .wait_voice_state(session, |s| s.channel_id == 0 && s.connected)
        .await;
    moderator
        .wait_voice_state(session, |s| s.channel_id == 1)
        .await;
    moderator
        .wait_voice_state(session, |s| s.channel_id == 0 && s.connected)
        .await;

    // Not a ban: the member may come back.
    member.join(1).await;
    server.shutdown().await;
}

#[tokio::test]
async fn kick_from_the_server_closes_the_connection_but_keeps_the_token() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let member = Client::login(&endpoint, &server, "member").await;
    let mut moderator = login_moderator(&endpoint, &server).await;
    let session = member.session_id;

    // The member is not in voice: that does not matter here.
    let reply = moderator.request(kick(session, KickScope::Server)).await;
    assert_eq!(reply, OK);
    let reason = tokio::time::timeout(STEP, member.conn.closed())
        .await
        .expect("the server did not close the connection");
    let ConnectionError::ApplicationClosed(close) = reason else {
        panic!("unexpected close reason: {reason:?}");
    };
    assert_eq!(close.error_code, 7u32.into());
    assert_eq!(&close.reason[..], b"moderator");
    moderator.wait_voice_state(session, |s| !s.connected).await;

    // Not a ban: the saved token still signs in.
    let conn = connect(&endpoint, &server).await.unwrap();
    let mut control = Control::open(&conn).await;
    control.hello_ok().await;
    control.token_auth(&member.token).await;
    let reply = control.recv().await.unwrap().body;
    assert!(matches!(reply, Some(server_message::Body::AuthOk(_))));
    server.shutdown().await;
}

#[tokio::test]
async fn kick_needs_the_permission() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut alice = Client::login(&endpoint, &server, "alice").await;
    let mut bob = Client::login(&endpoint, &server, "bob").await;
    bob.join(1).await;

    for scope in [KickScope::Channel, KickScope::Server] {
        let reply = alice.request(kick(bob.session_id, scope)).await;
        assert_eq!(code(reply), pb::ErrorCode::Forbidden);
        // Nor does the refusal tell which sessions exist.
        let reply = alice.request(kick(9999, scope)).await;
        assert_eq!(code(reply), pb::ErrorCode::Forbidden);
    }
    // Bob is still connected and in the channel.
    bob.set_voice_state(true, false).await;
    let state = bob.wait_voice_state(bob.session_id, |s| s.muted).await;
    assert_eq!(state.channel_id, 1);
    server.shutdown().await;
}

#[tokio::test]
async fn only_an_administrator_kicks_an_administrator() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut admin = login_admin(&endpoint, &server).await;
    let mut moderator = login_moderator(&endpoint, &server).await;
    admin.join(1).await;

    for scope in [KickScope::Channel, KickScope::Server] {
        let reply = moderator.request(kick(admin.session_id, scope)).await;
        assert_eq!(code(reply), pb::ErrorCode::Forbidden);
    }
    let mut other = Client::login_existing(&endpoint, &server, "admin").await;
    let reply = other
        .request(kick(admin.session_id, KickScope::Channel))
        .await;
    assert_eq!(reply, OK);
    server.shutdown().await;
}

#[tokio::test]
async fn kick_refuses_bad_targets() {
    let (_dir, server) = start_server().await;
    set_channel_override(&server, 2, MEMBER, 0, VIEW_CHANNEL).await;
    let endpoint = client_endpoint(&server);
    let mut admin = login_admin(&endpoint, &server).await;
    let mut moderator = login_moderator(&endpoint, &server).await;
    let mut dj = Client::login(&endpoint, &server, "carol").await;

    let reply = moderator.request(kick(9999, KickScope::Server)).await;
    assert_eq!(code(reply), pb::ErrorCode::NotFound);
    let own = moderator.session_id;
    let reply = moderator.request(kick(own, KickScope::Server)).await;
    assert_eq!(code(reply), pb::ErrorCode::BadRequest);
    let reply = moderator
        .request(kick(dj.session_id, KickScope::Unspecified))
        .await;
    assert_eq!(code(reply), pb::ErrorCode::BadRequest);
    // Outside voice.
    let reply = moderator
        .request(kick(dj.session_id, KickScope::Channel))
        .await;
    assert_eq!(code(reply), pb::ErrorCode::NotFound);

    // In a channel the moderator cannot see: answered as if outside voice.
    let group = new_permission_group(&server, "DJ").await;
    set_channel_override(&server, 2, group, VIEW_CHANNEL, 0).await;
    add_to_group(&server, dj.user_id, group).await;
    server.reload_permissions().await.unwrap();
    dj.join(2).await;
    let reply = moderator
        .request(kick(dj.session_id, KickScope::Channel))
        .await;
    assert_eq!(code(reply), pb::ErrorCode::NotFound);
    let reply = admin.request(kick(dj.session_id, KickScope::Channel)).await;
    assert_eq!(reply, OK);
    server.shutdown().await;
}
