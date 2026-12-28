//! Attachments (`docs/spec/03-protocol.md`, "Files"; `06-security.md`): the sender prepares
//! each file (type, metadata, thumbnail), encrypts it with a fresh key and uploads it on its
//! own stream, paced by the application's upload limit (decision D9); the receiver downloads,
//! decrypts in memory and checks the type again before anything is shown.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use quinn::{RecvStream, SendStream, VarInt};
use vocal_e2e::media::{self, Preview};
use vocal_e2e::{ContentKey, E2eError, NONCE_LEN, TAG_LEN, decrypt_blob, encrypt_blob};
use vocal_protocol::pacing::Pacer;
use vocal_protocol::pb::client_message::Body as Out;
use vocal_protocol::pb::server_message::Body as In;
use vocal_protocol::{FrameDecoder, encode_frame, pb};

use crate::ClientError;
use crate::connection::{Session, server_error};

/// Transfers at once on a connection; the others wait. The server resets the file streams
/// beyond 4, and may count one for a moment after its last byte arrived here.
pub(crate) const MAX_TRANSFERS: usize = 3;
const STREAM_UPLOAD: u8 = 0x02;
const STREAM_DOWNLOAD: u8 = 0x03;
/// Bytes written or read at a time; each written chunk takes its share of the pacer.
const CHUNK: usize = 16 * 1024;
/// Most bytes a reply frame on a file stream may take.
const MAX_REPLY: usize = 64 * 1024;
/// A file stream with no progress for this long is given up.
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
/// Most bytes reserved before a download's bytes arrive.
const MAX_RESERVE: usize = 8 * 1024 * 1024;
/// Encryption adds a nonce and a tag to every file.
const OVERHEAD: u64 = (NONCE_LEN + TAG_LEN) as u64;
/// Code a stream is reset with when its transfer is cancelled.
const CANCELLED: VarInt = VarInt::from_u32(0);

/// A file to attach to a message.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct OutgoingFile {
    /// Shown to the readers; never used as a path.
    pub name: String,
    pub bytes: Vec<u8>,
}

impl fmt::Debug for OutgoingFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // File names and contents are never logged.
        f.debug_struct("OutgoingFile")
            .field("size", &self.bytes.len())
            .finish_non_exhaustive()
    }
}

/// How far the files of a message are uploaded: shared between the sender and whoever
/// watches. Counts the sizes of the files as given; `sent` reaches `total` when all are up.
#[derive(Debug, Clone, Default)]
pub struct Progress(Arc<ProgressCounts>);

#[derive(Debug, Default)]
struct ProgressCounts {
    sent: AtomicU64,
    total: AtomicU64,
    /// Bytes of the files already done, under `sent`.
    done: AtomicU64,
}

impl Progress {
    pub fn sent(&self) -> u64 {
        self.0.sent.load(Ordering::Relaxed)
    }

    pub fn total(&self) -> u64 {
        self.0.total.load(Ordering::Relaxed)
    }

    pub(crate) fn start(&self, total: u64) {
        self.0.total.store(total, Ordering::Relaxed);
        self.0.sent.store(0, Ordering::Relaxed);
        self.0.done.store(0, Ordering::Relaxed);
    }

    /// `bytes` of the current file's upload went out (capped at that file's size).
    fn file_sent(&self, bytes: u64, file_size: u64) {
        let done = self.0.done.load(Ordering::Relaxed);
        let sent = done + bytes.min(file_size);
        self.0.sent.fetch_max(sent, Ordering::Relaxed);
    }

    pub(crate) fn file_done(&self, file_size: u64) {
        let done = self.0.done.fetch_add(file_size, Ordering::Relaxed) + file_size;
        self.0.sent.fetch_max(done, Ordering::Relaxed);
    }
}

/// A downloaded and decrypted attachment.
#[derive(Clone, PartialEq, Eq)]
pub struct ReceivedFile {
    pub bytes: Vec<u8>,
    /// Detected again from the bytes; the sender's claim is not trusted.
    pub mime: &'static str,
    /// How the application may show it.
    pub preview: Preview,
}

impl fmt::Debug for ReceivedFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReceivedFile")
            .field("size", &self.bytes.len())
            .field("mime", &self.mime)
            .field("preview", &self.preview)
            .finish()
    }
}

/// Prepares, encrypts and uploads one file and its thumbnail into `channel_id`.
pub(crate) async fn attach(
    session: &Session,
    pacer: &Pacer,
    channel_id: u64,
    file: OutgoingFile,
    progress: &Progress,
) -> Result<pb::ContentAttachment, ClientError> {
    let OutgoingFile { name, bytes } = file;
    let original = bytes.len() as u64;
    // Image work takes milliseconds to seconds: off the async threads.
    let prepared = tokio::task::spawn_blocking(move || media::prepare(bytes))
        .await
        .map_err(|_| ClientError::Unexpected("file preparation stopped"))??;
    let size = prepared.bytes.len() as u64;
    let (file_key, ciphertext) = encrypt_blob(&prepared.bytes)?;
    drop(prepared.bytes);
    let file_id = upload(session, pacer, channel_id, &ciphertext, |sent| {
        progress.file_sent(sent, original)
    })
    .await?;
    let mut attachment = pb::ContentAttachment {
        file_id,
        file_key: file_key.as_bytes().to_vec(),
        name,
        mime: prepared.mime.to_owned(),
        size,
        width: prepared.width,
        height: prepared.height,
        animated: prepared.animated,
        ..pb::ContentAttachment::default()
    };
    if let Some(thumbnail) = prepared.thumbnail {
        let (key, ciphertext) = encrypt_blob(&thumbnail.webp)?;
        attachment.thumbnail_file_id =
            upload(session, pacer, channel_id, &ciphertext, |_| {}).await?;
        attachment.thumbnail_key = key.as_bytes().to_vec();
        attachment.thumbnail_width = thumbnail.width;
        attachment.thumbnail_height = thumbnail.height;
    }
    Ok(attachment)
}

/// A send stream that is reset unless it was finished: a cancelled upload (its future
/// dropped) stops at once on the server, which then forgets the partial file.
struct Sending(Option<SendStream>);

impl Sending {
    fn stream(&mut self) -> Result<&mut SendStream, ClientError> {
        self.0
            .as_mut()
            .ok_or(ClientError::Unexpected("stream already closed"))
    }

    fn finish(&mut self) {
        if let Some(mut stream) = self.0.take() {
            let _ = stream.finish();
        }
    }
}

impl Drop for Sending {
    fn drop(&mut self) {
        if let Some(mut stream) = self.0.take() {
            let _ = stream.reset(CANCELLED);
        }
    }
}

/// Uploads encrypted bytes; returns the file id.
pub(crate) async fn upload(
    session: &Session,
    pacer: &Pacer,
    channel_id: u64,
    ciphertext: &[u8],
    mut sent: impl FnMut(u64),
) -> Result<u64, ClientError> {
    let _slot = session.file_slot().await?;
    let (send, mut recv) = session.connection().open_bi().await?;
    let mut send = Sending(Some(send));
    let request = Out::UploadRequest(pb::UploadRequest {
        channel_id,
        size: ciphertext.len() as u64,
        blake3: blake3::hash(ciphertext).as_bytes().to_vec(),
    });
    write_request(send.stream()?, STREAM_UPLOAD, request).await?;
    match read_reply(&mut recv).await? {
        In::UploadAccepted(_) => {}
        In::Error(error) => return Err(server_error(error)),
        _ => return Err(ClientError::Unexpected("expected UploadAccepted")),
    }
    let mut written = 0;
    for chunk in ciphertext.chunks(CHUNK) {
        pacer.take(chunk.len()).await;
        idle(send.stream()?.write_all(chunk)).await??;
        written += chunk.len() as u64;
        sent(written);
    }
    send.finish();
    match read_reply(&mut recv).await? {
        In::UploadDone(done) => Ok(done.file_id),
        In::Error(error) => Err(server_error(error)),
        _ => Err(ClientError::Unexpected("expected UploadDone")),
    }
}

/// The size a download must have, from the message.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Expected {
    /// The plaintext size the message gives.
    Exactly(u64),
    /// The message gives no size (thumbnails): at most this many plaintext bytes.
    AtMost(u64),
}

/// Thumbnails are small WebPs (decision D8): anything heavier is not one.
pub(crate) const MAX_THUMBNAIL_DOWNLOAD: u64 = 4 * 1024 * 1024;

/// Downloads and decrypts a file, checking its size against the message's.
pub(crate) async fn download(
    session: &Session,
    file_id: u64,
    key: &[u8],
    expected: Expected,
) -> Result<Vec<u8>, ClientError> {
    let key = ContentKey::from_slice(key)?;
    let _slot = session.file_slot().await?;
    let (send, mut recv) = session.connection().open_bi().await?;
    let mut send = Sending(Some(send));
    let request = Out::DownloadRequest(pb::DownloadRequest { file_id });
    write_request(send.stream()?, STREAM_DOWNLOAD, request).await?;
    send.finish();
    let size = match read_reply(&mut recv).await? {
        In::DownloadHeader(header) => header.size,
        In::Error(error) => return Err(server_error(error)),
        _ => return Err(ClientError::Unexpected("expected DownloadHeader")),
    };
    // The message says how large the file is: anything else is not the file it sent.
    let fits = match expected {
        Expected::Exactly(plain) => Some(size) == plain.checked_add(OVERHEAD),
        Expected::AtMost(plain) => size >= OVERHEAD && size - OVERHEAD <= plain,
    };
    if !fits {
        recv.stop(CANCELLED).ok();
        return Err(E2eError::Decrypt.into());
    }
    let size = usize::try_from(size).map_err(|_| E2eError::TooLarge)?;
    // Both sizes come from outside this device: the buffer grows as bytes arrive.
    let mut ciphertext = Vec::with_capacity(size.min(MAX_RESERVE));
    let mut buf = vec![0u8; CHUNK];
    while ciphertext.len() < size {
        let want = CHUNK.min(size - ciphertext.len());
        match idle(recv.read(&mut buf[..want])).await?? {
            Some(n) => ciphertext.extend_from_slice(&buf[..n]),
            None => return Err(E2eError::Decrypt.into()),
        }
    }
    let plain = decrypt_blob(&key, &ciphertext)?;
    Ok(plain)
}

/// Checks a downloaded attachment before the application shows it.
pub(crate) fn received(bytes: Vec<u8>) -> ReceivedFile {
    ReceivedFile {
        mime: media::detect_mime(&bytes),
        preview: media::inspect(&bytes),
        bytes,
    }
}

async fn write_request(send: &mut SendStream, kind: u8, body: Out) -> Result<(), ClientError> {
    let mut bytes = vec![kind];
    encode_frame(
        &pb::ClientMessage {
            request_id: 0,
            body: Some(body),
        },
        &mut bytes,
    )?;
    idle(send.write_all(&bytes)).await??;
    Ok(())
}

/// Reads one reply frame, and nothing past it: a download's content follows its header.
async fn read_reply(recv: &mut RecvStream) -> Result<In, ClientError> {
    let mut length = [0u8; 4];
    idle(recv.read_exact(&mut length))
        .await?
        .map_err(read_error)?;
    let length = u32::from_be_bytes(length) as usize;
    if length > MAX_REPLY {
        return Err(ClientError::Unexpected("reply too large"));
    }
    let mut frame = vec![0u8; 4 + length];
    frame[..4].copy_from_slice(&(length as u32).to_be_bytes());
    idle(recv.read_exact(&mut frame[4..]))
        .await?
        .map_err(read_error)?;
    let mut decoder = FrameDecoder::default();
    decoder.push(&frame);
    decoder
        .next::<pb::ServerMessage>()?
        .and_then(|reply| reply.body)
        .ok_or(ClientError::Unexpected("empty reply"))
}

fn read_error(error: quinn::ReadExactError) -> ClientError {
    match error {
        quinn::ReadExactError::FinishedEarly(_) => ClientError::ConnectionLost,
        quinn::ReadExactError::ReadError(error) => error.into(),
    }
}

async fn idle<F: Future>(future: F) -> Result<F::Output, ClientError> {
    tokio::time::timeout(IDLE_TIMEOUT, future)
        .await
        .map_err(|_| ClientError::Timeout)
}
