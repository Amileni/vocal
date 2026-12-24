//! Capture processing (`docs/spec/04-audio.md`, "Processing"): echo cancellation, noise
//! suppression, automatic gain and voice activity detection, plus the `AudioStage` chains that
//! later plugins will extend (decision D13).
//!
//! Echo cancellation and noise suppression work on 10 ms mono blocks. A 10 or 20 ms frame is
//! one or two blocks; a 5 ms frame waits for the next one, so these two add 5 ms to the
//! `LowLatency` profile. With both off, gain control, custom stages and voice activity work on
//! the frame itself, with no delay. Disabled processing, and the `Music` profile, pass the
//! frame through untouched.

use crate::AudioProfile;
use crate::aec::EchoCanceller;
use crate::agc::GainControl;
use crate::ns::NoiseSuppressor;
use crate::vad::{Vad, level_db};

/// Samples in one processing block: 10 ms at 48 kHz, mono.
pub const BLOCK: usize = 480;
/// Largest frame processed: 20 ms mono. Longer frames pass through untouched.
const MAX_FRAME: usize = 2 * BLOCK;
/// Delay of `nnnoiseless`, in samples: one block.
const NOISE_SUPPRESSION_DELAY: usize = BLOCK;
/// Delay of `aec3`, in samples (about 9 ms), measured
/// (`reported_latency_matches_the_measured_delay`).
const ECHO_CANCELLATION_DELAY: usize = 430;
/// Room in each queue: one block waiting plus the largest frame.
const QUEUE: usize = BLOCK + MAX_FRAME;

/// What the user turned on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProcessingSettings {
    /// The single "all off" switch: `false` bypasses every stage, custom ones included.
    pub enabled: bool,
    pub noise_suppression: bool,
    pub gain_control: bool,
    pub echo_cancellation: bool,
    /// Voice activity threshold, in dBFS.
    pub vad_threshold_db: f32,
}

impl Default for ProcessingSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            noise_suppression: true,
            gain_control: true,
            // Only useful with loudspeakers, and harmful to the voice without echo.
            echo_cancellation: false,
            vad_threshold_db: -45.0,
        }
    }
}

/// Voice activity of the last frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Activity {
    /// Above the threshold, or less than 200 ms after it was.
    pub speaking: bool,
    /// RMS level the threshold is compared with, in dBFS: after echo cancellation and noise
    /// suppression, before the gain.
    pub level_db: f32,
}

/// One processing step, run in order with the others of its chain. `process` is called on the
/// audio processing thread for each block or frame: no allocation, no lock, no logging.
pub trait AudioStage: Send {
    fn name(&self) -> &str;
    /// `frame` holds interleaved samples of `channels` channels.
    fn process(&mut self, frame: &mut [f32], channels: u16);
}

/// An ordered list of stages.
#[derive(Default)]
pub struct StageChain {
    stages: Vec<Box<dyn AudioStage>>,
}

impl StageChain {
    /// Adds a stage after the others.
    pub fn push(&mut self, stage: Box<dyn AudioStage>) {
        self.stages.push(stage);
    }

    pub fn len(&self) -> usize {
        self.stages.len()
    }

    pub fn is_empty(&self) -> bool {
        self.stages.is_empty()
    }

    /// Stage names, in order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.stages.iter().map(|s| s.name())
    }

    /// Runs every stage, in order.
    pub fn process(&mut self, frame: &mut [f32], channels: u16) {
        for stage in &mut self.stages {
            stage.process(frame, channels);
        }
    }
}

/// A first-in first-out queue of samples with a fixed capacity.
struct Queue {
    data: [f32; QUEUE],
    len: usize,
}

impl Queue {
    fn new() -> Self {
        Self {
            data: [0.0; QUEUE],
            len: 0,
        }
    }

    fn clear_with_zeros(&mut self, zeros: usize) {
        self.len = zeros.min(QUEUE);
        self.data[..self.len].fill(0.0);
    }

    fn push(&mut self, samples: &[f32]) {
        let n = samples.len().min(QUEUE - self.len);
        self.data[self.len..self.len + n].copy_from_slice(&samples[..n]);
        self.len += n;
    }

    fn push_zeros(&mut self, count: usize) {
        let n = count.min(QUEUE - self.len);
        self.data[self.len..self.len + n].fill(0.0);
        self.len += n;
    }

    /// Moves the first `out.len()` samples into `out`; missing samples are zeros.
    fn pop(&mut self, out: &mut [f32]) {
        let n = out.len().min(self.len);
        out[..n].copy_from_slice(&self.data[..n]);
        out[n..].fill(0.0);
        self.data.copy_within(n..self.len, 0);
        self.len -= n;
    }
}

/// Capture processing for one profile.
///
/// Not `Send`: the echo canceller of `aec3` is not. Create it on the thread that uses it,
/// passing the custom stages (which are `Send`) to [`Processor::with_stages`].
pub struct Processor {
    settings: ProcessingSettings,
    /// `Music`: never processed.
    music: bool,
    frame_samples: usize,
    channels: u16,
    echo: Option<EchoCanceller>,
    noise: NoiseSuppressor,
    gain: GainControl,
    stages: StageChain,
    vad: Vad,
    mic_in: Queue,
    played_in: Queue,
    out: Queue,
    /// Whether the queues hold the state of a processed stream.
    primed: bool,
    /// Last voice activity decision and level, kept across 5 ms frames that fill no block.
    speaking: bool,
    level: f32,
    block: [f32; BLOCK],
    played: [f32; BLOCK],
}

impl Processor {
    pub fn new(profile: AudioProfile, settings: ProcessingSettings) -> Self {
        Self::with_stages(profile, settings, StageChain::default())
    }

    /// With `stages` run after the built-in ones.
    pub fn with_stages(
        profile: AudioProfile,
        settings: ProcessingSettings,
        stages: StageChain,
    ) -> Self {
        let profile_settings = crate::settings(profile);
        let music = profile == AudioProfile::Music;
        let mut processor = Self {
            settings,
            music,
            frame_samples: profile_settings.frame_samples,
            channels: profile_settings.channels,
            echo: (!music).then(EchoCanceller::new),
            noise: NoiseSuppressor::new(),
            gain: GainControl::new(),
            stages,
            vad: Vad::new(),
            mic_in: Queue::new(),
            played_in: Queue::new(),
            out: Queue::new(),
            primed: false,
            speaking: false,
            level: crate::SILENCE_DB,
            block: [0.0; BLOCK],
            played: [0.0; BLOCK],
        };
        processor.set_settings(settings);
        processor
    }

    /// Takes effect at the next frame. No allocation.
    pub fn set_settings(&mut self, settings: ProcessingSettings) {
        self.settings = settings;
        self.noise.enabled = settings.noise_suppression;
        self.gain.enabled = settings.gain_control;
    }

    pub fn settings(&self) -> ProcessingSettings {
        self.settings
    }

    /// Stages run after the built-in ones (noise suppression, then gain control), on the same
    /// mono audio: 10 ms blocks while echo cancellation or noise suppression is on, otherwise
    /// the frames themselves.
    pub fn capture_stages_mut(&mut self) -> &mut StageChain {
        &mut self.stages
    }

    /// Whether the settings need 10 ms blocks: echo cancellation and noise suppression do.
    fn needs_blocks(&self) -> bool {
        self.settings.noise_suppression || (self.settings.echo_cancellation && self.echo.is_some())
    }

    /// Samples a frame waits for its block: 240 for 5 ms frames, otherwise 0.
    fn block_wait(&self) -> usize {
        (BLOCK - self.frame_samples % BLOCK) % BLOCK
    }

    /// Delay added to the microphone signal with the current settings, in samples per
    /// channel: noise suppression adds 10 ms (RNNoise's overlapping windows), echo
    /// cancellation about 9 ms (inside `aec3`, measured), and while either is on a
    /// 5 ms frame waits 5 ms for its block. Gain control, custom stages and voice activity add
    /// nothing.
    pub fn latency_samples(&self) -> usize {
        let bypass = !self.settings.enabled || self.music || self.channels != 1;
        if bypass || !self.needs_blocks() {
            return 0;
        }
        let mut latency = self.block_wait();
        if self.settings.noise_suppression {
            latency += NOISE_SUPPRESSION_DELAY;
        }
        if self.settings.echo_cancellation && self.echo.is_some() {
            latency += ECHO_CANCELLATION_DELAY;
        }
        latency
    }

    /// Processes one frame of microphone signal in place. `played` is what the speakers
    /// played during the same frame (empty if nothing plays); echo cancellation removes it.
    pub fn process(&mut self, mic: &mut [f32], played: &[f32]) -> Activity {
        let bypass = !self.settings.enabled
            || self.music
            || self.channels != 1
            || mic.is_empty()
            || mic.len() > MAX_FRAME;
        if bypass {
            self.primed = false;
            self.level = level_db(mic);
            let per_channel = mic.len() / usize::from(self.channels.max(1));
            self.speaking =
                self.vad
                    .update(self.level, self.settings.vad_threshold_db, per_channel);
        } else if self.needs_blocks() {
            self.process_blocks(mic, played);
        } else {
            self.process_frame(mic);
        }
        Activity {
            speaking: self.speaking,
            level_db: self.level,
        }
    }

    /// Without echo cancellation and noise suppression: gain and custom stages on the frame
    /// itself, with no delay.
    fn process_frame(&mut self, mic: &mut [f32]) {
        self.primed = false;
        self.level = level_db(mic);
        self.speaking = self
            .vad
            .update(self.level, self.settings.vad_threshold_db, mic.len());
        self.gain.speaking = self.speaking;
        self.gain.process(mic, 1);
        self.stages.process(mic, 1);
    }

    fn process_blocks(&mut self, mic: &mut [f32], played: &[f32]) {
        if !self.primed {
            self.mic_in.clear_with_zeros(0);
            self.played_in.clear_with_zeros(0);
            self.out.clear_with_zeros(self.block_wait());
            self.primed = true;
        }
        self.mic_in.push(mic);
        if played.len() == mic.len() {
            self.played_in.push(played);
        } else {
            self.played_in.push_zeros(mic.len());
        }
        let cancel_echo = self.settings.echo_cancellation;
        while self.mic_in.len >= BLOCK {
            self.mic_in.pop(&mut self.block);
            self.played_in.pop(&mut self.played);
            if let (true, Some(echo)) = (cancel_echo, self.echo.as_mut()) {
                echo.render(&self.played);
                echo.capture(&mut self.block);
            }
            self.noise.process(&mut self.block, 1);
            // Voice activity before the gain, so the threshold keeps its meaning and the gain
            // can hold still in pauses.
            self.level = level_db(&self.block);
            self.speaking = self
                .vad
                .update(self.level, self.settings.vad_threshold_db, BLOCK);
            self.gain.speaking = self.speaking;
            self.gain.process(&mut self.block, 1);
            self.stages.process(&mut self.block, 1);
            self.out.push(&self.block);
        }
        self.out.pop(mic);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_keeps_order_and_pads_with_zeros() {
        let mut queue = Queue::new();
        queue.clear_with_zeros(2);
        queue.push(&[1.0, 2.0, 3.0]);
        let mut out = [9.0; 4];
        queue.pop(&mut out);
        assert_eq!(out, [0.0, 0.0, 1.0, 2.0]);
        let mut out = [9.0; 2];
        queue.pop(&mut out);
        assert_eq!(out, [3.0, 0.0]);
    }

    #[test]
    fn latency_depends_on_the_frame_and_the_settings() {
        let latency = |p, settings| Processor::new(p, settings).latency_samples();
        let all = ProcessingSettings {
            echo_cancellation: true,
            ..ProcessingSettings::default()
        };
        assert_eq!(latency(AudioProfile::LowLatency, all), 240 + 480 + 430);
        assert_eq!(latency(AudioProfile::Voice, all), 480 + 430);
        assert_eq!(latency(AudioProfile::Eco, all), 480 + 430);
        let gain_only = ProcessingSettings {
            noise_suppression: false,
            echo_cancellation: false,
            ..all
        };
        assert_eq!(latency(AudioProfile::LowLatency, gain_only), 0);
        let off = ProcessingSettings {
            enabled: false,
            ..all
        };
        assert_eq!(latency(AudioProfile::LowLatency, off), 0);
    }
}
