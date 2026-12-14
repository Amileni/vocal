//! Opus codec, jitter buffer and audio backends for vocal.

mod codec;
mod error;
mod profile;

pub use codec::{Decoder, Encoder};
pub use error::AudioError;
pub use profile::{
    AudioProfile, OpusApplication, ProfileSettings, SAMPLE_RATE, channels, frame_samples, settings,
};
