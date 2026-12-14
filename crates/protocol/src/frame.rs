//! Control stream framing: a big-endian `u32` length, then the protobuf message.

use crate::ProtocolError;

/// Largest control frame body, in bytes (1 MiB).
pub const MAX_FRAME_LEN: usize = 1 << 20;

const PREFIX_LEN: usize = 4;

/// Appends `msg` to `out` as one length-prefixed frame. On error `out` is left unchanged.
pub fn encode_frame<M: prost::Message>(msg: &M, out: &mut Vec<u8>) -> Result<(), ProtocolError> {
    let len = msg.encoded_len();
    if len > MAX_FRAME_LEN {
        return Err(ProtocolError::FrameTooLarge);
    }
    let prefix = u32::try_from(len).map_err(|_| ProtocolError::FrameTooLarge)?;

    let start = out.len();
    out.reserve(PREFIX_LEN + len);
    out.extend_from_slice(&prefix.to_be_bytes());
    if msg.encode(out).is_err() {
        // Unreachable in practice: a `Vec` grows as needed.
        out.truncate(start);
        return Err(ProtocolError::FrameTooLarge);
    }
    Ok(())
}

/// Reassembles frames from a byte stream received in arbitrary pieces.
#[derive(Debug, Default)]
pub struct FrameDecoder {
    buf: Vec<u8>,
}

impl FrameDecoder {
    /// Creates an empty decoder.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds received bytes.
    pub fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// Returns the next complete message, or `None` if more bytes are needed.
    ///
    /// An oversize length is reported as soon as the prefix is known, before the body
    /// arrives; the caller must then close the connection. A frame that fails to decode
    /// is consumed.
    #[expect(
        clippy::should_implement_trait,
        reason = "generic over the message type, so it cannot be Iterator::next; name fixed by the phase 1 plan"
    )]
    pub fn next<M: prost::Message + Default>(&mut self) -> Result<Option<M>, ProtocolError> {
        let Some(prefix) = self.buf.first_chunk::<PREFIX_LEN>() else {
            return Ok(None);
        };
        let len = usize::try_from(u32::from_be_bytes(*prefix))
            .map_err(|_| ProtocolError::FrameTooLarge)?;
        if len > MAX_FRAME_LEN {
            return Err(ProtocolError::FrameTooLarge);
        }

        let end = PREFIX_LEN + len;
        let Some(body) = self.buf.get(PREFIX_LEN..end) else {
            return Ok(None);
        };
        let message = M::decode(body).map_err(|_| ProtocolError::Decode);
        self.buf.drain(..end);
        message.map(Some)
    }
}
