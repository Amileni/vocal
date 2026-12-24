//! Protocol types, framing and voice header for vocal. No I/O.

mod error;
mod frame;
#[cfg(feature = "pacing")]
pub mod pacing;
pub mod perm;
mod voice;

pub use error::ProtocolError;
pub use frame::{FrameDecoder, MAX_FRAME_LEN, encode_frame};
pub use voice::{
    FLAG_END_OF_TALK, FLAG_STEREO, MAX_VOICE_PAYLOAD, VOICE_VERSION, VoiceHeader,
    decode_client_voice, decode_server_voice, encode_client_voice, encode_server_voice,
};

/// Version of the control and voice protocol. An incompatible change bumps it and [`ALPN`].
pub const PROTOCOL_VERSION: u32 = 1;

/// ALPN identifier negotiated on the QUIC connection.
pub const ALPN: &[u8] = b"vocal/1";

/// Lowest voice bitrate a channel can be set to (`Channel.bitrate_kbps`).
pub const MIN_BITRATE_KBPS: u32 = 16;
/// Highest one: with 20 ms frames, what fits in [`MAX_VOICE_PAYLOAD`].
pub const MAX_BITRATE_KBPS: u32 = 384;

/// Messages generated from `proto/vocal.proto` (package `vocal.v1`).
#[allow(clippy::all, clippy::pedantic, missing_docs)]
pub mod pb {
    include!(concat!(env!("OUT_DIR"), "/vocal.v1.rs"));
}
