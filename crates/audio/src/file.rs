//! WAV file backends, for tests and CI. They keep real-time pace, like a device.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::profile::SAMPLE_RATE;
use crate::{AudioError, CaptureBackend, PlaybackBackend};

/// 10 ms: the period of the file "devices".
const TICK_FRAMES: usize = SAMPLE_RATE as usize / 100;
const TICK: Duration = Duration::from_millis(10);

/// Sleeps until `start + tick × TICK`. Absolute deadlines: no drift over long files.
fn wait_tick(start: Instant, tick: u32) {
    let deadline = start + TICK * tick;
    let now = Instant::now();
    if deadline > now {
        std::thread::sleep(deadline - now);
    }
}

fn spawn<T: Send + 'static>(
    name: &str,
    body: impl FnOnce() -> T + Send + 'static,
) -> Result<JoinHandle<T>, AudioError> {
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(body)
        .map_err(|e| AudioError::Device(e.to_string()))
}

/// Reads a 48 kHz WAV file (16, 24 or 32-bit integer, or 32-bit float; mono or stereo) and
/// plays it into the pipeline in real time, then stops.
pub struct FileCapture {
    /// Interleaved, `file_channels` channels.
    samples: Arc<[f32]>,
    file_channels: u16,
    finished: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl FileCapture {
    pub fn open(path: &Path) -> Result<Self, AudioError> {
        let reader = hound::WavReader::open(path)?;
        let spec = reader.spec();
        if spec.sample_rate != SAMPLE_RATE {
            return Err(AudioError::Format(format!(
                "{} Hz, expected {SAMPLE_RATE} Hz",
                spec.sample_rate
            )));
        }
        if !(1..=2).contains(&spec.channels) {
            return Err(AudioError::Format(format!(
                "{} channels, expected 1 or 2",
                spec.channels
            )));
        }
        let samples: Vec<f32> = match (spec.sample_format, spec.bits_per_sample) {
            (hound::SampleFormat::Float, 32) => {
                reader.into_samples::<f32>().collect::<Result<_, _>>()?
            }
            (hound::SampleFormat::Int, bits @ (16 | 24 | 32)) => {
                let scale = 1.0 / (1u64 << (bits - 1)) as f32;
                reader
                    .into_samples::<i32>()
                    .map(|s| s.map(|s| s as f32 * scale))
                    .collect::<Result<_, _>>()?
            }
            (format, bits) => {
                return Err(AudioError::Format(format!("{bits}-bit {format:?} samples")));
            }
        };
        Ok(Self {
            samples: samples.into(),
            file_channels: spec.channels,
            finished: Arc::new(AtomicBool::new(false)),
            stop: Arc::new(AtomicBool::new(false)),
            thread: None,
        })
    }

    /// Set once the whole file has been written to the pipeline.
    pub fn finished(&self) -> Arc<AtomicBool> {
        self.finished.clone()
    }
}

impl CaptureBackend for FileCapture {
    fn start(&mut self, channels: u16, mut sink: rtrb::Producer<f32>) -> Result<(), AudioError> {
        if !(1..=2).contains(&channels) {
            return Err(AudioError::Channels(channels));
        }
        let samples = self.samples.clone();
        let from = usize::from(self.file_channels);
        let to = usize::from(channels);
        let finished = self.finished.clone();
        let stop = self.stop.clone();
        self.thread = Some(spawn("vocal-file-capture", move || {
            let start = Instant::now();
            let mut frames = samples.chunks_exact(from);
            let mut tick = 0u32;
            while !stop.load(Ordering::Acquire) {
                let mut written = 0;
                for frame in frames.by_ref() {
                    for out in 0..to {
                        let value = match (from, to) {
                            (1, _) => frame[0],
                            (_, 1) => (frame[0] + frame[1]) / 2.0,
                            _ => frame[out],
                        };
                        // Full: dropped, as a device overrun would.
                        let _ = sink.push(value);
                    }
                    written += 1;
                    if written == TICK_FRAMES {
                        break;
                    }
                }
                if written < TICK_FRAMES {
                    finished.store(true, Ordering::Release);
                    return;
                }
                tick += 1;
                wait_tick(start, tick);
            }
        })?);
        Ok(())
    }

    fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Plays the pipeline into a 48 kHz 32-bit float WAV file, in real time. Missing samples are
/// written as silence, as a device would play them.
pub struct FileSink {
    path: PathBuf,
    error: Arc<Mutex<Option<AudioError>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl FileSink {
    /// The file is created by [`PlaybackBackend::start`].
    pub fn new(path: &Path) -> Self {
        Self {
            path: path.to_owned(),
            error: Arc::default(),
            stop: Arc::new(AtomicBool::new(false)),
            thread: None,
        }
    }

    /// Where a write error is kept, readable after [`PlaybackBackend::stop`].
    pub fn error_slot(&self) -> Arc<Mutex<Option<AudioError>>> {
        self.error.clone()
    }
}

impl PlaybackBackend for FileSink {
    fn start(&mut self, channels: u16, mut source: rtrb::Consumer<f32>) -> Result<(), AudioError> {
        if !(1..=2).contains(&channels) {
            return Err(AudioError::Channels(channels));
        }
        let spec = hound::WavSpec {
            channels,
            sample_rate: SAMPLE_RATE,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut writer = hound::WavWriter::create(&self.path, spec)?;
        let error = self.error.clone();
        let stop = self.stop.clone();
        let per_tick = TICK_FRAMES * usize::from(channels);
        self.thread = Some(spawn("vocal-file-sink", move || {
            let start = Instant::now();
            let mut tick = 0u32;
            let result = (|| {
                while !stop.load(Ordering::Acquire) {
                    for _ in 0..per_tick {
                        writer.write_sample(source.pop().unwrap_or(0.0))?;
                    }
                    tick += 1;
                    wait_tick(start, tick);
                }
                writer.finalize()
            })();
            if let Err(e) = result {
                *error.lock().unwrap_or_else(PoisonError::into_inner) = Some(e.into());
            }
        })?);
        Ok(())
    }

    fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_wav(path: &Path, spec: hound::WavSpec, samples: &[i32]) {
        let mut writer = hound::WavWriter::create(path, spec).unwrap();
        for &s in samples {
            writer.write_sample(s).unwrap();
        }
        writer.finalize().unwrap();
    }

    fn int16(channels: u16, rate: u32) -> hound::WavSpec {
        hound::WavSpec {
            channels,
            sample_rate: rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        }
    }

    #[test]
    fn capture_rejects_other_sample_rates() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cd.wav");
        write_wav(&path, int16(1, 44_100), &[0; 100]);
        assert!(matches!(
            FileCapture::open(&path),
            Err(AudioError::Format(_))
        ));
    }

    #[test]
    fn capture_converts_mono_to_stereo_and_signals_the_end() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mono.wav");
        // 25 ms: two full ticks and a partial one.
        let samples: Vec<i32> = (0..1200).map(|i| (i % 100) * 100).collect();
        write_wav(&path, int16(1, 48_000), &samples);
        let mut capture = FileCapture::open(&path).unwrap();
        let finished = capture.finished();
        let (producer, mut consumer) = rtrb::RingBuffer::new(4800);
        capture.start(2, producer).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !finished.load(Ordering::Acquire) {
            assert!(Instant::now() < deadline, "never finished");
            std::thread::sleep(Duration::from_millis(5));
        }
        capture.stop();
        let mut out = Vec::new();
        while let Ok(s) = consumer.pop() {
            out.push(s);
        }
        assert_eq!(out.len(), 2 * samples.len());
        for (i, pair) in out.as_chunks::<2>().0.iter().enumerate() {
            let expected = samples[i] as f32 / 32768.0;
            assert_eq!(*pair, [expected, expected]);
        }
    }

    #[test]
    fn sink_writes_samples_then_silence() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.wav");
        let (mut producer, consumer) = rtrb::RingBuffer::new(4800);
        for i in 0..100 {
            producer.push(i as f32 / 100.0).unwrap();
        }
        let mut sink = FileSink::new(&path);
        let error = sink.error_slot();
        sink.start(1, consumer).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        sink.stop();
        assert!(error.lock().unwrap().is_none());
        let mut reader = hound::WavReader::open(&path).unwrap();
        assert_eq!(reader.spec().sample_rate, 48_000);
        let written: Vec<f32> = reader.samples::<f32>().map(Result::unwrap).collect();
        assert!(written.len() >= TICK_FRAMES, "{} samples", written.len());
        assert_eq!(written.len() % TICK_FRAMES, 0);
        for (i, s) in written.iter().enumerate() {
            let expected = if i < 100 { i as f32 / 100.0 } else { 0.0 };
            assert_eq!(*s, expected, "sample {i}");
        }
    }
}
