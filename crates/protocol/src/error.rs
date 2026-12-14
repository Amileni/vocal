/// Errors raised while encoding or decoding control frames and voice datagrams.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ProtocolError {
    /// A control frame is longer than [`crate::MAX_FRAME_LEN`].
    #[error("control frame exceeds 1 MiB")]
    FrameTooLarge,
    /// A control frame does not hold a valid protobuf message.
    #[error("invalid protobuf message")]
    Decode,
    /// A voice datagram is shorter than its header.
    #[error("voice datagram shorter than its header")]
    Truncated,
    /// A voice datagram carries an unknown version.
    #[error("unsupported voice datagram version")]
    BadVersion,
    /// A voice datagram carries no Opus payload.
    #[error("empty voice payload")]
    EmptyPayload,
    /// A voice payload is longer than [`crate::MAX_VOICE_PAYLOAD`].
    #[error("voice payload exceeds 1000 bytes")]
    PayloadTooLarge,
}
