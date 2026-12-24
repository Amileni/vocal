//! Automatic gain control: brings speech towards −18 dBFS, slowly, never above +20 dB, with a
//! peak limiter after the gain.

use crate::SAMPLE_RATE;
use crate::process::AudioStage;
use crate::vad::level_db;

/// Level the gain aims for.
pub const AGC_TARGET_DB: f32 = -18.0;
/// Largest gain.
pub const AGC_MAX_GAIN_DB: f32 = 20.0;
/// Peaks after the gain stay under this (−1 dBFS).
pub const AGC_CEILING: f32 = 0.891;
/// Largest reduction.
const MIN_GAIN_DB: f32 = -20.0;
/// Blocks under this level never move the gain, even with voice activity.
const GATE_DB: f32 = -60.0;
/// The gain moves slowly, so that it follows the speaker and not the syllables; the limiter
/// takes care of sudden peaks.
const RISE_DB_PER_S: f32 = 6.0;
const FALL_DB_PER_S: f32 = 10.0;
/// Time constant of the level estimate.
const LEVEL_TIME_S: f32 = 1.5;
/// Time constant of the limiter's release.
const LIMITER_RELEASE_S: f32 = 0.08;

pub(crate) struct GainControl {
    pub(crate) enabled: bool,
    /// Set by the processor from the voice activity measured before the gain: the gain only
    /// adapts during speech, so pauses do not pump it up.
    pub(crate) speaking: bool,
    gain_db: f32,
    level_db: f32,
    /// Extra gain of the limiter, at most 1.
    limiter: f32,
    limiter_release: f32,
}

impl GainControl {
    pub(crate) fn new() -> Self {
        Self {
            enabled: true,
            speaking: false,
            gain_db: 0.0,
            level_db: AGC_TARGET_DB,
            limiter: 1.0,
            limiter_release: 1.0 - (-1.0 / (LIMITER_RELEASE_S * SAMPLE_RATE as f32)).exp(),
        }
    }
}

impl GainControl {
    /// Peak limiter: the gain drops at once when a sample would pass [`AGC_CEILING`], then
    /// comes back smoothly. No delay; only the first rise of a peak is flattened, not every
    /// peak as with clipping.
    fn limit(&mut self, sample: f32) -> f32 {
        self.limiter += (1.0 - self.limiter) * self.limiter_release;
        let peak = sample.abs();
        if peak * self.limiter > AGC_CEILING {
            self.limiter = AGC_CEILING / peak;
        }
        sample * self.limiter
    }
}

fn db_to_linear(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

impl AudioStage for GainControl {
    fn name(&self) -> &str {
        "gain control"
    }

    fn process(&mut self, frame: &mut [f32], channels: u16) {
        if !self.enabled || frame.is_empty() {
            return;
        }
        let seconds = frame.len() as f32 / f32::from(channels.max(1)) / SAMPLE_RATE as f32;
        let level = level_db(frame);
        if self.speaking && level > GATE_DB {
            let smoothing = (seconds / LEVEL_TIME_S).min(1.0);
            self.level_db += (level - self.level_db) * smoothing;
            let wanted = (AGC_TARGET_DB - self.level_db).clamp(MIN_GAIN_DB, AGC_MAX_GAIN_DB);
            let step = if wanted > self.gain_db {
                (RISE_DB_PER_S * seconds).min(wanted - self.gain_db)
            } else {
                -(FALL_DB_PER_S * seconds).min(self.gain_db - wanted)
            };
            let start = db_to_linear(self.gain_db);
            self.gain_db += step;
            let end = db_to_linear(self.gain_db);
            // Linear ramp across the frame: no step in the waveform.
            let count = frame.len() as f32;
            for (i, sample) in frame.iter_mut().enumerate() {
                let gain = start + (end - start) * (i as f32 + 1.0) / count;
                *sample = self.limit(*sample * gain);
            }
        } else {
            let gain = db_to_linear(self.gain_db);
            for sample in frame.iter_mut() {
                *sample = self.limit(*sample * gain);
            }
        }
    }
}
