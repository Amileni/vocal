//! Sample rate conversion: windowed-sinc interpolation with an exact rational step.
//!
//! Devices may run at 44.1 kHz or 96 kHz while vocal works at 48 kHz. Each output frame is a
//! weighted sum of the [`TAPS`] input frames around its position. The weights come from a table
//! of [`PHASES`] filter positions, interpolated linearly, so `process` does no allocation and no
//! trigonometry. The step between output frames is kept as an exact fraction: no drift.

use crate::AudioError;

/// Input frames weighed for each output frame.
const TAPS: usize = 64;
const HALF: usize = TAPS / 2;
/// Filter positions in the table, between two input frames.
const PHASES: usize = 256;
/// Cut-off, as a share of the lower of the two Nyquist frequencies (19.8 kHz at 44.1 kHz).
const CUTOFF: f64 = 0.9;

/// Converts interleaved frames from one sample rate to another, one frame at a time.
#[derive(Debug, Clone)]
pub struct Resampler {
    channels: usize,
    /// Identical rates: frames pass through.
    passthrough: bool,
    /// Output frames advance by `step / outputs` input frames.
    step: u64,
    outputs: u64,
    /// Position of the next output frame: `whole + fraction / outputs` input frames.
    whole: u64,
    fraction: u64,
    /// Input frames received.
    received: u64,
    /// The last `TAPS` input frames, written twice so that they read as one slice.
    history: Vec<f32>,
    /// `(PHASES + 1) * TAPS` weights; row `p` is for a position `p / PHASES` past a frame.
    table: Vec<f32>,
    weights: Vec<f32>,
    frame: Vec<f32>,
}

impl Resampler {
    /// A converter from `from_rate` to `to_rate` for frames of `channels` samples.
    pub fn new(from_rate: u32, to_rate: u32, channels: usize) -> Result<Self, AudioError> {
        if from_rate == 0 || to_rate == 0 {
            return Err(AudioError::Format(format!(
                "sample rate {from_rate} Hz to {to_rate} Hz"
            )));
        }
        if channels == 0 {
            return Err(AudioError::Channels(0));
        }
        let divisor = gcd(u64::from(from_rate), u64::from(to_rate));
        let cutoff = CUTOFF * f64::from(from_rate.min(to_rate)) / 2.0 / f64::from(from_rate);
        Ok(Resampler {
            channels,
            passthrough: from_rate == to_rate,
            step: u64::from(from_rate) / divisor,
            outputs: u64::from(to_rate) / divisor,
            whole: 0,
            fraction: 0,
            received: 0,
            history: vec![0.0; 2 * TAPS * channels],
            table: table(cutoff),
            weights: vec![0.0; TAPS],
            frame: vec![0.0; channels],
        })
    }

    /// Takes one input frame and calls `emit` with each output frame that is now complete.
    /// Output is delayed by half the filter: 32 input frames (0.7 ms at 44.1 kHz).
    pub fn process(&mut self, frame: &[f32], mut emit: impl FnMut(&[f32])) {
        let channels = self.channels;
        if frame.len() != channels {
            return;
        }
        if self.passthrough {
            emit(frame);
            return;
        }
        let slot = (self.received % TAPS as u64) as usize;
        self.history[slot * channels..(slot + 1) * channels].copy_from_slice(frame);
        self.history[(slot + TAPS) * channels..(slot + TAPS + 1) * channels].copy_from_slice(frame);
        self.received += 1;
        // The window is the last TAPS frames; it is complete for an output at `whole` once
        // frame `whole + HALF` has arrived.
        let start = (self.received % TAPS as u64) as usize;
        while self.whole + (HALF as u64) < self.received {
            let position = self.fraction as f64 / self.outputs as f64 * PHASES as f64;
            let row = (position as usize).min(PHASES - 1);
            let between = (position - row as f64) as f32;
            let (low, high) = self.table[row * TAPS..(row + 2) * TAPS].split_at(TAPS);
            for ((weight, a), b) in self.weights.iter_mut().zip(low).zip(high) {
                *weight = a + (b - a) * between;
            }
            let window = &self.history[start * channels..(start + TAPS) * channels];
            for (channel, out) in self.frame.iter_mut().enumerate() {
                *out = window
                    .iter()
                    .skip(channel)
                    .step_by(channels)
                    .zip(&self.weights)
                    .map(|(sample, weight)| sample * weight)
                    .sum();
            }
            emit(&self.frame);
            self.fraction += self.step;
            self.whole += self.fraction / self.outputs;
            self.fraction %= self.outputs;
        }
    }

    /// Most output frames one input frame can produce.
    pub fn max_outputs_per_input(&self) -> usize {
        if self.passthrough {
            1
        } else {
            self.outputs.div_ceil(self.step) as usize
        }
    }
}

fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// Low-pass windowed-sinc weights. Row `p`, weight `j` applies to the input frame at distance
/// `p / PHASES + HALF - 1 - j` before the output position. Each row sums to 1.
fn table(cutoff: f64) -> Vec<f32> {
    use std::f64::consts::PI;
    let mut table = Vec::with_capacity((PHASES + 1) * TAPS);
    for row in 0..=PHASES {
        let mut weights = [0.0f64; TAPS];
        for (tap, weight) in weights.iter_mut().enumerate() {
            let distance = row as f64 / PHASES as f64 + HALF as f64 - 1.0 - tap as f64;
            let x = 2.0 * cutoff * distance;
            let sinc = if x.abs() < 1e-9 {
                1.0
            } else {
                (PI * x).sin() / (PI * x)
            };
            // Blackman window over [-HALF, HALF].
            let w = PI * distance / HALF as f64;
            let window = 0.42 + 0.5 * w.cos() + 0.08 * (2.0 * w).cos();
            *weight = sinc * window.max(0.0);
        }
        let sum: f64 = weights.iter().sum();
        table.extend(weights.iter().map(|w| (w / sum) as f32));
    }
    table
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, freq: f64, amplitude: f32, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|i| {
                let t = i as f64 / f64::from(rate);
                amplitude * (2.0 * std::f64::consts::PI * freq * t).sin() as f32
            })
            .collect()
    }

    fn resample_mono(from: u32, to: u32, input: &[f32]) -> Vec<f32> {
        let mut resampler = Resampler::new(from, to, 1).unwrap();
        let mut output = Vec::new();
        for &sample in input {
            resampler.process(&[sample], |frame| output.extend_from_slice(frame));
        }
        output
    }

    /// Frequency from the upward zero crossings, between the first and the last one.
    fn measured_frequency(rate: u32, samples: &[f32]) -> f64 {
        let crossings: Vec<f64> = samples
            .windows(2)
            .enumerate()
            .filter(|(_, w)| w[0] < 0.0 && w[1] >= 0.0)
            .map(|(i, w)| i as f64 + f64::from(w[0] / (w[0] - w[1])))
            .collect();
        let (first, last) = (crossings[0], crossings[crossings.len() - 1]);
        (crossings.len() - 1) as f64 * f64::from(rate) / (last - first)
    }

    fn rms(samples: &[f32]) -> f32 {
        (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
    }

    #[test]
    fn resample_44100_to_48000() {
        let input = sine(44_100, 1000.0, 0.5, 44_100);
        let output = resample_mono(44_100, 48_000, &input);
        // One second in, one second out, less the filter delay.
        assert!(
            (47_900..=48_000).contains(&output.len()),
            "{}",
            output.len()
        );
        let steady = &output[1000..47_000];
        let frequency = measured_frequency(48_000, steady);
        assert!((frequency - 1000.0).abs() < 0.5, "{frequency} Hz");
        let level = rms(steady) / (0.5 / 2f32.sqrt());
        assert!((0.98..=1.02).contains(&level), "level {level}");
    }

    #[test]
    fn resample_48000_to_44100() {
        let input = sine(48_000, 440.0, 0.5, 48_000);
        let output = resample_mono(48_000, 44_100, &input);
        assert!(
            (44_000..=44_100).contains(&output.len()),
            "{}",
            output.len()
        );
        let steady = &output[1000..43_000];
        let frequency = measured_frequency(44_100, steady);
        assert!((frequency - 440.0).abs() < 0.5, "{frequency} Hz");
    }

    #[test]
    fn downsampling_removes_what_cannot_be_represented() {
        // 23 kHz fits at 48 kHz but not at 44.1 kHz, where it would fold back to 21.1 kHz.
        let input = sine(48_000, 23_000.0, 0.5, 48_000);
        let output = resample_mono(48_000, 44_100, &input);
        let level = rms(&output[1000..43_000]);
        assert!(level < 0.005, "rms {level}");
    }

    #[test]
    fn same_rate_is_unchanged() {
        let input = sine(48_000, 1000.0, 0.5, 480);
        assert_eq!(resample_mono(48_000, 48_000, &input), input);
    }

    #[test]
    fn stereo_channels_stay_apart() {
        let mut resampler = Resampler::new(44_100, 48_000, 2).unwrap();
        let mut output = Vec::new();
        for _ in 0..4410 {
            resampler.process(&[0.25, -0.5], |frame| output.extend_from_slice(frame));
        }
        let last = &output[output.len() - 2..];
        assert!(
            (last[0] - 0.25).abs() < 1e-3 && (last[1] + 0.5).abs() < 1e-3,
            "{last:?}"
        );
    }

    #[test]
    fn zero_rate_is_refused() {
        assert!(Resampler::new(0, 48_000, 1).is_err());
        assert!(Resampler::new(48_000, 48_000, 0).is_err());
    }
}
