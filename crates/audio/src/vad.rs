//! Voice activity detection: a level threshold with a hold time.

use crate::SAMPLE_RATE;

/// How long `speaking` stays true after the level falls under the threshold.
pub const VAD_HOLD_MS: u32 = 200;
/// Level reported for digital silence.
pub const SILENCE_DB: f32 = -100.0;

/// RMS level of `samples` in dBFS, at least [`SILENCE_DB`].
pub fn level_db(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return SILENCE_DB;
    }
    let energy = samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32;
    if energy <= 0.0 {
        return SILENCE_DB;
    }
    (10.0 * energy.log10()).max(SILENCE_DB)
}

#[derive(Debug, Clone)]
pub(crate) struct Vad {
    /// Samples (per channel) of hold left.
    hold_left: usize,
}

impl Vad {
    pub(crate) fn new() -> Self {
        Self { hold_left: 0 }
    }

    /// Updates the state with one frame of `frame_samples` samples per channel at `level`.
    pub(crate) fn update(&mut self, level: f32, threshold_db: f32, frame_samples: usize) -> bool {
        if level >= threshold_db {
            self.hold_left = (SAMPLE_RATE * VAD_HOLD_MS / 1000) as usize;
            return true;
        }
        self.hold_left = self.hold_left.saturating_sub(frame_samples);
        self.hold_left > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels() {
        assert_eq!(level_db(&[0.0; 480]), SILENCE_DB);
        assert!((level_db(&[1.0; 480])).abs() < 1e-4);
        assert!((level_db(&[0.1; 480]) + 20.0).abs() < 1e-3);
    }
}
