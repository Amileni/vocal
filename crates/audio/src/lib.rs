//! Opus codec, jitter buffer and audio backends for vocal.

mod aec;
mod agc;
mod backend;
mod codec;
#[cfg(windows)]
mod cpal_backend;
mod device;
mod error;
mod file;
mod jitter;
mod ns;
mod process;
mod profile;
#[cfg_attr(not(windows), allow(dead_code))]
mod reopen;
mod resample;
mod vad;
#[cfg(windows)]
#[allow(unsafe_code)] // MMCSS registration only; see the SAFETY comments.
mod wasapi;

pub use agc::{AGC_CEILING, AGC_MAX_GAIN_DB, AGC_TARGET_DB};
pub use backend::{CaptureBackend, PlaybackBackend};
pub use codec::{Decoder, Encoder};
pub use device::{
    Backend, CaptureConverter, DeviceCapture, DeviceFormat, DeviceInfo, DeviceKind, DeviceOptions,
    DevicePlayback, PlaybackConverter, SampleFormat, list_devices,
};
pub use error::AudioError;
pub use file::{FileCapture, FileSink};
pub use jitter::{JitterBuffer, Playout, VoicePacket};
pub use process::{Activity, AudioStage, BLOCK, ProcessingSettings, Processor, StageChain};
pub use profile::{
    AudioProfile, OpusApplication, ProfileSettings, SAMPLE_RATE, bitrate, channels, frame_samples,
    settings,
};
pub use resample::Resampler;
pub use vad::{SILENCE_DB, VAD_HOLD_MS, level_db};
