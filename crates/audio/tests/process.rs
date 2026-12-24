//! Capture processing (T2.6).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::f32::consts::TAU;

use vocal_audio::{
    AGC_CEILING, AudioProfile, AudioStage, ProcessingSettings, Processor, SAMPLE_RATE,
    frame_samples, level_db,
};

// ------------------------------------------------------------------ counting allocator

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

struct CountingAllocator;

fn count() {
    // `try_with`: thread-local storage may be gone while a thread exits.
    let _ = COUNTING.try_with(|counting| {
        if counting.get() {
            let _ = ALLOCATIONS.try_with(|n| n.set(n.get() + 1));
        }
    });
}

// SAFETY: forwards every call to the system allocator unchanged; only counts calls.
#[allow(unsafe_code)]
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: same contract as the caller's.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: same contract as the caller's.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count();
        // SAFETY: same contract as the caller's.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

/// Allocations made by `f` on this thread.
fn allocations_in(f: impl FnOnce()) -> usize {
    ALLOCATIONS.with(|n| n.set(0));
    COUNTING.with(|c| c.set(true));
    f();
    COUNTING.with(|c| c.set(false));
    ALLOCATIONS.with(Cell::get)
}

// ------------------------------------------------------------------ signals

const RATE: f32 = SAMPLE_RATE as f32;

/// Deterministic white noise in [-1, 1].
struct Noise(u32);

impl Noise {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as f32 / u32::MAX as f32 * 2.0 - 1.0
    }
}

/// Scales `signal` to an RMS level of `db` dBFS.
fn at_level(mut signal: Vec<f32>, db: f32) -> Vec<f32> {
    let gain = 10f32.powf((db - level_db(&signal)) / 20.0);
    signal.iter_mut().for_each(|s| *s *= gain);
    signal
}

fn white_noise(seconds: f32, db: f32) -> Vec<f32> {
    let mut noise = Noise(7);
    at_level(
        (0..(seconds * RATE) as usize)
            .map(|_| noise.next())
            .collect(),
        db,
    )
}

/// Harmonics of a 150 Hz voice with a 4 Hz syllable envelope.
fn speech_like(seconds: f32, db: f32) -> Vec<f32> {
    let signal = (0..(seconds * RATE) as usize)
        .map(|i| {
            let t = i as f32 / RATE;
            let envelope = 0.75 + 0.25 * (TAU * 4.0 * t).sin();
            let voice: f32 = (1..=8)
                .map(|h| (TAU * 150.0 * h as f32 * t).sin() / h as f32)
                .sum();
            envelope * voice
        })
        .collect();
    at_level(signal, db)
}

fn tone(seconds: f32, db: f32) -> Vec<f32> {
    let signal = (0..(seconds * RATE) as usize)
        .map(|i| (TAU * 440.0 * i as f32 / RATE).sin())
        .collect();
    at_level(signal, db)
}

fn only(change: impl FnOnce(&mut ProcessingSettings)) -> ProcessingSettings {
    let mut settings = ProcessingSettings {
        enabled: true,
        noise_suppression: false,
        gain_control: false,
        echo_cancellation: false,
        vad_threshold_db: -45.0,
    };
    change(&mut settings);
    settings
}

/// Runs `mic` (and `played`, same length or empty) through the processor frame by frame.
fn run(processor: &mut Processor, frame: usize, mic: &[f32], played: &[f32]) -> Vec<f32> {
    let mut out = Vec::with_capacity(mic.len());
    let mut buffer = vec![0.0; frame];
    for (i, chunk) in mic.chunks_exact(frame).enumerate() {
        buffer.copy_from_slice(chunk);
        let reference = played.get(i * frame..(i + 1) * frame).unwrap_or(&[]);
        processor.process(&mut buffer, reference);
        out.extend_from_slice(&buffer);
    }
    out
}

fn tail(signal: &[f32], seconds: f32) -> &[f32] {
    &signal[signal.len() - (seconds * RATE) as usize..]
}

// ------------------------------------------------------------------ tests

#[test]
fn disabled_is_bit_exact() {
    let mic = speech_like(1.0, -30.0);
    let played = white_noise(1.0, -20.0);
    let settings = ProcessingSettings {
        enabled: false,
        ..ProcessingSettings::default()
    };
    for profile in [
        AudioProfile::Voice,
        AudioProfile::LowLatency,
        AudioProfile::Eco,
    ] {
        let mut processor = Processor::new(profile, settings);
        let frame = frame_samples(profile);
        let n = mic.len() / frame * frame;
        assert_eq!(
            run(&mut processor, frame, &mic[..n], &played[..n]),
            mic[..n]
        );
    }
}

#[test]
fn music_profile_is_never_processed() {
    // Stereo, 20 ms frames, every switch on.
    let mut processor = Processor::new(AudioProfile::Music, ProcessingSettings::default());
    let mic = speech_like(1.0, -40.0);
    let frame = 2 * frame_samples(AudioProfile::Music);
    let n = mic.len() / frame * frame;
    assert_eq!(run(&mut processor, frame, &mic[..n], &[]), mic[..n]);
}

#[test]
fn noise_suppression_lowers_noise() {
    let mut processor = Processor::new(AudioProfile::Voice, only(|s| s.noise_suppression = true));
    let noise = white_noise(6.0, -30.0);
    let out = run(&mut processor, 480, &noise, &[]);
    // RNNoise's attenuation moves from second to second: measure after 1 s of adaptation.
    let reduction = level_db(tail(&noise, 5.0)) - level_db(tail(&out, 5.0));
    assert!(reduction >= 10.0, "noise lowered by {reduction:.1} dB only");
}

#[test]
fn agc_reaches_target() {
    let mut processor = Processor::new(AudioProfile::Voice, only(|s| s.gain_control = true));
    let speech = speech_like(8.0, -40.0);
    let out = run(&mut processor, 480, &speech, &[]);
    let level = level_db(tail(&out, 1.0));
    assert!((level + 18.0).abs() <= 3.0, "ends at {level:.1} dBFS");
}

#[test]
fn agc_never_adds_more_than_20_db() {
    // The threshold under the signal: the gain only adapts during voice activity.
    let settings = only(|s| {
        s.gain_control = true;
        s.vad_threshold_db = -60.0;
    });
    let mut processor = Processor::new(AudioProfile::Voice, settings);
    let speech = speech_like(10.0, -55.0);
    let out = run(&mut processor, 480, &speech, &[]);
    let gain = level_db(tail(&out, 1.0)) - level_db(tail(&speech, 1.0));
    assert!(gain <= 20.5, "gain {gain:.1} dB");
    assert!(
        gain >= 15.0,
        "gain {gain:.1} dB: the gain should have risen"
    );
}

#[test]
fn agc_limits_peaks_instead_of_clipping() {
    // A quiet talker raises the gain, then shouts.
    let mut processor = Processor::new(AudioProfile::Voice, only(|s| s.gain_control = true));
    let mut input = speech_like(6.0, -38.0);
    input.extend(speech_like(1.0, -14.0));
    let out = run(&mut processor, 480, &input, &[]);
    let peak = out.iter().fold(0.0f32, |max, s| max.max(s.abs()));
    assert!(peak <= AGC_CEILING + 1e-4, "peak {peak}");
}

#[test]
fn agc_does_not_pump_on_stressed_syllables() {
    // Every second, 150 ms are 12 dB stronger: the gain must not dip after each one.
    let mut processor = Processor::new(AudioProfile::Voice, only(|s| s.gain_control = true));
    let mut input = speech_like(16.0, -34.0);
    for second in input.chunks_mut(SAMPLE_RATE as usize) {
        second[..7200].iter_mut().for_each(|s| *s *= 4.0);
    }
    let out = run(&mut processor, 480, &input, &[]);
    let gains: Vec<f32> = input
        .as_chunks::<480>()
        .0
        .iter()
        .zip(out.as_chunks::<480>().0)
        .enumerate()
        .skip(1000)
        // The stressed syllables themselves may be limited.
        .filter(|(i, _)| i % 100 >= 25)
        .map(|(_, (i, o))| level_db(o) - level_db(i))
        .collect();
    let max = gains.iter().copied().fold(f32::MIN, f32::max);
    let min = gains.iter().copied().fold(f32::MAX, f32::min);
    assert!(
        max - min <= 2.0,
        "the gain moves from {min:.1} to {max:.1} dB"
    );
}

#[test]
fn echo_cancellation_is_off_by_default() {
    // With a headset there is no echo, and `aec3` still removes parts of the voice whenever
    // someone else talks (docs/decisions.md, 2026-12-24).
    let settings = ProcessingSettings::default();
    assert!(!settings.echo_cancellation);
    assert!(settings.enabled && settings.noise_suppression && settings.gain_control);
}

#[test]
fn vad_hold_is_200_ms() {
    let mut processor = Processor::new(AudioProfile::Voice, only(|_| {}));
    let frame = 480;
    let mut buffer = vec![0.0; frame];
    let signal = tone(0.5, -20.0);
    for chunk in signal.chunks_exact(frame) {
        buffer.copy_from_slice(chunk);
        assert!(processor.process(&mut buffer, &[]).speaking);
    }
    // Silence: 200 ms is 20 frames of 10 ms.
    let mut speaking_frames = 0;
    for _ in 0..50 {
        buffer.fill(0.0);
        if processor.process(&mut buffer, &[]).speaking {
            speaking_frames += 1;
        }
    }
    assert!(
        (19..=21).contains(&speaking_frames),
        "held {speaking_frames} frames"
    );
}

#[test]
fn vad_threshold_is_respected() {
    // Every stage off, then the defaults (gain control on): the gain must not open it.
    for base in [only(|_| {}), ProcessingSettings::default()] {
        let settings = ProcessingSettings {
            vad_threshold_db: -30.0,
            ..base
        };
        let mut processor = Processor::new(AudioProfile::Voice, settings);
        let signal = tone(5.0, -36.0);
        let mut buffer = vec![0.0; 480];
        for chunk in signal.as_chunks::<480>().0 {
            buffer.copy_from_slice(chunk);
            let activity = processor.process(&mut buffer, &[]);
            assert!(
                !activity.speaking,
                "opened at {:.1} dBFS with {settings:?}",
                activity.level_db
            );
        }
    }
}

#[test]
fn agc_holds_its_gain_in_pauses() {
    let mut processor = Processor::new(AudioProfile::Voice, only(|s| s.gain_control = true));
    // Speech, 2 s of quiet noise under the voice activity threshold, speech again.
    let mut input = speech_like(4.0, -25.0);
    input.extend(white_noise(2.0, -55.0));
    input.extend(speech_like(1.0, -25.0));
    let out = run(&mut processor, 480, &input, &[]);
    let window = (0.1 * RATE) as usize;
    let first_end = 4 * SAMPLE_RATE as usize;
    let second_start = 6 * SAMPLE_RATE as usize;
    let gain = |at: usize| level_db(&out[at..at + window]) - level_db(&input[at..at + window]);
    let before = gain(first_end - window);
    let after = gain(second_start);
    assert!(
        (after - before).abs() <= 3.0,
        "gain {before:.1} dB before the pause, {after:.1} dB after"
    );
}

#[test]
fn echo_is_reduced() {
    let mut processor = Processor::new(AudioProfile::Voice, only(|s| s.echo_cancellation = true));
    let delay = 30 * 48;
    let played = white_noise(4.0, -20.0);
    // The microphone hears the speakers 30 ms later.
    let mut mic = vec![0.0; delay];
    mic.extend_from_slice(&played[..played.len() - delay]);
    let out = run(&mut processor, 480, &mic, &played);
    let after_2s = (2.0 * RATE) as usize;
    let reduction = level_db(&mic[after_2s..]) - level_db(&out[after_2s..]);
    assert!(reduction >= 15.0, "echo lowered by {reduction:.1} dB only");
}

#[test]
fn process_does_not_allocate() {
    // Echo cancellation allocates inside `aec3` (decision recorded in docs/decisions.md).
    let settings = ProcessingSettings {
        echo_cancellation: false,
        ..ProcessingSettings::default()
    };
    for profile in [
        AudioProfile::Voice,
        AudioProfile::LowLatency,
        AudioProfile::Eco,
    ] {
        let mut processor = Processor::new(profile, settings);
        processor
            .capture_stages_mut()
            .push(Box::new(Scale { factor: 0.5 }));
        let frame = frame_samples(profile);
        let mic = speech_like(1.0, -30.0);
        let mut buffer = vec![0.0; frame];
        // Warm-up outside the count.
        buffer.copy_from_slice(&mic[..frame]);
        processor.process(&mut buffer, &[]);
        let allocations = allocations_in(|| {
            for chunk in mic.chunks_exact(frame) {
                buffer.copy_from_slice(chunk);
                processor.process(&mut buffer, &[]);
            }
            processor.set_settings(ProcessingSettings {
                noise_suppression: false,
                ..settings
            });
            processor.process(&mut buffer, &[]);
        });
        assert_eq!(allocations, 0, "{profile:?}");
    }
}

#[test]
fn every_profile_frame_size_works() {
    let speech = speech_like(3.0, -30.0);
    for profile in [
        AudioProfile::LowLatency,
        AudioProfile::Voice,
        AudioProfile::Eco,
        AudioProfile::Lossy,
    ] {
        let mut processor = Processor::new(profile, ProcessingSettings::default());
        let frame = frame_samples(profile);
        let n = speech.len() / frame * frame;
        let out = run(&mut processor, frame, &speech[..n], &[]);
        assert_eq!(out.len(), n);
        let level = level_db(tail(&out, 1.0));
        assert!(level > -40.0, "{profile:?}: speech lost ({level:.1} dBFS)");
        assert!(out.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
    }
}

#[test]
fn low_latency_frames_are_delayed_by_5_ms() {
    // With echo cancellation on, a 5 ms frame waits 5 ms for its block, on top of the delay of
    // the canceller's own band filters, which every profile has.
    let first_sound = |profile| {
        let mut processor = Processor::new(profile, only(|s| s.echo_cancellation = true));
        let mut signal = vec![0.0; 4800];
        signal[100] = 0.5;
        let out = run(&mut processor, frame_samples(profile), &signal, &[]);
        out.iter().position(|&s| s.abs() > 1e-4).unwrap()
    };
    let voice = first_sound(AudioProfile::Voice);
    let low_latency = first_sound(AudioProfile::LowLatency);
    assert_eq!(low_latency - voice, 240);
    eprintln!("echo canceller delay: {} samples", voice - 100);
}

#[test]
fn without_echo_and_noise_processing_adds_no_delay() {
    // Gain control and a custom stage only: the 5 ms frames are processed as they come.
    let mut processor = Processor::new(AudioProfile::LowLatency, only(|s| s.gain_control = true));
    processor
        .capture_stages_mut()
        .push(Box::new(Scale { factor: 0.5 }));
    assert_eq!(processor.latency_samples(), 0);
    let mut signal = vec![0.0; 2400];
    signal[100] = 0.5;
    let out = run(&mut processor, 240, &signal, &[]);
    assert_eq!(out.iter().position(|&s| s != 0.0), Some(100));
    assert!(
        (out[100] - 0.25).abs() < 1e-3,
        "the stage still runs: {}",
        out[100]
    );
}

/// Multiplies every sample.
struct Scale {
    factor: f32,
}

impl AudioStage for Scale {
    fn name(&self) -> &str {
        "scale"
    }

    fn process(&mut self, frame: &mut [f32], _channels: u16) {
        frame.iter_mut().for_each(|s| *s *= self.factor);
    }
}

/// Records the level of what it sees, then silences it.
struct Probe {
    levels: std::sync::Arc<std::sync::Mutex<Vec<f32>>>,
}

impl AudioStage for Probe {
    fn name(&self) -> &str {
        "probe"
    }

    fn process(&mut self, frame: &mut [f32], _channels: u16) {
        if let Ok(mut levels) = self.levels.try_lock() {
            levels.push(level_db(frame));
        }
        frame.fill(0.0);
    }
}

#[test]
fn custom_stage_runs_in_order() {
    let levels = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut processor = Processor::new(AudioProfile::Voice, only(|s| s.gain_control = true));
    processor
        .capture_stages_mut()
        .push(Box::new(Scale { factor: 0.5 }));
    processor.capture_stages_mut().push(Box::new(Probe {
        levels: levels.clone(),
    }));
    assert_eq!(
        processor.capture_stages_mut().names().collect::<Vec<_>>(),
        ["scale", "probe"]
    );
    let speech = speech_like(8.0, -40.0);
    let out = run(&mut processor, 480, &speech, &[]);
    assert!(
        out.iter().all(|&s| s == 0.0),
        "the last stage's output is sent"
    );
    // The probe saw the gain control's output (about −18 dBFS), halved by the first stage.
    let seen = *levels.lock().unwrap().last().unwrap();
    assert!(
        (seen - (-18.0 - 6.0)).abs() <= 3.5,
        "probe saw {seen:.1} dBFS"
    );

    // The "all off" switch bypasses custom stages too.
    processor.set_settings(ProcessingSettings {
        enabled: false,
        ..processor.settings()
    });
    let mut frame = speech[..480].to_vec();
    processor.process(&mut frame, &[]);
    assert_eq!(frame, speech[..480]);
}

/// Lag, within `around ± 40` samples, where `out` best matches `input`, and the normalized
/// correlation there.
fn best_lag(input: &[f32], out: &[f32], around: usize) -> (usize, f32) {
    let range = 48_000..input.len() - 2_000;
    let energy = |x: &[f32], d: usize| range.clone().map(|i| x[i + d] * x[i + d]).sum::<f32>();
    (around.saturating_sub(40)..around + 40)
        .map(|d| {
            let c: f32 = range.clone().map(|i| input[i] * out[i + d]).sum();
            (d, c / (energy(input, 0) * energy(out, d)).sqrt())
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap()
}

#[test]
fn reported_latency_matches_the_measured_delay() {
    let combos = [
        only(|s| s.echo_cancellation = true),
        only(|s| s.noise_suppression = true),
        only(|s| {
            s.echo_cancellation = true;
            s.noise_suppression = true;
        }),
        only(|s| s.gain_control = true),
    ];
    for profile in [AudioProfile::Voice, AudioProfile::LowLatency] {
        for settings in combos {
            let mut processor = Processor::new(profile, settings);
            let expected = processor.latency_samples();
            let frame = frame_samples(profile);
            let mut input = white_noise(2.0, -12.0);
            input.truncate(input.len() / 960 * 960);
            let out = run(&mut processor, frame, &input, &[]);
            let (lag, correlation) = best_lag(&input, &out, expected);
            assert!(
                lag.abs_diff(expected) <= 8 && correlation > 0.5,
                "{profile:?} {settings:?}: reported {expected}, measured {lag} (r = {correlation:.2})"
            );
        }
    }
}
