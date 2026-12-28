//! Notification sounds mixed into what is played (`docs/spec/04-audio.md`, sounds).

use std::sync::Arc;

/// Sounds playing at the same time, at most; one more is dropped.
const MAX_PLAYING: usize = 8;

struct Playing {
    /// Mono, 48 kHz.
    samples: Arc<[f32]>,
    gain: f32,
    at: usize,
}

/// The sounds being played, added over a mix.
#[derive(Default)]
pub struct SoundMix {
    playing: Vec<Playing>,
}

impl SoundMix {
    /// Starts a sound: mono samples at 48 kHz.
    pub fn play(&mut self, samples: Arc<[f32]>, gain: f32) {
        if self.playing.len() < MAX_PLAYING {
            self.playing.push(Playing {
                samples,
                gain,
                at: 0,
            });
        }
    }

    pub fn is_empty(&self) -> bool {
        self.playing.is_empty()
    }

    /// Adds the next samples to `mix` (interleaved), kept within [-1, 1].
    pub fn add_to(&mut self, mix: &mut [f32], channels: u16) {
        if self.playing.is_empty() {
            return;
        }
        let channels = usize::from(channels.max(1));
        for sound in &mut self.playing {
            for (frame, sample) in mix
                .chunks_exact_mut(channels)
                .zip(&sound.samples[sound.at..])
            {
                for out in frame {
                    *out += sample * sound.gain;
                }
            }
            sound.at = (sound.at + mix.len() / channels).min(sound.samples.len());
        }
        self.playing.retain(|s| s.at < s.samples.len());
        for sample in mix {
            *sample = sample.clamp(-1.0, 1.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sound_is_added_once_on_every_channel() {
        let mut sounds = SoundMix::default();
        sounds.play(Arc::from([0.1, 0.2, 0.3]), 0.5);
        let mut mix = [0.5; 4];
        sounds.add_to(&mut mix, 2);
        assert_eq!(mix, [0.55, 0.55, 0.6, 0.6]);
        let mut mix = [0.0; 4];
        sounds.add_to(&mut mix, 2);
        assert_eq!(mix, [0.15, 0.15, 0.0, 0.0]);
        assert!(sounds.is_empty());
        sounds.add_to(&mut mix, 2);
        assert_eq!(mix, [0.15, 0.15, 0.0, 0.0]);
    }

    #[test]
    fn the_mix_stays_in_range() {
        let mut sounds = SoundMix::default();
        for _ in 0..MAX_PLAYING + 3 {
            sounds.play(Arc::from([0.9, -0.9]), 1.0);
        }
        assert_eq!(sounds.playing.len(), MAX_PLAYING);
        let mut mix = [0.8, -0.8];
        sounds.add_to(&mut mix, 1);
        assert_eq!(mix, [1.0, -1.0]);
    }
}
