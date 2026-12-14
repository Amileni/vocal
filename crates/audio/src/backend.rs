//! Capture and playback backends (`docs/spec/04-audio.md`).
//!
//! A backend runs its own thread (or device callback) and only touches the ring buffer it is
//! given: no allocation, no blocking lock and no logging there.

use crate::AudioError;

/// A source of interleaved `f32` samples at 48 kHz: microphone or file.
pub trait CaptureBackend: Send {
    /// Starts writing `channels`-channel samples into `sink`. Samples that do not fit are
    /// dropped, as a device would.
    fn start(&mut self, channels: u16, sink: rtrb::Producer<f32>) -> Result<(), AudioError>;
    fn stop(&mut self);
}

/// A consumer of interleaved `f32` samples at 48 kHz: speakers or file.
pub trait PlaybackBackend: Send {
    /// Starts reading `channels`-channel samples from `source`, at the device's pace. Missing
    /// samples are played as silence.
    fn start(&mut self, channels: u16, source: rtrb::Consumer<f32>) -> Result<(), AudioError>;
    fn stop(&mut self);
}
