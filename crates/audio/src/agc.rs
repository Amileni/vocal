//! Automatic gain control: brings speech towards −18 dBFS, slowly, never above +20 dB.

use crate::SAMPLE_RATE;
use crate::process::AudioStage;
use crate::vad::level_db;

/// Level the gain aims for.
pub const AGC_TARGET_DB: f32 = -18.0;
/// Largest gain.
pub const AGC_MAX_GAIN_DB: f32 = 20.0;
/// Largest reduction.
const MIN_GAIN_DB: f32 = -20.0;
/// Blocks under this level never move the gain, even with voice activity.
const GATE_DB: f32 = -60.0;
/// The gain rises at most this fast (slow attack), and falls faster to avoid clipping.
const RISE_DB_PER_S: f32 = 6.0;
const FALL_DB_PER_S: f32 = 30.0;
/// Time constant of the level estimate.
const LEVEL_TIME_S: f32 = 0.3;

pub(crate) struct GainControl {
    pub(crate) enabled: bool,
    /// Set by the processor from the voice activity measured before the gain: the gain only
    /// adapts during speech, so pauses do not pump it up.
    pub(crate) speaking: bool,
    gain_db: f32,
    level_db: f32,
}

impl GainControl {
    pub(crate) fn new() -> Self {
        Self {
            enabled: true,
            speaking: false,
            gain_db: 0.0,
            level_db: AGC_TARGET_DB,
        }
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
                *sample = (*sample * gain).clamp(-1.0, 1.0);
            }
        } else {
            let gain = db_to_linear(self.gain_db);
            for sample in frame.iter_mut() {
                *sample = (*sample * gain).clamp(-1.0, 1.0);
            }
        }
    }
}
