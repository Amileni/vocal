//! Channels from the database and permission enforcement (T2.5).

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use vocal_protocol::pb::{self, client_message, server_message};
use vocal_protocol::perm::{ALL, JOIN_VOICE, SPEAK, VIEW_CHANNEL};
use vocal_server::channels::{self, ChannelCommand};
use vocal_server::perm::{ADMINISTRATOR, MEMBER};
use vocal_server::{LoginGate, ServerHandle, ServerOptions, accounts, auth};

/// Adds or replaces an override of `group` on `channel`.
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

/// Logs in an existing account and returns its first `ServerState`.
async fn login_state(server: &ServerHandle, username: &str) -> pb::ServerState {
    let endpoint = client_endpoint(server);
    let conn = connect(&endpoint, server).await.unwrap();
    let mut control = Control::open(&conn).await;
    let msg = control.hello_and_login(username, PASSWORD).await;
    assert!(matches!(msg.body, Some(server_message::Body::AuthOk(_))));
    let Some(server_message::Body::ServerState(state)) = control.recv().await.unwrap().body else {
        panic!("expected ServerState");
    };
    state
}

async fn create_admin(server: &ServerHandle, username: &str) {
    accounts::create_user(server.db(), username, PASSWORD, &[ADMINISTRATOR])
        .await
        .unwrap();
}

/// Next `ServerState` event, skipping other events.
async fn next_server_state(client: &mut Client) -> pb::ServerState {
    loop {
        if let Some(server_message::Body::ServerState(state)) = client.next_event().await.body {
            return state;
        }
    }
}

const MEMBER_BITS: u32 = 0x1F;

#[tokio::test]
async fn state_lists_only_visible_channels() {
    let (_dir, server) = start_server().await;
    // Member cannot see "Low latency" and cannot speak in "Music".
    set_override(&server, 2, MEMBER, 0, VIEW_CHANNEL).await;
    set_override(&server, 3, MEMBER, 0, SPEAK).await;
    create_user(&server, "member").await;
    create_admin(&server, "admin").await;

    let state = login_state(&server, "member").await;
    let seen: Vec<(u64, &str, u32)> = state
        .channels
        .iter()
        .map(|c| (c.id, c.name.as_str(), c.my_permissions))
        .collect();
    assert_eq!(
        seen,
        vec![
            (1, "Lobby", MEMBER_BITS),
            (3, "Music", MEMBER_BITS & !SPEAK)
        ]
    );
    assert_eq!(state.channels[1].profile(), pb::AudioProfile::Music);

    let state = login_state(&server, "admin").await;
    assert_eq!(state.channels.len(), 3);
    assert!(state.channels.iter().all(|c| c.my_permissions == ALL));
    server.shutdown().await;
}

#[tokio::test]
async fn join_without_join_voice_is_forbidden() {
    let (_dir, server) = start_server().await;
    set_override(&server, 2, MEMBER, 0, VIEW_CHANNEL).await;
    set_override(&server, 3, MEMBER, 0, JOIN_VOICE).await;
    let endpoint = client_endpoint(&server);
    let mut member = Client::login(&endpoint, &server, "member").await;

    let join = |channel_id| client_message::Body::JoinVoice(pb::JoinVoice { channel_id });
    let code = |reply: server_message::Body| match reply {
        server_message::Body::Error(e) => e.code(),
        other => panic!("expected an error, got {other:?}"),
    };
    assert_eq!(
        code(member.request(join(3)).await),
        pb::ErrorCode::Forbidden
    );
    // A hidden channel looks like an unknown one.
    assert_eq!(code(member.request(join(2)).await), pb::ErrorCode::NotFound);
    assert_eq!(
        code(member.request(join(99)).await),
        pb::ErrorCode::NotFound
    );
    member.join(1).await;
    server.shutdown().await;
}

#[tokio::test]
async fn voice_without_speak_is_dropped() {
    let (_dir, server) = start_server().await;
    set_override(&server, 1, MEMBER, 0, SPEAK).await;
    let endpoint = client_endpoint(&server);
    let mut counters = server.relay_counters();
    let mut member = Client::login(&endpoint, &server, "member").await;
    create_admin(&server, "admin").await;
    let mut admin = Client::login_existing(&endpoint, &server, "admin").await;
    member.join(1).await;
    admin.join(1).await;

    member.send_voice(1, b"silenced");
    wait_counters(&mut counters, |c| c.dropped >= 1).await;
    admin.send_voice(2, b"allowed");
    assert_eq!(member.recv_voice().await.0.seq, 2);
    let relayed = *counters.borrow();
    assert_eq!(relayed.relayed, 1);
    server.shutdown().await;
}

#[tokio::test]
async fn losing_access_leaves_voice() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut member = Client::login(&endpoint, &server, "member").await;
    create_admin(&server, "admin").await;
    let mut admin = Client::login_existing(&endpoint, &server, "admin").await;
    member.join(1).await;
    let session = member.session_id;
    admin.wait_voice_state(session, |s| s.channel_id == 1).await;

    set_override(&server, 1, MEMBER, 0, VIEW_CHANNEL).await;
    server.reload_permissions().await.unwrap();

    member
        .wait_voice_state(session, |s| s.channel_id == 0)
        .await;
    let state = next_server_state(&mut member).await;
    assert!(state.channels.iter().all(|c| c.id != 1));
    admin.wait_voice_state(session, |s| s.channel_id == 0).await;
    let state = next_server_state(&mut admin).await;
    assert_eq!(state.channels.len(), 3);

    // Voice is no longer relayed and joining again is refused.
    let reply = member
        .request(client_message::Body::JoinVoice(pb::JoinVoice {
            channel_id: 1,
        }))
        .await;
    assert!(matches!(reply, server_message::Body::Error(e) if e.code() == pb::ErrorCode::NotFound));
    server.shutdown().await;
}

#[tokio::test]
async fn hidden_channel_hides_its_members() {
    let (_dir, server) = start_server().await;
    set_override(&server, 2, MEMBER, 0, VIEW_CHANNEL).await;
    let endpoint = client_endpoint(&server);
    let mut member = Client::login(&endpoint, &server, "member").await;
    create_admin(&server, "admin").await;
    let mut admin = Client::login_existing(&endpoint, &server, "admin").await;
    let session = admin.session_id;
    admin.join(2).await;

    // While the administrator is in the hidden channel, a new login of the member places it
    // outside any channel.
    let state = login_state(&server, "member").await;
    let shown = state
        .members
        .iter()
        .find(|m| m.session_id == session)
        .unwrap();
    assert_eq!(shown.channel_id, 0);

    // Then it moves to a visible channel: every event the member got in between hides
    // channel 2.
    admin.join(1).await;
    let mut seen = Vec::new();
    loop {
        if let Some(server_message::Body::VoiceState(event)) = member.next_event().await.body
            && event.session_id == session
        {
            seen.push(event.channel_id);
            if event.channel_id == 1 {
                break;
            }
        }
    }
    assert!(!seen.contains(&2), "hidden channel leaked: {seen:?}");
    assert!(
        seen.len() >= 3,
        "connection, hidden join and visible join: {seen:?}"
    );
    server.shutdown().await;
}

#[tokio::test]
async fn login_during_a_reload_gets_the_new_permissions() {
    let dir = tempfile::tempdir().unwrap();
    let gate = Arc::new(LoginGate::default());
    let config = vocal_server::Config::load(&write_config(dir.path())).unwrap();
    let options = ServerOptions {
        login_gate: Some(gate.clone()),
        ..ServerOptions::default()
    };
    let server = vocal_server::start(config, options).await.unwrap();
    create_user(&server, "member").await;

    // The login has read its permissions; the channel is hidden and reloaded before it
    // registers.
    let (state, ()) = tokio::join!(login_state(&server, "member"), async {
        gate.reached.notified().await;
        set_override(&server, 2, MEMBER, 0, VIEW_CHANNEL).await;
        server.reload_permissions().await.unwrap();
        gate.release.notify_one();
    });
    let ids: Vec<u64> = state.channels.iter().map(|c| c.id).collect();
    assert_eq!(ids, vec![1, 3]);
    server.shutdown().await;
}

#[tokio::test]
async fn badges_are_sent() {
    let (_dir, server) = start_server().await;
    server
        .db()
        .call(|conn| {
            conn.execute(
                "UPDATE groups SET color = 3368703, icon = 'star' WHERE id = 3",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let endpoint = client_endpoint(&server);
    let mut alice = Client::login(&endpoint, &server, "alice").await;
    create_admin(&server, "admin").await;
    let admin = Client::login_existing(&endpoint, &server, "admin").await;

    let event = alice
        .wait_voice_state(admin.session_id, |s| s.connected)
        .await;
    let names: Vec<&str> = event.badges.iter().map(|b| b.name.as_str()).collect();
    assert_eq!(names, vec!["Administrator"]);

    let state = login_state(&server, "admin").await;
    let alice_state = state
        .members
        .iter()
        .find(|m| m.session_id == alice.session_id)
        .unwrap();
    assert_eq!(
        alice_state.badges,
        vec![pb::Badge {
            group_id: MEMBER,
            name: "Member".into(),
            color: "#3366ff".into(),
            icon: "star".into(),
        }]
    );
    server.shutdown().await;
}

#[tokio::test]
async fn channel_tree_keeps_parent_and_position() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let add = |name: &str, parent_id| ChannelCommand::Add {
        name: name.into(),
        parent_id,
        profile: pb::AudioProfile::Eco,
        bitrate_kbps: 0,
    };
    assert_eq!(
        channels::run_command(&data, add("Games", 1)).await.unwrap(),
        "added channel 4"
    );
    channels::run_command(&data, add("Chess", 1)).await.unwrap();
    channels::run_command(&data, add("Night", 0)).await.unwrap();

    let server = start_in(dir.path(), Duration::from_secs(10)).await;
    create_user(&server, "member").await;
    let state = login_state(&server, "member").await;
    let tree: Vec<(u64, u64, &str, u32)> = state
        .channels
        .iter()
        .map(|c| (c.id, c.parent_id, c.name.as_str(), c.position))
        .collect();
    assert_eq!(
        tree,
        vec![
            (1, 0, "Lobby", 0),
            (4, 1, "Games", 0),
            (5, 1, "Chess", 1),
            (2, 0, "Low latency", 1),
            (3, 0, "Music", 2),
            (6, 0, "Night", 3),
        ]
    );
    server.shutdown().await;
}

#[tokio::test]
async fn channel_commands_edit_a_stopped_server() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let run = |command| channels::run_command(&data, command);

    let list = run(ChannelCommand::List).await.unwrap();
    assert!(
        list.contains("Lobby") && list.contains("(low-latency)"),
        "{list}"
    );
    run(ChannelCommand::Add {
        name: "Sub".into(),
        parent_id: 1,
        profile: pb::AudioProfile::Voice,
        bitrate_kbps: 0,
    })
    .await
    .unwrap();
    run(ChannelCommand::Rename {
        id: 3,
        name: "Concerts".into(),
    })
    .await
    .unwrap();
    let list = run(ChannelCommand::List).await.unwrap();
    assert!(
        list.contains("Concerts") && !list.contains("Music"),
        "{list}"
    );
    assert!(
        list.contains("    Sub"),
        "sub-channels are indented:\n{list}"
    );

    // Removing a channel removes its sub-channels.
    run(ChannelCommand::Remove { id: 1 }).await.unwrap();
    let list = run(ChannelCommand::List).await.unwrap();
    assert!(!list.contains("Lobby") && !list.contains("Sub"), "{list}");

    let error = run(ChannelCommand::Remove { id: 1 }).await.unwrap_err();
    assert!(
        error.to_string().contains("no channel with id 1"),
        "{error}"
    );
    let error = run(ChannelCommand::Rename {
        id: 2,
        name: String::new(),
    })
    .await
    .unwrap_err();
    assert!(error.to_string().contains("channel name"), "{error}");
    let error = run(ChannelCommand::Add {
        name: "Orphan".into(),
        parent_id: 42,
        profile: pb::AudioProfile::Voice,
        bitrate_kbps: 0,
    })
    .await
    .unwrap_err();
    assert!(error.to_string().contains("42"), "{error}");
}

#[tokio::test]
async fn channel_commands_refused_while_the_server_runs() {
    let (dir, server) = start_server().await;
    let data = dir.path().join("data");
    let error = channels::run_command(&data, ChannelCommand::List)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("running"), "{error}");
    server.shutdown().await;
    channels::run_command(&data, ChannelCommand::List)
        .await
        .unwrap();
}

#[tokio::test]
async fn second_server_on_the_same_data_dir_is_refused() {
    let (dir, server) = start_server().await;
    let config = vocal_server::Config::load(&write_config(dir.path())).unwrap();
    let error = vocal_server::start(config, vocal_server::ServerOptions::default())
        .await
        .err()
        .expect("a second server started");
    assert!(error.to_string().contains("running"), "{error}");
    server.shutdown().await;
}

#[tokio::test]
async fn reload_closes_disabled_accounts_and_revoked_tokens() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let disabled = Client::login(&endpoint, &server, "disabled").await;
    let revoked = Client::login(&endpoint, &server, "revoked").await;
    let mut kept = Client::login(&endpoint, &server, "kept").await;

    let user_id = disabled.user_id;
    let token = auth::token_hash(&revoked.token);
    server
        .db()
        .call(move |conn| {
            conn.execute(
                "UPDATE users SET disabled = 1 WHERE id = ?1",
                [i64::try_from(user_id).unwrap()],
            )?;
            accounts::revoke_session(conn, &token)?;
            Ok(())
        })
        .await
        .unwrap();
    server.reload_permissions().await.unwrap();

    assert_closed_by_server(&disabled.conn).await;
    assert_closed_by_server(&revoked.conn).await;
    next_server_state(&mut kept).await;
    kept.join(1).await;
    server.shutdown().await;
}

#[tokio::test]
async fn channel_bitrate_reaches_the_members() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let run = |command| channels::run_command(&data, command);
    run(ChannelCommand::Bitrate { id: 1, kbps: 128 })
        .await
        .unwrap();
    run(ChannelCommand::Add {
        name: "Concerts".into(),
        parent_id: 0,
        profile: pb::AudioProfile::Music,
        bitrate_kbps: 256,
    })
    .await
    .unwrap();
    for kbps in [15, 385] {
        let error = run(ChannelCommand::Bitrate { id: 1, kbps }).await;
        assert!(error.unwrap_err().to_string().contains("16 to 384"));
    }
    let error = run(ChannelCommand::Bitrate { id: 9, kbps: 64 }).await;
    assert!(error.unwrap_err().to_string().contains("no channel"));
    let list = run(ChannelCommand::List).await.unwrap();
    assert!(
        list.contains("(voice, 128 kb/s)") && list.contains("(music)"),
        "{list}"
    );

    let server = start_in(dir.path(), Duration::from_secs(10)).await;
    create_user(&server, "member").await;
    let state = login_state(&server, "member").await;
    let bitrates: Vec<(u64, u32)> = state
        .channels
        .iter()
        .map(|c| (c.id, c.bitrate_kbps))
        .collect();
    assert_eq!(bitrates, vec![(1, 128), (2, 0), (3, 0), (4, 256)]);
    server.shutdown().await;
}

/// Sends an administration request; `None` for `Ok`, else the error code.
async fn admin_request(client: &mut Client, body: client_message::Body) -> Option<pb::ErrorCode> {
    match client.request(body).await {
        server_message::Body::Ok(_) => None,
        server_message::Body::Error(error) => Some(error.code()),
        other => panic!("unexpected reply {other:?}"),
    }
}

fn create(parent_id: u64, name: &str, profile: pb::AudioProfile) -> client_message::Body {
    client_message::Body::CreateChannel(pb::CreateChannel {
        parent_id,
        name: name.to_owned(),
        profile: profile.into(),
        bitrate_kbps: 96,
    })
}

/// An update that leaves the profile's own bitrate.
fn update(channel_id: u64, name: &str, profile: i32) -> client_message::Body {
    client_message::Body::UpdateChannel(pb::UpdateChannel {
        channel_id,
        name: name.to_owned(),
        profile,
        bitrate_kbps: 0,
    })
}

fn delete(channel_id: u64) -> client_message::Body {
    client_message::Body::DeleteChannel(pb::DeleteChannel { channel_id })
}

#[tokio::test]
async fn managing_channels_needs_manage_channels() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut member = Client::login(&endpoint, &server, "member").await;
    for body in [
        create(0, "Games", pb::AudioProfile::Voice),
        update(1, "Mine", 0),
        delete(1),
    ] {
        assert_eq!(
            admin_request(&mut member, body).await,
            Some(pb::ErrorCode::Forbidden)
        );
    }
    let state = login_state(&server, "member").await;
    assert_eq!(state.channels.len(), 3);
    assert!(state.channels.iter().any(|c| c.name == "Lobby"));
    server.shutdown().await;
}

#[tokio::test]
async fn channel_changes_reach_everyone_at_once() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut member = Client::login(&endpoint, &server, "member").await;
    create_admin(&server, "admin").await;
    let mut admin = Client::login_existing(&endpoint, &server, "admin").await;

    let body = create(1, " Games ", pb::AudioProfile::LowLatency);
    assert_eq!(admin_request(&mut admin, body).await, None);
    let state = next_server_state(&mut member).await;
    let games = state.channels.iter().find(|c| c.name == "Games").unwrap();
    assert_eq!(games.parent_id, 1);
    assert_eq!(games.profile(), pb::AudioProfile::LowLatency);
    assert_eq!(games.my_permissions, MEMBER_BITS);
    assert_eq!(games.bitrate_kbps, 96);

    let body = update(games.id, "Movies", pb::AudioProfile::Music.into());
    assert_eq!(admin_request(&mut admin, body).await, None);
    let state = next_server_state(&mut member).await;
    let movies = state.channels.iter().find(|c| c.id == games.id).unwrap();
    assert_eq!(movies.name, "Movies");
    assert_eq!(movies.profile(), pb::AudioProfile::Music);
    assert_eq!(movies.parent_id, 1);
    assert_eq!(movies.bitrate_kbps, 0);

    // Deleting the parent deletes the sub-channel, and whoever is there leaves voice.
    member.join(games.id).await;
    let session = member.session_id;
    assert_eq!(admin_request(&mut admin, delete(1)).await, None);
    member
        .wait_voice_state(session, |s| s.channel_id == 0)
        .await;
    let state = next_server_state(&mut member).await;
    assert!(state.channels.iter().all(|c| c.id != 1 && c.id != games.id));
    server.shutdown().await;
}

#[tokio::test]
async fn sub_channels_have_no_sub_channels() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    create_admin(&server, "admin").await;
    // Made before the limit: Lobby > 4 > 5.
    server
        .db()
        .call(|conn| {
            conn.execute_batch(
                "INSERT INTO channels (id, parent_id, name, position, profile)
                 VALUES (4, 1, 'Games', 0, 0), (5, 4, 'Chess', 0, 0)",
            )?;
            Ok(())
        })
        .await
        .unwrap();
    server.reload_permissions().await.unwrap();
    let mut admin = Client::login_existing(&endpoint, &server, "admin").await;
    let voice = pb::AudioProfile::Voice;

    for parent in [4, 5] {
        assert_eq!(
            admin_request(&mut admin, create(parent, "Deeper", voice)).await,
            Some(pb::ErrorCode::BadRequest)
        );
    }
    assert_eq!(
        admin_request(&mut admin, create(1, "Beside", voice)).await,
        None
    );
    // The deeper one stays, and can still be changed.
    assert_eq!(admin_request(&mut admin, update(5, "Go", 0)).await, None);
    let state = login_state(&server, "admin").await;
    let kept = state.channels.iter().find(|c| c.id == 5).unwrap();
    assert_eq!((kept.name.as_str(), kept.parent_id), ("Go", 4));
    server.shutdown().await;
}

#[tokio::test]
async fn invalid_channel_changes_are_refused() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    create_admin(&server, "admin").await;
    let mut admin = Client::login_existing(&endpoint, &server, "admin").await;
    let voice = pb::AudioProfile::Voice;
    let too_much = client_message::Body::UpdateChannel(pb::UpdateChannel {
        channel_id: 1,
        name: "Lobby".to_owned(),
        profile: voice.into(),
        bitrate_kbps: 385,
    });
    for (body, code) in [
        (too_much, pb::ErrorCode::BadRequest),
        (create(0, "  ", voice), pb::ErrorCode::BadRequest),
        (create(99, "Games", voice), pb::ErrorCode::NotFound),
        (update(1, "a\nb", 0), pb::ErrorCode::BadRequest),
        (update(1, "Lobby", 42), pb::ErrorCode::BadRequest),
        (update(99, "Games", 0), pb::ErrorCode::NotFound),
        (delete(99), pb::ErrorCode::NotFound),
    ] {
        assert_eq!(admin_request(&mut admin, body).await, Some(code));
    }
    server.shutdown().await;
}

/// An id used again would show a new channel the events of the old one, and leave offline
/// devices in the old one's encrypted group.
#[tokio::test]
async fn a_deleted_channel_id_is_never_used_again() {
    let (_dir, server) = start_server().await;
    let (first, second, events) = server
        .db()
        .call(|conn| {
            let voice = pb::AudioProfile::Voice;
            let first = channels::add(conn, "Games", 0, voice, 0).unwrap();
            conn.execute(
                "INSERT INTO events (channel_id, kind, message_id, created_at)
                 VALUES (?1, 'message', 1, 0)",
                [i64::try_from(first).unwrap()],
            )?;
            channels::remove(conn, first).unwrap();
            let second = channels::add(conn, "Movies", 0, voice, 0).unwrap();
            let events: i64 = conn.query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0))?;
            Ok((first, second, events))
        })
        .await
        .unwrap();
    assert!(second > first, "{second} after {first}");
    assert_eq!(events, 0);
    server.shutdown().await;
}
