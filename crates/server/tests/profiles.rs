//! Profiles: personal message and picture of an account.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use vocal_protocol::pb::{self, ErrorCode, client_message::Body as C, server_message::Body as S};
use vocal_protocol::perm::VIEW_CHANNEL;
use vocal_server::db::Db;
use vocal_server::perm::{ADMINISTRATOR, EVERYONE};
use vocal_server::{Config, LoginGate, ServerHandle, ServerOptions, backup};

const OK: S = S::Ok(pb::Ok {});
const LOBBY: u64 = 1;
const MAX_AVATAR: usize = 64 * 1024;

fn set(message: Option<&str>, avatar: Option<&[u8]>) -> C {
    C::SetProfile(pb::SetProfile {
        personal_message: message.map(str::to_owned),
        avatar: avatar.map(<[u8]>::to_vec),
        display_name: None,
    })
}

fn set_name(name: &str) -> C {
    C::SetProfile(pb::SetProfile {
        display_name: Some(name.to_owned()),
        ..pb::SetProfile::default()
    })
}

/// Bytes that start as a JPEG; the server looks no further.
fn picture(fill: u8, len: usize) -> Vec<u8> {
    let mut bytes = vec![0xFF, 0xD8, 0xFF, 0xE0];
    bytes.resize(len, fill);
    bytes
}

fn hash(bytes: &[u8]) -> Vec<u8> {
    blake3::hash(bytes).as_bytes().to_vec()
}

fn code(reply: S) -> ErrorCode {
    match reply {
        S::Error(e) => e.code(),
        other => panic!("expected an error, got {other:?}"),
    }
}

async fn profiles(client: &mut Client, user_ids: &[u64]) -> Vec<pb::Profile> {
    let request = C::GetProfiles(pb::GetProfiles {
        user_ids: user_ids.to_vec(),
    });
    match client.request(request).await {
        S::Profiles(p) => p.profiles,
        other => panic!("expected Profiles, got {other:?}"),
    }
}

async fn list_members(client: &mut Client, channel_id: u64) -> Result<Vec<pb::Profile>, ErrorCode> {
    let request = C::ListMembers(pb::ListMembers { channel_id });
    match client.request(request).await {
        S::Profiles(p) => Ok(p.profiles),
        reply => Err(code(reply)),
    }
}

async fn own_profile(client: &mut Client) -> pb::Profile {
    let id = client.user_id;
    profiles(client, &[id]).await.remove(0)
}

async fn get_avatar(client: &mut Client, hash: Vec<u8>) -> S {
    client.request(C::GetAvatar(pb::GetAvatar { hash })).await
}

async fn disable(server: &ServerHandle, user_id: u64) {
    server
        .db()
        .call(move |conn| {
            conn.execute(
                "UPDATE users SET disabled = 1 WHERE id = ?1",
                [i64::try_from(user_id).unwrap()],
            )?;
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn profile_reaches_every_member() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut alice = Client::login(&endpoint, &server, "alice").await;
    let second = Client::login_existing(&endpoint, &server, "alice").await;
    let mut bob = Client::login(&endpoint, &server, "bob").await;
    let avatar = picture(1, 500);

    assert_eq!(alice.request(set(Some("Hi"), Some(&avatar))).await, OK);

    for session in [alice.session_id, second.session_id] {
        let state = bob
            .wait_voice_state(session, |s| !s.personal_message.is_empty())
            .await;
        assert_eq!(state.personal_message, "Hi");
        assert_eq!(state.avatar_hash, hash(&avatar));
        assert!(state.connected);
    }
    // Someone who signs in later finds it in the server state, and so does a new session.
    let conn = connect(&endpoint, &server).await.unwrap();
    let mut control = Control::open(&conn).await;
    create_user(&server, "carol").await;
    control.hello_and_login("carol", PASSWORD).await;
    let Some(S::ServerState(state)) = control.recv().await.unwrap().body else {
        panic!("expected ServerState");
    };
    let shown = state.members.iter().filter(|m| m.user_id == alice.user_id);
    assert!(shown.clone().count() == 2 && shown.clone().all(|m| m.personal_message == "Hi"));
    let third = Client::login_existing(&endpoint, &server, "alice").await;
    let state = bob.wait_voice_state(third.session_id, |_| true).await;
    assert_eq!(state.avatar_hash, hash(&avatar));
}

#[tokio::test]
async fn absent_field_is_unchanged_and_empty_one_removes() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut alice = Client::login(&endpoint, &server, "alice").await;
    let avatar = picture(1, 500);

    assert_eq!(alice.request(set(Some("Hi"), None)).await, OK);
    assert_eq!(alice.request(set(None, Some(&avatar))).await, OK);
    let profile = own_profile(&mut alice).await;
    assert_eq!(profile.display_name, "alice");
    assert_eq!(profile.personal_message, "Hi");
    assert_eq!(profile.avatar_hash, hash(&avatar));

    assert_eq!(alice.request(set(None, Some(b""))).await, OK);
    let profile = own_profile(&mut alice).await;
    assert_eq!(profile.personal_message, "Hi");
    assert!(profile.avatar_hash.is_empty());

    assert_eq!(alice.request(set(Some(""), None)).await, OK);
    assert!(own_profile(&mut alice).await.personal_message.is_empty());
}

#[tokio::test]
async fn display_name_replaces_the_username_everywhere() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut alice = Client::login(&endpoint, &server, "alice").await;
    let mut bob = Client::login(&endpoint, &server, "bob").await;

    assert_eq!(alice.request(set_name("  Alice du 44 ")).await, OK);
    bob.wait_voice_state(alice.session_id, |s| s.display_name == "Alice du 44")
        .await;
    // The rest of the profile is unchanged, and the account still signs in with its username.
    assert_eq!(alice.request(set(Some("Hi"), None)).await, OK);
    assert_eq!(own_profile(&mut alice).await.display_name, "Alice du 44");
    let second = Client::login_existing(&endpoint, &server, "alice").await;
    let state = bob.wait_voice_state(second.session_id, |_| true).await;
    assert_eq!(state.display_name, "Alice du 44");

    // Empty: the username again.
    assert_eq!(alice.request(set_name(" ")).await, OK);
    bob.wait_voice_state(alice.session_id, |s| s.display_name == "alice")
        .await;
    assert_eq!(own_profile(&mut alice).await.display_name, "alice");
}

#[tokio::test]
async fn display_name_is_checked() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut alice = Client::login(&endpoint, &server, "alice").await;

    let longest = "é".repeat(32);
    assert_eq!(alice.request(set_name(&longest)).await, OK);
    let too_long = "é".repeat(33);
    for refused in [
        too_long.as_str(),
        "two\nlines",
        "\u{202E}reversed",
        "\u{200B}",
        "\u{2800}\u{3164}",
    ] {
        let reply = alice.request(set_name(refused)).await;
        assert_eq!(code(reply), ErrorCode::BadRequest, "{refused:?}");
    }
    assert_eq!(own_profile(&mut alice).await.display_name, longest);
}

#[tokio::test]
async fn nobody_takes_the_name_of_someone_else() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut alice = Client::login(&endpoint, &server, "alice").await;
    let mut bob = Client::login(&endpoint, &server, "bob").await;
    let mut carol = Client::login(&endpoint, &server, "carol").await;
    assert_eq!(alice.request(set_name("Élise")).await, OK);

    // Neither the name shown nor the username, whatever the case and invisible characters.
    for refused in ["élise", "Alice", "al\u{200B}ice", "E\u{301}lise"] {
        let reply = bob.request(set_name(refused)).await;
        assert_eq!(code(reply), ErrorCode::BadRequest, "{refused:?}");
    }
    assert_eq!(own_profile(&mut bob).await.display_name, "bob");
    // One's own name may change case, and a name given up is free.
    assert_eq!(alice.request(set_name("ÉLISE")).await, OK);
    assert_eq!(alice.request(set_name("Alice")).await, OK);
    assert_eq!(carol.request(set_name("Élise")).await, OK);
}

#[tokio::test]
async fn personal_message_is_checked() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut alice = Client::login(&endpoint, &server, "alice").await;

    let longest = "é".repeat(80);
    let padded = format!("  {longest}  ");
    assert_eq!(alice.request(set(Some(&padded), None)).await, OK);
    assert_eq!(own_profile(&mut alice).await.personal_message, longest);

    let too_long = "é".repeat(81);
    for refused in [
        too_long.as_str(),
        "two\nlines",
        "ends with a line break\n",
        "two\u{2028}lines",
        "two\u{2029}paragraphs",
        "bell\u{7}",
        "tab\there",
        "c1\u{85}",
        "\u{202E}reversed",
        "\u{2066}isolated",
        "mark\u{200F}",
    ] {
        let reply = alice.request(set(Some(refused), None)).await;
        assert_eq!(code(reply), ErrorCode::BadRequest, "{refused:?}");
    }
    assert_eq!(own_profile(&mut alice).await.personal_message, longest);
}

#[tokio::test]
async fn avatar_is_checked() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut alice = Client::login(&endpoint, &server, "alice").await;

    let reply = alice
        .request(set(Some("kept out"), Some(&picture(1, MAX_AVATAR + 1))))
        .await;
    assert_eq!(code(reply), ErrorCode::TooLarge);
    for refused in [b"\x89PNG\r\n\x1a\n".as_slice(), b"\xFF\xD8", b"<svg/>"] {
        let reply = alice.request(set(Some("kept out"), Some(refused))).await;
        assert_eq!(code(reply), ErrorCode::BadRequest);
    }
    let profile = own_profile(&mut alice).await;
    assert!(profile.personal_message.is_empty() && profile.avatar_hash.is_empty());

    let largest = picture(1, MAX_AVATAR);
    assert_eq!(alice.request(set(None, Some(&largest))).await, OK);
}

#[tokio::test]
async fn profiles_of_absent_members() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut alice = Client::login(&endpoint, &server, "alice").await;
    let mut bob = Client::login(&endpoint, &server, "bob").await;
    assert_eq!(bob.request(set(Some("Away"), None)).await, OK);
    let (bob_id, bob_session) = (bob.user_id, bob.session_id);
    drop(bob);
    alice.wait_voice_state(bob_session, |s| !s.connected).await;

    let found = profiles(&mut alice, &[bob_id, 999, bob_id]).await;
    assert_eq!(found.len(), 1);
    assert_eq!(
        (found[0].user_id, found[0].personal_message.as_str()),
        (bob_id, "Away")
    );
    assert!(profiles(&mut alice, &[]).await.is_empty());

    let ids: Vec<u64> = (1..=100).collect();
    assert_eq!(profiles(&mut alice, &ids).await.len(), 2);
    let request = C::GetProfiles(pb::GetProfiles {
        user_ids: (1..=101).collect(),
    });
    assert_eq!(code(alice.request(request).await), ErrorCode::BadRequest);
}

#[tokio::test]
async fn profiles_need_a_signed_in_session() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    for body in [
        set(Some("Hi"), None),
        C::GetProfiles(pb::GetProfiles { user_ids: vec![1] }),
        C::GetAvatar(pb::GetAvatar { hash: vec![0; 32] }),
        C::ListMembers(pb::ListMembers { channel_id: LOBBY }),
    ] {
        let conn = connect(&endpoint, &server).await.unwrap();
        let mut control = Control::open(&conn).await;
        control.hello_ok().await;
        control.send(2, body).await;
        assert_closed_by_server(&conn).await;
    }
}

#[tokio::test]
async fn disabled_account_is_not_listed() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut alice = Client::login(&endpoint, &server, "alice").await;
    let mut bob = Client::login(&endpoint, &server, "bob").await;
    let avatar = picture(1, 500);
    assert_eq!(bob.request(set(None, Some(&avatar))).await, OK);
    disable(&server, bob.user_id).await;

    assert!(profiles(&mut alice, &[bob.user_id]).await.is_empty());
    let reply = get_avatar(&mut alice, hash(&avatar)).await;
    assert_eq!(code(reply), ErrorCode::NotFound);
}

#[tokio::test]
async fn members_of_a_channel_are_listed_present_or_not() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut alice = Client::login(&endpoint, &server, "alice").await;
    // Never connected.
    create_user(&server, "bob").await;
    let carol = Client::login(&endpoint, &server, "carol").await;
    disable(&server, carol.user_id).await;

    let listed = list_members(&mut alice, LOBBY).await.unwrap();
    let names: Vec<&str> = listed.iter().map(|p| p.display_name.as_str()).collect();
    assert_eq!(names, ["alice", "bob"]);
    assert_eq!(listed[0].user_id, alice.user_id);
}

#[tokio::test]
async fn members_who_cannot_see_the_channel_are_not_listed() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    create_user(&server, "bob").await;
    let root = create_user(&server, "root").await;
    add_to_group(&server, root, ADMINISTRATOR).await;
    set_channel_override(&server, LOBBY, EVERYONE, 0, VIEW_CHANNEL).await;
    let mut root = Client::login_existing(&endpoint, &server, "root").await;
    let mut bob = Client::login_existing(&endpoint, &server, "bob").await;

    let listed = list_members(&mut root, LOBBY).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].user_id, root.user_id);
    // A hidden channel answers like an unknown one.
    for channel in [LOBBY, 999] {
        let refused = list_members(&mut bob, channel).await;
        assert_eq!(refused, Err(ErrorCode::NotFound));
    }
}

#[tokio::test]
async fn get_avatar_by_hash() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut alice = Client::login(&endpoint, &server, "alice").await;
    let mut bob = Client::login(&endpoint, &server, "bob").await;
    let (first, second) = (picture(1, 500), picture(2, 700));
    // The same drawing for both: it stays while one of them shows it.
    assert_eq!(alice.request(set(None, Some(&first))).await, OK);
    assert_eq!(bob.request(set(None, Some(&first))).await, OK);

    let expected = S::Avatar(pb::Avatar {
        data: first.clone(),
    });
    assert_eq!(get_avatar(&mut bob, hash(&first)).await, expected);
    assert_eq!(alice.request(set(None, Some(&second))).await, OK);
    assert_eq!(get_avatar(&mut bob, hash(&first)).await, expected);
    assert_eq!(bob.request(set(None, Some(b""))).await, OK);
    let reply = get_avatar(&mut bob, hash(&first)).await;
    assert_eq!(code(reply), ErrorCode::NotFound);

    let reply = get_avatar(&mut bob, vec![0; 31]).await;
    assert_eq!(code(reply), ErrorCode::BadRequest);
}

#[tokio::test]
async fn profile_changes_are_limited() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut alice = Client::login(&endpoint, &server, "alice").await;
    let mut second = Client::login_existing(&endpoint, &server, "alice").await;
    let mut bob = Client::login(&endpoint, &server, "bob").await;

    // A refused change is not counted.
    let reply = alice.request(set(Some("a\nb"), None)).await;
    assert_eq!(code(reply), ErrorCode::BadRequest);
    for n in 0..5 {
        let message = n.to_string();
        assert_eq!(alice.request(set(Some(&message), None)).await, OK);
    }
    // The limit is the account's, not the session's.
    for client in [&mut alice, &mut second] {
        let reply = client.request(set(Some("5"), None)).await;
        assert_eq!(code(reply), ErrorCode::RateLimited);
    }
    assert_eq!(own_profile(&mut alice).await.personal_message, "4");
    assert_eq!(bob.request(set(Some("Hi"), None)).await, OK);
}

#[tokio::test]
async fn change_during_a_login_is_not_lost() {
    let dir = tempfile::tempdir().unwrap();
    let gate = Arc::new(LoginGate::default());
    let options = ServerOptions {
        login_gate: Some(gate.clone()),
        ..ServerOptions::default()
    };
    let config = Config::load(&write_config(dir.path())).unwrap();
    let server = vocal_server::start(config, options).await.unwrap();
    let endpoint = client_endpoint(&server);
    create_user(&server, "alice").await;
    gate.release.notify_one();
    let mut alice = Client::login_existing(&endpoint, &server, "alice").await;
    gate.reached.notified().await;

    // The second session has read the old profile and is not registered yet.
    let (login, ()) = tokio::join!(Client::login_existing(&endpoint, &server, "alice"), async {
        gate.reached.notified().await;
        assert_eq!(alice.request(set(Some("New"), None)).await, OK);
        gate.release.notify_one();
    });
    let state = tokio::time::timeout(
        Duration::from_secs(5),
        alice.wait_voice_state(login.session_id, |s| s.personal_message == "New"),
    )
    .await
    .unwrap();
    assert!(state.connected);
}

#[tokio::test]
async fn backup_keeps_profiles() {
    let (dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut alice = Client::login(&endpoint, &server, "alice").await;
    let avatar = picture(1, 500);
    assert_eq!(alice.request(set(Some("Hi"), Some(&avatar))).await, OK);
    let target = tempfile::tempdir().unwrap();
    let out = target.path().join("backup");
    let data = dir.path().join("data");
    backup::backup(&data, &out).unwrap();
    assert_eq!(alice.request(set(Some("Later"), Some(b""))).await, OK);
    server.shutdown().await;
    backup::restore(&data, &out).unwrap();

    let server = start_in(dir.path(), Duration::from_secs(10)).await;
    let endpoint = client_endpoint(&server);
    let mut alice = Client::login_existing(&endpoint, &server, "alice").await;
    let profile = own_profile(&mut alice).await;
    assert_eq!(profile.personal_message, "Hi");
    let expected = S::Avatar(pb::Avatar { data: avatar });
    assert_eq!(get_avatar(&mut alice, profile.avatar_hash).await, expected);
    server.shutdown().await;
}

#[tokio::test]
async fn phase_3_database_upgrades_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vocal.db");
    drop(Db::open(&path).unwrap());
    {
        // Back to the schema of phase 3 (migration 0006), with an account in it.
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "DROP TABLE avatars;
             ALTER TABLE users DROP COLUMN personal_message;
             PRAGMA user_version = 6;
             INSERT INTO users (username, password_hash, display_name, created_at)
             VALUES ('alice', 'x', 'alice', 0);",
        )
        .unwrap();
    }
    let db = Db::open(&path).unwrap();
    let message: String = db
        .call(
            |conn| Ok(conn.query_row("SELECT personal_message FROM users", [], |row| row.get(0))?),
        )
        .await
        .unwrap();
    assert_eq!(message, "");
}
