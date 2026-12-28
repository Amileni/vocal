//! File streams as a client uses them, and a server configured for them.

use std::time::Duration;

use quinn::Connection;
use tempfile::TempDir;
use vocal_protocol::pb::{self, client_message::Body as C, server_message::Body as S};
use vocal_protocol::{FrameDecoder, encode_frame};
use vocal_server::{Config, ServerHandle, ServerOptions};

use super::e2e::E2e;
use super::*;

pub const LOBBY: u64 = 1;
pub const MIB: usize = 1024 * 1024;

/// A server with these extra configuration lines.
pub async fn start_with(extra: &str) -> (TempDir, ServerHandle) {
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

pub fn bytes(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
        .collect()
}

pub async fn write_request(send: &mut quinn::SendStream, kind: u8, body: C) {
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

pub async fn read_reply(recv: &mut quinn::RecvStream) -> Option<S> {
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
pub struct Upload<'a> {
    pub channel_id: u64,
    pub size: u64,
    pub blake3: [u8; 32],
    pub body: &'a [u8],
}

impl<'a> Upload<'a> {
    pub fn of(body: &'a [u8]) -> Self {
        Self {
            channel_id: LOBBY,
            size: body.len() as u64,
            blake3: *blake3::hash(body).as_bytes(),
            body,
        }
    }
}

/// Runs an upload; the error code if the server refuses it, before or after the bytes.
pub async fn upload(conn: &Connection, upload: Upload<'_>) -> Result<u64, pb::ErrorCode> {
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

pub async fn download(conn: &Connection, file_id: u64) -> Result<Vec<u8>, pb::ErrorCode> {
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

/// A file of `len` bytes in the lobby, referred to by a message.
pub async fn shared_file(alice: &mut E2e, len: usize, seed: u8) -> (u64, Vec<u8>) {
    let body = bytes(len, seed);
    let file = upload(&alice.conn, Upload::of(&body)).await.unwrap();
    message_id(&alice.send_files(LOBBY, b"c", &[file]).await);
    (file, body)
}

pub fn message_id(reply: &S) -> u64 {
    match reply {
        S::MessageEvent(pb::MessageEvent {
            event: Some(pb::message_event::Event::Message(m)),
            ..
        }) => m.id,
        other => panic!("expected a message, got {other:?}"),
    }
}
