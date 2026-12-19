//! When the microphone is sent (`docs/spec/04-audio.md`).

use std::sync::atomic::{AtomicU8, Ordering};

/// When captured audio is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TransmitMode {
    /// While the push-to-talk key is held ([`crate::Pipeline::set_ptt`]).
    PushToTalk,
    /// While the voice activity detector hears speech (threshold in
    /// [`vocal_audio::ProcessingSettings::vad_threshold_db`]).
    VoiceActivity,
    /// Always.
    #[default]
    Continuous,
}

impl TransmitMode {
    /// Whether a frame is sent, given the key and the voice activity.
    pub(crate) fn open(self, ptt: bool, speaking: bool) -> bool {
        match self {
            TransmitMode::PushToTalk => ptt,
            TransmitMode::VoiceActivity => speaking,
            TransmitMode::Continuous => true,
        }
    }
}

/// A mode shared between the application and the talker thread, without a lock.
pub(crate) struct SharedMode(AtomicU8);

impl SharedMode {
    pub(crate) fn new(mode: TransmitMode) -> Self {
        Self(AtomicU8::new(Self::encode(mode)))
    }

    fn encode(mode: TransmitMode) -> u8 {
        match mode {
            TransmitMode::PushToTalk => 0,
            TransmitMode::VoiceActivity => 1,
            TransmitMode::Continuous => 2,
        }
    }

    pub(crate) fn set(&self, mode: TransmitMode) {
        self.0.store(Self::encode(mode), Ordering::Release);
    }

    pub(crate) fn get(&self) -> TransmitMode {
        match self.0.load(Ordering::Acquire) {
            0 => TransmitMode::PushToTalk,
            1 => TransmitMode::VoiceActivity,
            _ => TransmitMode::Continuous,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_decide_and_round_trip() {
        for mode in [
            TransmitMode::PushToTalk,
            TransmitMode::VoiceActivity,
            TransmitMode::Continuous,
        ] {
            assert_eq!(SharedMode::new(mode).get(), mode);
        }
        assert!(!TransmitMode::PushToTalk.open(false, true));
        assert!(TransmitMode::PushToTalk.open(true, false));
        assert!(TransmitMode::VoiceActivity.open(false, true));
        assert!(!TransmitMode::VoiceActivity.open(true, false));
        assert!(TransmitMode::Continuous.open(false, false));
    }
}
