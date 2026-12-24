//! Audio profiles, set per channel (`docs/spec/04-audio.md`).

pub use vocal_protocol::pb::AudioProfile;
use vocal_protocol::{MAX_BITRATE_KBPS, MIN_BITRATE_KBPS};

/// Sample rate used everywhere.
pub const SAMPLE_RATE: u32 = 48_000;

/// Opus coding mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpusApplication {
    /// `OPUS_APPLICATION_VOIP`.
    Voip,
    /// `OPUS_APPLICATION_AUDIO`.
    Audio,
    /// `OPUS_APPLICATION_RESTRICTED_LOWDELAY`.
    RestrictedLowDelay,
}

/// Encoder settings of one profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProfileSettings {
    /// 1 or 2.
    pub channels: u16,
    /// Samples per channel in one frame, at 48 kHz.
    pub frame_samples: usize,
    /// Target bitrate in bits per second.
    pub bitrate: u32,
    pub application: OpusApplication,
    /// In-band FEC tuned for this expected loss, or `None` without FEC.
    pub fec_loss_percent: Option<u8>,
    pub vbr: bool,
    pub complexity: u8,
}

/// The profile table. DRED for `Lossy` comes in a later phase.
pub fn settings(profile: AudioProfile) -> ProfileSettings {
    let (channels, frame_ms, bitrate, application, fec_loss_percent) = match profile {
        AudioProfile::Voice => (1, 10, 96_000, OpusApplication::Voip, None),
        AudioProfile::LowLatency => (1, 5, 96_000, OpusApplication::RestrictedLowDelay, None),
        AudioProfile::Eco => (1, 20, 32_000, OpusApplication::Voip, Some(5)),
        AudioProfile::Music => (2, 20, 192_000, OpusApplication::Audio, None),
        AudioProfile::Lossy => (1, 20, 48_000, OpusApplication::Voip, Some(20)),
    };
    ProfileSettings {
        channels,
        frame_samples: 48 * frame_ms,
        bitrate,
        application,
        fec_loss_percent,
        vbr: true,
        complexity: 10,
    }
}

/// Opus bitrate in bits per second for a channel's `bitrate_kbps`: `0` is the profile's own,
/// anything else is brought into the allowed range.
pub fn bitrate(profile: AudioProfile, kbps: u32) -> u32 {
    if kbps == 0 {
        settings(profile).bitrate
    } else {
        kbps.clamp(MIN_BITRATE_KBPS, MAX_BITRATE_KBPS) * 1000
    }
}

/// Samples per channel in one frame of `profile`.
pub fn frame_samples(profile: AudioProfile) -> usize {
    settings(profile).frame_samples
}

/// Channels of `profile`.
pub fn channels(profile: AudioProfile) -> u16 {
    settings(profile).channels
}
