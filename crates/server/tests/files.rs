//! File streams (T3.7): upload checks, download permissions, quota, erasure and pacing.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::e2e::E2e;
use common::*;
use quinn::Connection;
use tempfile::TempDir;
use vocal_protocol::pb::{self, client_message::Body as C, server_message::Body as S};
use vocal_protocol::perm::{ATTACH_FILES, VIEW_CHANNEL};
use vocal_protocol::{FrameDecoder, encode_frame};
use vocal_server::{Config, ServerHandle, ServerOptions};

const LOBBY: u64 = 1;
const MUSIC: u64 = 3;
const MIB: usize = 1024 * 1024;

/// A server with these extra configuration lines.
async fn start_with(extra: &str) -> (TempDir, ServerHandle) {
    let dir = tempfile::tempdir().unwrap();
    let path = write_config(dir.path());
    let mut text = std::fs::read_to_string(&path).unwrap();
    text.push_str(extra);
    std::fs::write(&path, text).unwrap();
    let config = Config::load(&path).unwrap();
    let server = vocal_server::start(config, ServerOptions::default())
        .await
        .unwrap();
    (dir, server)
}

fn files_dir(dir: &TempDir) -> PathBuf {
    dir.path().join("data/files")
}

/// Names of the files (not folders) in the files directory.
fn stored(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap())
        .filter(|e| e.file_type().unwrap().is_file())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn bytes(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
        .collect()
}

async fn write_request(send: &mut quinn::SendStream, kind: u8, body: C) {
    let mut frame = vec![kind];
    encode_frame(
        &pb::ClientMessage {
            request_id: 0,
            body: Some(body),
        },
        &mut frame,
    )
    .unwrap();
    send.write_all(&frame).await.unwrap();
}

async fn read_reply(recv: &mut quinn::RecvStream) -> Option<S> {
    let mut length = [0u8; 4];
    tokio::time::timeout(STEP, recv.read_exact(&mut length))
        .await
        .unwrap()
        .ok()?;
    let mut frame = length.to_vec();
    frame.resize(4 + u32::from_be_bytes(length) as usize, 0);
    recv.read_exact(&mut frame[4..]).await.ok()?;
    let mut decoder = FrameDecoder::new();
    decoder.push(&frame);
    decoder.next::<pb::ServerMessage>().unwrap().unwrap().body
}

/// What the client says about the upload, and what it sends.
struct Upload<'a> {
    channel_id: u64,
    size: u64,
    blake3: [u8; 32],
    body: &'a [u8],
}

impl<'a> Upload<'a> {
    fn of(body: &'a [u8]) -> Self {
        Self {
            channel_id: LOBBY,
            size: body.len() as u64,
            blake3: *blake3::hash(body).as_bytes(),
            body,
        }
    }
}

/// Runs an upload; the error code if the server refuses it, before or after the bytes.
async fn upload(conn: &Connection, upload: Upload<'_>) -> Result<u64, pb::ErrorCode> {
    let (mut send, mut recv) = conn.open_bi().await.unwrap();
    write_request(
        &mut send,
        0x02,
        C::UploadRequest(pb::UploadRequest {
            channel_id: upload.channel_id,
            size: upload.size,
            blake3: upload.blake3.to_vec(),
        }),
    )
    .await;
    match read_reply(&mut recv).await.unwrap() {
        S::UploadAccepted(_) => {}
        S::Error(e) => return Err(e.code()),
        other => panic!("unexpected {other:?}"),
    }
    // The server may stop reading once it has refused.
    let _ = send.write_all(upload.body).await;
    let _ = send.finish();
    match read_reply(&mut recv).await.unwrap() {
        S::UploadDone(done) => Ok(done.file_id),
        S::Error(e) => Err(e.code()),
        other => panic!("unexpected {other:?}"),
    }
}

async fn download(conn: &Connection, file_id: u64) -> Result<Vec<u8>, pb::ErrorCode> {
    let (mut send, mut recv) = conn.open_bi().await.unwrap();
    write_request(
        &mut send,
        0x03,
        C::DownloadRequest(pb::DownloadRequest { file_id }),
    )
    .await;
    let _ = send.finish();
    let size = match read_reply(&mut recv).await.unwrap() {
        S::DownloadHeader(header) => header.size,
        S::Error(e) => return Err(e.code()),
        other => panic!("unexpected {other:?}"),
    };
    let body = tokio::time::timeout(Duration::from_secs(30), recv.read_to_end(64 * MIB))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(body.len() as u64, size);
    Ok(body)
}

fn message_id(reply: &S) -> u64 {
    match reply {
        S::MessageEvent(pb::MessageEvent {
            event: Some(pb::message_event::Event::Message(m)),
            ..
        }) => m.id,
        other => panic!("expected a message, got {other:?}"),
    }
}

#[tokio::test]
async fn upload_checks_size_and_blake3() {
    let (dir, server) = start_with("max_upload_mib = 1\n").await;
    let endpoint = client_endpoint(&server);
    let alice = Client::login(&endpoint, &server, "alice").await;
    let body = bytes(100 * 1024, 1);

    let id = upload(&alice.conn, Upload::of(&body)).await.unwrap();
    assert!(id > 0);
    let name = hex(blake3::hash(&body).as_bytes());
    assert_eq!(stored(&files_dir(&dir)), vec![name.clone()]);
    assert_eq!(std::fs::read(files_dir(&dir).join(&name)).unwrap(), body);
    // The same bytes again in the same channel: the same file.
    assert_eq!(upload(&alice.conn, Upload::of(&body)).await, Ok(id));

    let other = bytes(1000, 2);
    let wrong_hash = Upload {
        blake3: [9; 32],
        ..Upload::of(&other)
    };
    assert_eq!(
        upload(&alice.conn, wrong_hash).await,
        Err(pb::ErrorCode::BadRequest)
    );
    let short = Upload {
        body: &other[..500],
        ..Upload::of(&other)
    };
    assert_eq!(
        upload(&alice.conn, short).await,
        Err(pb::ErrorCode::BadRequest)
    );
    let long = Upload {
        size: 500,
        ..Upload::of(&other)
    };
    assert_eq!(
        upload(&alice.conn, long).await,
        Err(pb::ErrorCode::BadRequest)
    );
    // 1 MiB of plaintext fits once encrypted (nonce and tag); one byte more does not.
    let limit = Upload {
        size: (MIB + 28) as u64,
        body: &[],
        ..Upload::of(&other)
    };
    assert_eq!(
        upload(&alice.conn, limit).await,
        Err(pb::ErrorCode::BadRequest),
        "accepted, then too short"
    );
    let over = Upload {
        size: (MIB + 29) as u64,
        ..Upload::of(&other)
    };
    assert_eq!(
        upload(&alice.conn, over).await,
        Err(pb::ErrorCode::TooLarge)
    );
    assert_eq!(stored(&files_dir(&dir)), vec![name], "no file left behind");
    let temp: Vec<_> = std::fs::read_dir(files_dir(&dir).join("tmp"))
        .unwrap()
        .collect();
    assert!(temp.is_empty(), "{temp:?}");
}

#[tokio::test]
async fn upload_requires_attach_files() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let alice = Client::login(&endpoint, &server, "alice").await;
    let group = new_permission_group(&server, "No files").await;
    set_channel_override(&server, LOBBY, group, 0, ATTACH_FILES).await;
    add_to_group(&server, alice.user_id, group).await;
    server.reload_permissions().await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;

    let body = bytes(1000, 3);
    assert_eq!(
        upload(&alice.conn, Upload::of(&body)).await,
        Err(pb::ErrorCode::Forbidden)
    );
    let unknown = Upload {
        channel_id: 999,
        ..Upload::of(&body)
    };
    assert_eq!(
        upload(&alice.conn, unknown).await,
        Err(pb::ErrorCode::NotFound)
    );
    let music = Upload {
        channel_id: MUSIC,
        ..Upload::of(&body)
    };
    assert!(upload(&alice.conn, music).await.is_ok());
}

#[tokio::test]
async fn download_requires_view_channel() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut alice = E2e::login(&endpoint, &server, "alice").await;
    let bob = Client::login(&endpoint, &server, "bob").await;
    let body = bytes(50_000, 4);
    let file = upload(&alice.conn, Upload::of(&body)).await.unwrap();

    // No message refers to it yet.
    assert_eq!(
        download(&bob.conn, file).await,
        Err(pb::ErrorCode::NotFound)
    );
    assert_eq!(
        download(&alice.conn, file).await,
        Err(pb::ErrorCode::NotFound)
    );
    let reply = alice.send_files(LOBBY, b"ciphertext", &[file]).await;
    let event_files = match &reply {
        S::MessageEvent(pb::MessageEvent {
            event: Some(pb::message_event::Event::Message(m)),
            ..
        }) => m.file_ids.clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!(event_files, vec![file]);
    assert_eq!(download(&bob.conn, file).await.unwrap(), body);

    // Checked on every request.
    let hidden = new_permission_group(&server, "Hidden").await;
    set_channel_override(&server, LOBBY, hidden, 0, VIEW_CHANNEL).await;
    add_to_group(&server, bob.user_id, hidden).await;
    server.reload_permissions().await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        download(&bob.conn, file).await,
        Err(pb::ErrorCode::NotFound)
    );
    assert_eq!(download(&alice.conn, file).await.unwrap(), body);
}

#[tokio::test]
async fn messages_refer_only_to_files_of_their_channel() {
    let (_dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut alice = E2e::login(&endpoint, &server, "alice").await;
    let music_body = bytes(1000, 5);
    let in_music = Upload {
        channel_id: MUSIC,
        ..Upload::of(&music_body)
    };
    let music_file = upload(&alice.conn, in_music).await.unwrap();
    let reply = alice.send_files(LOBBY, b"c", &[music_file]).await;
    assert!(
        matches!(&reply, S::Error(e) if e.code() == pb::ErrorCode::BadRequest),
        "{reply:?}"
    );
    let reply = alice.send_files(LOBBY, b"c", &[12345]).await;
    assert!(
        matches!(&reply, S::Error(e) if e.code() == pb::ErrorCode::BadRequest),
        "{reply:?}"
    );

    let lobby_file = upload(&alice.conn, Upload::of(&bytes(1000, 6)))
        .await
        .unwrap();
    let thumbnail = upload(&alice.conn, Upload::of(&bytes(300, 7)))
        .await
        .unwrap();
    let id = message_id(
        &alice
            .send_files(LOBBY, b"c", &[thumbnail, lobby_file])
            .await,
    );
    let history = alice
        .request(C::GetHistory(pb::GetHistory {
            channel_id: LOBBY,
            before_message_id: 0,
            limit: 10,
        }))
        .await;
    let S::History(history) = history else {
        panic!("{history:?}")
    };
    let message = history.messages.iter().find(|m| m.id == id).unwrap();
    let mut expected = vec![lobby_file, thumbnail];
    expected.sort_unstable();
    assert_eq!(message.file_ids, expected);
}

#[tokio::test]
async fn quota_refuses_with_too_large() {
    let (dir, server) = start_with("storage_quota_gib = 0\n").await;
    let endpoint = client_endpoint(&server);
    let alice = Client::login(&endpoint, &server, "alice").await;
    let body = bytes(1000, 8);
    // Refused on the request: the bytes are never read.
    let (mut send, mut recv) = alice.conn.open_bi().await.unwrap();
    write_request(
        &mut send,
        0x02,
        C::UploadRequest(pb::UploadRequest {
            channel_id: LOBBY,
            size: body.len() as u64,
            blake3: blake3::hash(&body).as_bytes().to_vec(),
        }),
    )
    .await;
    let reply = read_reply(&mut recv).await.unwrap();
    assert!(
        matches!(&reply, S::Error(e) if e.code() == pb::ErrorCode::TooLarge),
        "{reply:?}"
    );
    assert!(stored(&files_dir(&dir)).is_empty());
}

#[tokio::test]
async fn unreferenced_file_is_erased() {
    let (dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut alice = E2e::login(&endpoint, &server, "alice").await;
    let bob = Client::login(&endpoint, &server, "bob").await;
    let sent_body = bytes(2000, 9);
    let sent = upload(&alice.conn, Upload::of(&sent_body)).await.unwrap();
    let shared_body = bytes(2000, 10);
    let shared = upload(&alice.conn, Upload::of(&shared_body)).await.unwrap();
    let first = message_id(&alice.send_files(LOBBY, b"c", &[sent, shared]).await);
    let second = message_id(&alice.send_files(LOBBY, b"c", &[shared]).await);
    let never_sent = upload(&alice.conn, Upload::of(&bytes(2000, 11)))
        .await
        .unwrap();
    assert_eq!(stored(&files_dir(&dir)).len(), 3);

    // The last message using a file goes: so does the file.
    let reply = alice
        .request(C::DeleteMessage(pb::DeleteMessage { message_id: first }))
        .await;
    assert!(matches!(reply, S::MessageEvent(_)), "{reply:?}");
    assert!(
        !files_dir(&dir)
            .join(hex(blake3::hash(&sent_body).as_bytes()))
            .exists()
    );
    assert_eq!(
        download(&bob.conn, sent).await,
        Err(pb::ErrorCode::NotFound)
    );
    assert_eq!(download(&bob.conn, shared).await.unwrap(), shared_body);
    alice
        .request(C::DeleteMessage(pb::DeleteMessage { message_id: second }))
        .await;
    assert!(
        !files_dir(&dir)
            .join(hex(blake3::hash(&shared_body).as_bytes()))
            .exists()
    );

    // An upload no message used: kept for 24 hours, then erased.
    let now = vocal_server::accounts::now_ms();
    assert_eq!(server.sweep_files(now).await, 0);
    assert_eq!(stored(&files_dir(&dir)).len(), 1);
    assert_eq!(server.sweep_files(now + 24 * 3600 * 1000 + 1000).await, 1);
    assert!(stored(&files_dir(&dir)).is_empty());
    let reply = alice.send_files(LOBBY, b"c", &[never_sent]).await;
    assert!(matches!(&reply, S::Error(e) if e.code() == pb::ErrorCode::BadRequest));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_uploads_of_the_same_bytes_keep_the_file() {
    let (dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let mut alice = E2e::login(&endpoint, &server, "alice").await;
    let body = bytes(64 * 1024, 12);
    for _ in 0..5 {
        let mut uploads = tokio::task::JoinSet::new();
        // At most 4 file streams per session.
        for _ in 0..4 {
            let (conn, body) = (alice.conn.clone(), body.clone());
            uploads.spawn(async move { upload(&conn, Upload::of(&body)).await });
        }
        let ids = uploads.join_all().await;
        let first = *ids[0].as_ref().unwrap();
        assert!(ids.iter().all(|id| id == &Ok(first)), "{ids:?}");
        assert_eq!(stored(&files_dir(&dir)).len(), 1);
        let message = message_id(&alice.send_files(LOBBY, b"c", &[first]).await);
        assert_eq!(download(&alice.conn, first).await.unwrap(), body);
        alice
            .request(C::DeleteMessage(pb::DeleteMessage {
                message_id: message,
            }))
            .await;
        assert!(stored(&files_dir(&dir)).is_empty());
    }
}

/// The sweep never takes a file whose upload is being stored.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sweep_during_uploads_keeps_their_files() {
    let (dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let alice = Client::login(&endpoint, &server, "alice").await;
    let now = vocal_server::accounts::now_ms();
    let sweeping = async {
        for _ in 0..200 {
            server.sweep_files(now).await;
            tokio::task::yield_now().await;
        }
    };
    let uploading = async {
        let mut ids = Vec::new();
        for seed in 0..40 {
            ids.push(
                upload(&alice.conn, Upload::of(&bytes(4096, seed)))
                    .await
                    .unwrap(),
            );
        }
        ids
    };
    let ((), ids) = tokio::join!(sweeping, uploading);
    server.sweep_files(now).await;
    assert_eq!(stored(&files_dir(&dir)).len(), ids.len());
}

#[tokio::test]
async fn client_file_name_never_reaches_the_disk() {
    let (dir, server) = start_server().await;
    let endpoint = client_endpoint(&server);
    let alice = Client::login(&endpoint, &server, "alice").await;
    for seed in 0..3 {
        upload(&alice.conn, Upload::of(&bytes(1000, seed)))
            .await
            .unwrap();
    }
    // Only BLAKE3 names: the protocol has no field for a name or a type.
    let names = stored(&files_dir(&dir));
    assert_eq!(names.len(), 3);
    for name in names {
        assert_eq!(name.len(), 64);
        assert!(name.bytes().all(|b| b.is_ascii_hexdigit()), "{name}");
    }
    let columns: Vec<String> = server
        .db()
        .call(|conn| {
            let mut stmt = conn.prepare("SELECT name FROM pragma_table_info('files')")?;
            let rows = stmt.query_map([], |r| r.get(0))?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
        .await
        .unwrap();
    assert_eq!(
        columns,
        [
            "id",
            "blake3",
            "size",
            "channel_id",
            "uploader_id",
            "created_at"
        ]
    );
}

/// A file of `len` bytes in the lobby, referred to by a message.
async fn shared_file(alice: &mut E2e, len: usize, seed: u8) -> (u64, Vec<u8>) {
    let body = bytes(len, seed);
    let file = upload(&alice.conn, Upload::of(&body)).await.unwrap();
    message_id(&alice.send_files(LOBBY, b"c", &[file]).await);
    (file, body)
}

#[tokio::test]
async fn transfer_is_paced() {
    let (_dir, server) = start_with("max_upload_mib = 8\nmax_transfer_mib_per_s = 1\n").await;
    let endpoint = client_endpoint(&server);
    let mut alice = E2e::login(&endpoint, &server, "alice").await;
    let (file, body) = shared_file(&mut alice, 4 * MIB, 12).await;
    let start = Instant::now();
    assert_eq!(download(&alice.conn, file).await.unwrap(), body);
    let took = start.elapsed().as_secs_f64();
    assert!((3.5..5.0).contains(&took), "4 MiB at 1 MiB/s took {took} s");
}

#[tokio::test]
async fn concurrent_transfers_share_the_limit() {
    let (_dir, server) = start_with("max_upload_mib = 8\nmax_transfer_mib_per_s = 1\n").await;
    let endpoint = client_endpoint(&server);
    let mut alice = E2e::login(&endpoint, &server, "alice").await;
    let bob = Client::login(&endpoint, &server, "bob").await;
    let (first, first_body) = shared_file(&mut alice, 2 * MIB, 13).await;
    let (second, second_body) = shared_file(&mut alice, 2 * MIB, 14).await;
    let start = Instant::now();
    let (a, b) = tokio::join!(download(&alice.conn, first), download(&bob.conn, second));
    let took = start.elapsed().as_secs_f64();
    assert_eq!(a.unwrap(), first_body);
    assert_eq!(b.unwrap(), second_body);
    assert!(
        (3.5..5.0).contains(&took),
        "2 × 2 MiB at 1 MiB/s took {took} s"
    );
}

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
