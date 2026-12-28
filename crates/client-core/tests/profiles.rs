//! Profiles against a real server (T3.5.2).

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::*;
use vocal_client_core::{Client, ClientError, ClientEvent, Crop, ProfileChange, prepare_avatar};
use vocal_protocol::pb;

fn jpeg(side: u32, color: [u8; 3]) -> Vec<u8> {
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90)
        .encode_image(&image::RgbImage::from_pixel(side, side, image::Rgb(color)))
        .unwrap();
    out
}

fn hash(bytes: &[u8]) -> [u8; 32] {
    *blake3::hash(bytes).as_bytes()
}

fn message(text: &str) -> ProfileChange {
    ProfileChange {
        personal_message: Some(text.to_owned()),
        ..ProfileChange::default()
    }
}

fn picture(bytes: Vec<u8>) -> ProfileChange {
    ProfileChange {
        avatar: Some(bytes),
        ..ProfileChange::default()
    }
}

async fn own(client: &Client) -> pb::Profile {
    let id = client.user_id().unwrap();
    client.profiles(&[id]).await.unwrap().remove(0)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_profile_is_set_seen_and_removed() {
    let server = TestServer::start().await;
    let (alice, _alice_events) = connect(server.options("alice").await).await;
    let (bob, mut bob_events) = connect(server.options("bob").await).await;

    let photo = jpeg(400, [200, 60, 20]);
    let avatar = prepare_avatar(
        &photo,
        Crop {
            x: 10,
            y: 20,
            side: 300,
        },
    )
    .unwrap();
    alice
        .set_profile(ProfileChange {
            personal_message: Some("  Headset on ".to_owned()),
            avatar: Some(avatar.clone()),
            display_name: Some("Alice du 44".to_owned()),
        })
        .await
        .unwrap();

    // Bob is told, and gets the picture.
    let seen = loop {
        if let ClientEvent::Member(member) = next_event(&mut bob_events).await
            && !member.avatar_hash.is_empty()
        {
            break member;
        }
    };
    assert_eq!(seen.personal_message, "Headset on");
    assert_eq!(seen.display_name, "Alice du 44");
    assert_eq!(seen.avatar_hash, hash(&avatar));
    assert_eq!(bob.avatar(hash(&avatar)).await.unwrap(), avatar);

    // A change leaves the other part alone; an empty value removes.
    alice.set_profile(message("")).await.unwrap();
    let profile = own(&alice).await;
    assert_eq!(profile.personal_message, "");
    assert_eq!(profile.avatar_hash, hash(&avatar));
    alice.set_profile(picture(Vec::new())).await.unwrap();
    assert!(own(&alice).await.avatar_hash.is_empty());
    assert!(matches!(
        bob.avatar(hash(&avatar)).await,
        Err(ClientError::Server {
            code: pb::ErrorCode::NotFound,
            ..
        })
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_picture_that_cannot_be_shown_is_refused() {
    let server = TestServer::start().await;
    let (alice, _events) = connect(server.options("alice").await).await;
    // The server only looks at the first bytes: another client may send any JPEG.
    let large = jpeg(400, [1, 2, 3]);
    alice.set_profile(picture(large.clone())).await.unwrap();
    assert!(matches!(
        alice.avatar(hash(&large)).await,
        Err(ClientError::BadAvatar)
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_message_does_not_turn_profiles_off() {
    let server = TestServer::start().await;
    let (alice, _events) = connect(server.options("alice").await).await;
    assert!(matches!(
        alice.set_profile(message("two\nlines")).await,
        Err(ClientError::Server {
            code: pb::ErrorCode::BadRequest,
            ..
        })
    ));
    alice.set_profile(message("one line")).await.unwrap();
    assert_eq!(own(&alice).await.personal_message, "one line");
}

#[tokio::test(flavor = "multi_thread")]
async fn more_than_100_accounts_take_several_requests() {
    let server = TestServer::start().await;
    let (alice, _events) = connect(server.options("alice").await).await;
    let me = alice.user_id().unwrap();
    let ids: Vec<u64> = (1000..1150).chain([me]).collect();
    let found = alice.profiles(&ids).await.unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].user_id, me);
    assert_eq!(found[0].display_name, "alice");
}
