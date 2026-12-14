//! Opus codec, jitter buffer and audio backends for vocal.

mod backend;
mod codec;
mod error;
mod file;
mod jitter;
mod profile;

pub use backend::{CaptureBackend, PlaybackBackend};
pub use codec::{Decoder, Encoder};
pub use error::AudioError;
pub use file::{FileCapture, FileSink};
pub use jitter::{JitterBuffer, Playout, VoicePacket};
pub use profile::{
    AudioProfile, OpusApplication, ProfileSettings, SAMPLE_RATE, channels, frame_samples, settings,
};
