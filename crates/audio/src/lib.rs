//! Opus codec, jitter buffer and audio backends for vocal.

mod backend;
mod codec;
#[cfg(windows)]
mod cpal_backend;
mod device;
mod error;
mod file;
mod jitter;
mod profile;
#[cfg_attr(not(windows), allow(dead_code))]
mod reopen;
mod resample;
#[cfg(windows)]
#[allow(unsafe_code)] // MMCSS registration only; see the SAFETY comments.
mod wasapi;

pub use backend::{CaptureBackend, PlaybackBackend};
pub use codec::{Decoder, Encoder};
pub use device::{
    Backend, CaptureConverter, DeviceCapture, DeviceFormat, DeviceInfo, DeviceKind, DeviceOptions,
    DevicePlayback, PlaybackConverter, SampleFormat, list_devices,
};
pub use error::AudioError;
pub use file::{FileCapture, FileSink};
pub use jitter::{JitterBuffer, Playout, VoicePacket};
pub use profile::{
    AudioProfile, OpusApplication, ProfileSettings, SAMPLE_RATE, channels, frame_samples, settings,
};
pub use resample::Resampler;
