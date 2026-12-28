//! Attachments between real clients and a real server (T3.8): encrypted upload and download,
//! the type checked again on arrival, upload pacing and cancellation.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use image::ImageEncoder;
use vocal_client_core::{ChatBody, ClientError, Draft, OutgoingFile, Pacer, Preview, Progress};
use vocal_e2e::E2eError;
use vocal_protocol::pb;

const KIB: usize = 1024;

fn photo() -> Vec<u8> {
    let image = image::RgbImage::from_fn(64, 32, |x, y| image::Rgb([x as u8 * 4, y as u8 * 8, 99]));
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90)
        .write_image(image.as_raw(), 64, 32, image::ExtendedColorType::Rgb8)
        .unwrap();
    out
}

/// Bytes no type is detected in.
fn opaque(len: usize, seed: u32) -> Vec<u8> {
    let mut state = seed;
    (0..len)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 24) as u8
        })
        .collect()
}

fn file(name: &str, bytes: Vec<u8>) -> OutgoingFile {
    OutgoingFile {
        name: name.to_owned(),
        bytes,
    }
}

fn with_files(text: &str, files: Vec<OutgoingFile>) -> Draft {
    Draft {
        text: text.to_owned(),
        files,
        ..Draft::default()
    }
}

/// The attachments of a message as a reader sees it.
async fn attachments(chatter: &mut Chatter, id: u64, text: &str) -> Vec<pb::ContentAttachment> {
    let item = chatter.hears(id, text).await;
    let ChatBody::Content(content) = item.body else {
        panic!("{:?}", item.body)
    };
    content.attachments
}

fn files_dir(server: &TestServer) -> PathBuf {
    server.dir.path().join("data").join("files")
}

fn entries(dir: &std::path::Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap())
        .filter(|e| e.file_type().unwrap().is_file())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect()
}

#[tokio::test]
async fn attachments_round_trip_and_type_is_checked_again() {
    let server = TestServer::start().await;
    let stores = tempfile::tempdir().unwrap();
    let alice = Chatter::join(&server, "alice", stores.path()).await;
    let mut bob = Chatter::join(&server, "bob", stores.path()).await;
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>"#;

    let id = alice
        .client
        .send_message(
            LOBBY,
            with_files(
                "look",
                // A JPEG named like a PNG; an SVG named like a picture.
                vec![file("photo.png", photo()), file("cat.svg", svg.to_vec())],
            ),
        )
        .await
        .unwrap();

    let attachments = attachments(&mut bob, id, "look").await;
    assert_eq!(attachments.len(), 2);
    let jpeg = &attachments[0];
    assert_eq!(jpeg.name, "photo.png");
    assert_eq!(jpeg.mime, "image/jpeg");
    assert_eq!((jpeg.width, jpeg.height), (64, 32));
    assert!(!jpeg.animated);
    assert_ne!(jpeg.thumbnail_file_id, 0);

    let received = bob.client.download_file(jpeg).await.unwrap();
    assert_eq!(received.mime, "image/jpeg");
    assert_eq!(received.bytes.len() as u64, jpeg.size);
    assert_eq!(
        received.preview,
        Preview::Still {
            mime: "image/jpeg",
            width: 64,
            height: 32
        }
    );
    let thumbnail = bob.client.download_thumbnail(jpeg).await.unwrap().unwrap();
    assert_eq!(vocal_e2e::media::detect_mime(&thumbnail), "image/webp");

    // A claimed type is never trusted: the bytes decide.
    let mut claimed = jpeg.clone();
    claimed.mime = "text/html".to_owned();
    let received = bob.client.download_file(&claimed).await.unwrap();
    assert_eq!(received.mime, "image/jpeg");

    let svg_attachment = &attachments[1];
    assert_eq!(svg_attachment.thumbnail_file_id, 0);
    let received = bob.client.download_file(svg_attachment).await.unwrap();
    assert_eq!(received.bytes, svg);
    assert_eq!(received.preview, Preview::None);
    assert_eq!(
        bob.client.download_thumbnail(svg_attachment).await.unwrap(),
        None
    );

    // The server holds ciphertext under BLAKE3 names only: no name, no plaintext.
    for name in entries(&files_dir(&server)) {
        assert_eq!(name.len(), 64);
        let stored = std::fs::read(files_dir(&server).join(name)).unwrap();
        assert!(!stored.windows(4).any(|w| w == b"<svg"));
    }
}

#[tokio::test]
async fn received_file_with_wrong_key_or_hash_fails() {
    let server = TestServer::start().await;
    let stores = tempfile::tempdir().unwrap();
    let alice = Chatter::join(&server, "alice", stores.path()).await;
    let mut bob = Chatter::join(&server, "bob", stores.path()).await;
    let id = alice
        .client
        .send_message(
            LOBBY,
            with_files("doc", vec![file("a.bin", opaque(3000, 1))]),
        )
        .await
        .unwrap();
    let attachment = attachments(&mut bob, id, "doc").await.remove(0);
    assert!(bob.client.download_file(&attachment).await.is_ok());

    let mut wrong_key = attachment.clone();
    wrong_key.file_key[0] ^= 1;
    assert!(matches!(
        bob.client.download_file(&wrong_key).await,
        Err(ClientError::E2e(E2eError::Decrypt))
    ));
    let mut wrong_size = attachment.clone();
    wrong_size.size += 1;
    assert!(matches!(
        bob.client.download_file(&wrong_size).await,
        Err(ClientError::E2e(E2eError::Decrypt))
    ));
    let mut short_key = attachment.clone();
    short_key.file_key.truncate(16);
    assert!(matches!(
        bob.client.download_file(&short_key).await,
        Err(ClientError::E2e(E2eError::BadKey))
    ));
    // Another file of the channel under this file's key: the tag does not match.
    let other = alice
        .client
        .send_message(
            LOBBY,
            with_files("other", vec![file("b.bin", opaque(3000, 2))]),
        )
        .await
        .unwrap();
    let mut swapped = attachments(&mut bob, other, "other").await.remove(0);
    swapped.file_key = attachment.file_key.clone();
    assert!(matches!(
        bob.client.download_file(&swapped).await,
        Err(ClientError::E2e(E2eError::Decrypt))
    ));
    // The connection is still fine.
    assert!(bob.client.download_file(&attachment).await.is_ok());
}

/// Alice again, with this upload pacer.
async fn paced(alice: Chatter, pacer: Arc<Pacer>) -> Chatter {
    let mut options = alice.options.clone();
    alice.close().await;
    if let Some(chat) = options.chat.as_mut() {
        chat.upload_pacer = pacer;
    }
    let mut alice = Chatter::connect(options).await;
    alice.until_ready().await;
    alice
}

/// The page of messages shown after signing in asks for all its pictures together, more than
/// the server's file streams on one connection.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_downloads_at_once_all_succeed() {
    let server = TestServer::start().await;
    let stores = tempfile::tempdir().unwrap();
    let alice = Chatter::join(&server, "alice", stores.path()).await;
    let mut bob = Chatter::join(&server, "bob", stores.path()).await;
    let sent: Vec<OutgoingFile> = (0..10u32)
        .map(|i| file(&format!("{i}"), opaque(100 * KIB, 20 + i)))
        .collect();
    let id = alice
        .client
        .send_message(LOBBY, with_files("album", sent.clone()))
        .await
        .unwrap();
    let attachments = attachments(&mut bob, id, "album").await;
    assert_eq!(attachments.len(), sent.len());

    let client = Arc::new(bob.client);
    let downloads: Vec<_> = attachments
        .into_iter()
        .map(|attachment| {
            let client = client.clone();
            tokio::spawn(async move { client.download_file(&attachment).await })
        })
        .collect();
    for (download, sent) in downloads.into_iter().zip(sent) {
        assert!(download.await.unwrap().unwrap().bytes == sent.bytes);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn upload_is_paced() {
    let server = TestServer::start().await;
    let stores = tempfile::tempdir().unwrap();
    let alice = Chatter::join(&server, "alice", stores.path()).await;
    let pacer = Arc::new(Pacer::new(512 * KIB as u64));
    let alice = paced(alice, pacer).await;

    // One file of 512 KiB: about a second (a quarter second of burst).
    let started = Instant::now();
    alice
        .client
        .send_message(
            LOBBY,
            with_files("one", vec![file("a", opaque(512 * KIB, 3))]),
        )
        .await
        .unwrap();
    let one = started.elapsed();
    assert!(one >= Duration::from_millis(650), "{one:?}");

    // Two messages at once share the same limit: about twice as long together.
    let started = Instant::now();
    let (a, b) = tokio::join!(
        alice.client.send_message(
            LOBBY,
            with_files("a", vec![file("a", opaque(512 * KIB, 4))])
        ),
        alice.client.send_message(
            LOBBY,
            with_files("b", vec![file("b", opaque(512 * KIB, 5))])
        ),
    );
    a.unwrap();
    b.unwrap();
    let both = started.elapsed();
    assert!(both >= Duration::from_millis(1700), "{both:?}");
    assert!(both < Duration::from_secs(6), "{both:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancelling_stops_the_upload() {
    let server = TestServer::start().await;
    let stores = tempfile::tempdir().unwrap();
    let alice = Chatter::join(&server, "alice", stores.path()).await;
    let alice = paced(alice, Arc::new(Pacer::new(64 * KIB as u64))).await;
    let temp = files_dir(&server).join("tmp");

    let sending = alice.client.send_message(
        LOBBY,
        with_files("big", vec![file("big", opaque(1024 * KIB, 6))]),
    );
    let cancelled = tokio::time::timeout(Duration::from_millis(800), sending).await;
    assert!(cancelled.is_err(), "the upload should still be running");

    // The server drops the partial file at once, and nothing was stored or sent.
    let deadline = Instant::now() + Duration::from_secs(5);
    while !entries(&temp).is_empty() {
        assert!(
            Instant::now() < deadline,
            "partial upload kept: {:?}",
            entries(&temp)
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(entries(&files_dir(&server)).is_empty());
    assert!(alice.lobby().await.is_empty());
    // The connection still works.
    alice
        .client
        .send_message(LOBBY, with_files("small", vec![file("s", opaque(1000, 7))]))
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn upload_progress_is_reported() {
    let server = TestServer::start().await;
    let stores = tempfile::tempdir().unwrap();
    let alice = Chatter::join(&server, "alice", stores.path()).await;
    let alice = paced(alice, Arc::new(Pacer::new(256 * KIB as u64))).await;
    let progress = Progress::default();
    assert_eq!((progress.sent(), progress.total()), (0, 0));

    let watch = progress.clone();
    let seen = tokio::spawn(async move {
        let mut seen = Vec::new();
        for _ in 0..40 {
            seen.push(watch.sent());
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        seen
    });
    let draft = with_files(
        "two",
        vec![
            file("a", opaque(300 * KIB, 8)),
            file("b", opaque(200 * KIB, 9)),
        ],
    );
    alice
        .client
        .send_message_with_progress(LOBBY, draft, progress.clone())
        .await
        .unwrap();
    assert_eq!(progress.total(), 500 * KIB as u64);
    assert_eq!(progress.sent(), progress.total());
    let seen = seen.await.unwrap();
    assert!(
        seen.iter().any(|&s| s > 0 && s < 500 * KIB as u64),
        "no progress in between: {seen:?}"
    );
    assert!(seen.windows(2).all(|w| w[0] <= w[1]), "{seen:?}");
}

#[tokio::test]
async fn opaque_upload_needs_no_chat_and_is_stored() {
    let server = TestServer::start().await;
    let (client, _events) = connect(server.options("alice").await).await;
    let blob = opaque(100 * KIB, 10);
    let file_id = client
        .upload_blob(LOBBY, &blob, &Pacer::new(0))
        .await
        .unwrap();
    assert!(file_id > 0);
    assert_eq!(entries(&files_dir(&server)).len(), 1);
    // Over the server's limit: refused before any byte is sent.
    let too_big = vec![0u8; 26 * 1024 * KIB];
    assert!(
        client
            .upload_blob(LOBBY, &too_big, &Pacer::new(0))
            .await
            .is_err()
    );
    client.close().await;
}
