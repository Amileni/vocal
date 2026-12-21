//! File streams of an authenticated session (`docs/spec/03-protocol.md`, "Files"): `0x02`
//! upload and `0x03` download, below the control stream in priority. Each starts with one
//! `ClientMessage` frame; the server answers with `ServerMessage` frames, then the bytes.

use std::time::Duration;

use quinn::{RecvStream, SendStream};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tracing::{debug, warn};
use vocal_protocol::pb::{self, client_message::Body as In, server_message::Body as Out};
use vocal_protocol::{FrameDecoder, encode_frame};

use super::{Shared, error_body, reject_stream};
use crate::files::FileError;

pub(super) const STREAM_UPLOAD: u8 = 0x02;
pub(super) const STREAM_DOWNLOAD: u8 = 0x03;
/// Below the control stream (10).
const FILE_PRIORITY: i32 = 0;
/// File streams open at once on one connection; more are refused.
pub(super) const MAX_FILE_STREAMS: usize = 4;
/// The request frame, and each wait for upload bytes.
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
/// A request frame is a few dozen bytes.
const MAX_REQUEST: usize = 1024;
const CHUNK: usize = 16 * 1024;

/// Serves one file stream; its first byte gives its type.
pub(super) async fn serve_stream(
    mut send: SendStream,
    mut recv: RecvStream,
    session: u32,
    shared: &Shared,
) {
    let mut kind = [0u8; 1];
    let read = tokio::time::timeout(IDLE_TIMEOUT, recv.read_exact(&mut kind)).await;
    if !matches!(read, Ok(Ok(()))) {
        reject_stream(send, recv);
        return;
    }
    // Priority only fails on a stream that is already closed.
    let _ = send.set_priority(FILE_PRIORITY);
    let result = match kind[0] {
        STREAM_UPLOAD => upload(&mut send, &mut recv, session, shared).await,
        STREAM_DOWNLOAD => download(&mut send, &mut recv, session, shared).await,
        _ => {
            reject_stream(send, recv);
            return;
        }
    };
    match result {
        Ok(()) => {}
        Err(Refusal::Answer(error)) => {
            let reply = refusal(&error);
            if write_frame(&mut send, reply).await.is_ok() {
                let _ = send.finish();
            }
            let _ = recv.stop(super::STREAM_REJECTED);
        }
        Err(Refusal::Gone) => {}
    }
}

/// Why a stream ended early.
enum Refusal {
    /// Answered with an `Error` frame.
    Answer(FileError),
    /// The peer went away: nothing to answer.
    Gone,
}

impl From<FileError> for Refusal {
    fn from(error: FileError) -> Self {
        Refusal::Answer(error)
    }
}

fn refusal(error: &FileError) -> Out {
    match error {
        FileError::NotFound => error_body(pb::ErrorCode::NotFound, "unknown file or channel"),
        FileError::Forbidden => error_body(pb::ErrorCode::Forbidden, "missing permission"),
        FileError::TooLarge => {
            error_body(pb::ErrorCode::TooLarge, "file too large or storage full")
        }
        FileError::BadRequest(message) => error_body(pb::ErrorCode::BadRequest, message),
        FileError::Conflict => {
            error_body(pb::ErrorCode::Conflict, "file exists in another channel")
        }
        FileError::Io(error) => {
            warn!(%error, "file storage error");
            error_body(pb::ErrorCode::Internal, "internal error")
        }
        FileError::Db(error) => {
            warn!(%error, "file database error");
            error_body(pb::ErrorCode::Internal, "internal error")
        }
    }
}

async fn read_request(recv: &mut RecvStream) -> Result<In, Refusal> {
    let mut length = [0u8; 4];
    tokio::time::timeout(IDLE_TIMEOUT, recv.read_exact(&mut length))
        .await
        .map_err(|_| Refusal::Gone)?
        .map_err(|_| Refusal::Gone)?;
    let length = u32::from_be_bytes(length) as usize;
    if length > MAX_REQUEST {
        return Err(FileError::BadRequest("request too large").into());
    }
    let mut frame = Vec::with_capacity(4 + length);
    frame.extend_from_slice(&u32::try_from(length).unwrap_or(0).to_be_bytes());
    frame.resize(4 + length, 0);
    tokio::time::timeout(IDLE_TIMEOUT, recv.read_exact(&mut frame[4..]))
        .await
        .map_err(|_| Refusal::Gone)?
        .map_err(|_| Refusal::Gone)?;
    let mut decoder = FrameDecoder::new();
    decoder.push(&frame);
    match decoder.next::<pb::ClientMessage>() {
        Ok(Some(pb::ClientMessage {
            body: Some(body), ..
        })) => Ok(body),
        _ => Err(FileError::BadRequest("invalid request frame").into()),
    }
}

async fn write_frame(send: &mut SendStream, body: Out) -> Result<(), Refusal> {
    let mut frame = Vec::new();
    encode_frame(
        &pb::ServerMessage {
            request_id: 0,
            body: Some(body),
        },
        &mut frame,
    )
    .map_err(|_| Refusal::Gone)?;
    send.write_all(&frame).await.map_err(|_| Refusal::Gone)
}

async fn upload(
    send: &mut SendStream,
    recv: &mut RecvStream,
    session: u32,
    shared: &Shared,
) -> Result<(), Refusal> {
    let In::UploadRequest(request) = read_request(recv).await? else {
        return Err(FileError::BadRequest("expected UploadRequest").into());
    };
    let (user_id, access, _) = shared.e2e_viewer(session).ok_or(Refusal::Gone)?;
    let files = &shared.files;
    let reservation = files
        .accept(
            user_id,
            &access,
            request.channel_id,
            request.size,
            &request.blake3,
        )
        .await?;
    write_frame(send, Out::UploadAccepted(pb::UploadAccepted {})).await?;

    let temp = files.temp_path()?;
    let received = receive(recv, &temp, request.size).await;
    let checked = match received {
        Ok(hash) if hash == reservation.blake3 => Ok(()),
        Ok(_) => Err(FileError::BadRequest("BLAKE3 does not match")),
        Err(error) => Err(error),
    };
    if let Err(error) = checked {
        let _ = tokio::fs::remove_file(&temp).await;
        return Err(error.into());
    }
    let file_id = files.store(reservation, &temp).await.inspect_err(|_| {
        let _ = std::fs::remove_file(&temp);
    })?;
    debug!(file_id, size = request.size, "file uploaded");
    write_frame(send, Out::UploadDone(pb::UploadDone { file_id })).await?;
    let _ = send.finish();
    Ok(())
}

/// Writes exactly `size` bytes to `temp`, then expects the end of the stream; returns their
/// BLAKE3.
async fn receive(
    recv: &mut RecvStream,
    temp: &std::path::Path,
    size: u64,
) -> Result<[u8; 32], FileError> {
    let mut file = tokio::fs::File::create(temp).await?;
    let mut hasher = blake3::Hasher::new();
    let mut left = size;
    let mut buf = vec![0u8; CHUNK];
    while left > 0 {
        let want = usize::try_from(left.min(CHUNK as u64)).unwrap_or(CHUNK);
        let read = tokio::time::timeout(IDLE_TIMEOUT, recv.read(&mut buf[..want]))
            .await
            .map_err(|_| FileError::BadRequest("upload stalled"))?
            .map_err(|_| FileError::BadRequest("upload interrupted"))?;
        let Some(n) = read else {
            return Err(FileError::BadRequest("fewer bytes than announced"));
        };
        let chunk = &buf[..n];
        hasher.update(chunk);
        file.write_all(chunk).await?;
        left -= n as u64;
    }
    let mut extra = [0u8; 1];
    match tokio::time::timeout(IDLE_TIMEOUT, recv.read(&mut extra)).await {
        Ok(Ok(None)) => {}
        Ok(Ok(Some(_))) => return Err(FileError::BadRequest("more bytes than announced")),
        _ => return Err(FileError::BadRequest("upload not finished")),
    }
    file.sync_all().await?;
    Ok(*hasher.finalize().as_bytes())
}

async fn download(
    send: &mut SendStream,
    recv: &mut RecvStream,
    session: u32,
    shared: &Shared,
) -> Result<(), Refusal> {
    let In::DownloadRequest(request) = read_request(recv).await? else {
        return Err(FileError::BadRequest("expected DownloadRequest").into());
    };
    let (_, access, _) = shared.e2e_viewer(session).ok_or(Refusal::Gone)?;
    let found = shared.files.download(&access, request.file_id).await?;
    let mut file = match tokio::fs::File::open(&found.path).await {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(FileError::NotFound.into());
        }
        Err(error) => return Err(FileError::Io(error).into()),
    };
    write_frame(
        send,
        Out::DownloadHeader(pb::DownloadHeader { size: found.size }),
    )
    .await?;
    let mut buf = vec![0u8; CHUNK];
    let mut left = found.size;
    while left > 0 {
        let n = file.read(&mut buf).await.map_err(|_| Refusal::Gone)?;
        if n == 0 {
            // Shorter on disk than recorded: the client sees a short stream and the hash fails.
            warn!(
                file_id = request.file_id,
                "stored file is shorter than recorded"
            );
            let _ = send.reset(super::STREAM_REJECTED);
            return Err(Refusal::Gone);
        }
        let n = n.min(usize::try_from(left).unwrap_or(n));
        shared.files.pacer.take(n).await;
        send.write_all(&buf[..n]).await.map_err(|_| Refusal::Gone)?;
        left -= n as u64;
    }
    let _ = send.finish();
    Ok(())
}
