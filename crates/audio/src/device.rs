//! Audio devices: options, device format conversion, and the Windows backends with fallback.
//!
//! The device decides its sample rate, channel count and sample type; the converters adapt
//! them to the 48 kHz `f32` frames of the profile. They run in the device thread: no allocation
//! after creation, no lock, no logging.

use rtrb::{Consumer, Producer};

use crate::resample::Resampler;
use crate::{AudioError, CaptureBackend, PlaybackBackend, SAMPLE_RATE};

/// Which Windows audio API opens the devices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Backend {
    /// WASAPI directly; falls back to `cpal` if the device cannot be opened.
    #[default]
    Wasapi,
    /// `cpal` (WASAPI shared mode through its own layer).
    Cpal,
}

/// How live devices are opened.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceOptions {
    /// API to use first.
    pub backend: Backend,
    /// WASAPI exclusive mode (lower latency, the device is not shared).
    pub exclusive: bool,
    /// Microphone name, or a unique part of it; `None`: the system default.
    pub input_device: Option<String>,
    /// Speakers or headset name, or a unique part of it; `None`: the system default.
    pub output_device: Option<String>,
}

/// Capture or playback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    /// Microphone.
    Input,
    /// Speakers, headset.
    Output,
}

/// A device as listed by [`list_devices`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    /// Capture or playback.
    pub kind: DeviceKind,
    /// Name to give to `input_device` or `output_device`.
    pub name: String,
    /// The system default for its kind.
    pub default: bool,
}

/// How samples are stored by the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleFormat {
    /// 32-bit float.
    F32,
    /// 16-bit integer.
    I16,
    /// 24-bit integer in 3 bytes.
    I24,
    /// 32-bit integer (also 24 valid bits in 32).
    I32,
}

impl SampleFormat {
    /// Bytes per sample.
    pub fn bytes(self) -> usize {
        match self {
            SampleFormat::I16 => 2,
            SampleFormat::I24 => 3,
            SampleFormat::F32 | SampleFormat::I32 => 4,
        }
    }

    fn decode(self, bytes: &[u8]) -> f32 {
        match (self, bytes) {
            (SampleFormat::F32, &[a, b, c, d]) => f32::from_le_bytes([a, b, c, d]),
            (SampleFormat::I16, &[a, b]) => f32::from(i16::from_le_bytes([a, b])) / 32_768.0,
            (SampleFormat::I24, &[a, b, c]) => {
                (i32::from_le_bytes([0, a, b, c]) >> 8) as f32 / 8_388_608.0
            }
            (SampleFormat::I32, &[a, b, c, d]) => {
                (f64::from(i32::from_le_bytes([a, b, c, d])) / 2_147_483_648.0) as f32
            }
            _ => 0.0,
        }
    }

    fn encode(self, sample: f32, out: &mut [u8]) {
        let sample = sample.clamp(-1.0, 1.0);
        match self {
            SampleFormat::F32 => out.copy_from_slice(&sample.to_le_bytes()),
            SampleFormat::I16 => {
                out.copy_from_slice(&((sample * 32_767.0).round() as i16).to_le_bytes());
            }
            SampleFormat::I24 => {
                let value = (sample * 8_388_607.0).round() as i32;
                out.copy_from_slice(&value.to_le_bytes()[..3]);
            }
            SampleFormat::I32 => {
                let value = (f64::from(sample) * 2_147_483_647.0).round() as i32;
                out.copy_from_slice(&value.to_le_bytes());
            }
        }
    }
}

/// What a device delivers or expects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceFormat {
    /// Frames per second.
    pub sample_rate: u32,
    /// Samples per frame.
    pub channels: u16,
    /// Sample storage.
    pub sample: SampleFormat,
}

impl DeviceFormat {
    /// Bytes per frame.
    pub fn frame_bytes(&self) -> usize {
        usize::from(self.channels) * self.sample.bytes()
    }
}

fn check(format: &DeviceFormat, channels: u16) -> Result<(), AudioError> {
    if format.channels == 0 {
        return Err(AudioError::Format("device without channels".to_owned()));
    }
    if !(1..=2).contains(&channels) {
        return Err(AudioError::Channels(channels));
    }
    Ok(())
}

/// Device frames to profile frames: channels, then sample rate.
#[derive(Debug, Clone)]
pub struct CaptureConverter {
    format: DeviceFormat,
    channels: usize,
    resampler: Resampler,
    device_frame: Vec<f32>,
    filled: usize,
    frame: Vec<f32>,
}

impl CaptureConverter {
    /// From what the microphone delivers to frames of `channels` (1 or 2) at 48 kHz.
    pub fn new(format: DeviceFormat, channels: u16) -> Result<Self, AudioError> {
        check(&format, channels)?;
        Ok(CaptureConverter {
            format,
            channels: usize::from(channels),
            resampler: Resampler::new(format.sample_rate, SAMPLE_RATE, usize::from(channels))?,
            device_frame: vec![0.0; usize::from(format.channels)],
            filled: 0,
            frame: vec![0.0; usize::from(channels)],
        })
    }

    /// Takes raw device bytes (whole samples) and pushes the converted frames to `sink`.
    pub fn push_bytes(&mut self, data: &[u8], sink: &mut Producer<f32>) {
        let format = self.format.sample;
        let samples = data.chunks_exact(format.bytes()).map(|b| format.decode(b));
        self.push_samples(samples, sink);
    }

    /// Takes interleaved device samples and pushes the converted frames to `sink`. A frame
    /// that does not fit in `sink` is dropped whole.
    pub fn push_samples(
        &mut self,
        samples: impl IntoIterator<Item = f32>,
        sink: &mut Producer<f32>,
    ) {
        let channels = self.channels;
        for sample in samples {
            self.device_frame[self.filled] = sample;
            self.filled += 1;
            if self.filled < self.device_frame.len() {
                continue;
            }
            self.filled = 0;
            let device = &self.device_frame;
            match (channels, device.len()) {
                (1, 1) => self.frame[0] = device[0],
                (1, _) => self.frame[0] = (device[0] + device[1]) / 2.0,
                (_, 1) => self.frame.fill(device[0]),
                _ => self.frame.copy_from_slice(&device[..2]),
            }
            self.resampler.process(&self.frame, |frame| {
                if sink.slots() >= channels {
                    for &sample in frame {
                        let _ = sink.push(sample);
                    }
                }
            });
        }
    }
}

/// Profile frames to device frames: sample rate, then channels.
#[derive(Debug, Clone)]
pub struct PlaybackConverter {
    format: DeviceFormat,
    channels: usize,
    resampler: Resampler,
    frame: Vec<f32>,
    /// Resampled frames waiting to be written, and the read position.
    pending: Vec<f32>,
    read: usize,
}

impl PlaybackConverter {
    /// From frames of `channels` (1 or 2) at 48 kHz to what the speakers expect.
    pub fn new(format: DeviceFormat, channels: u16) -> Result<Self, AudioError> {
        check(&format, channels)?;
        let channels = usize::from(channels);
        let resampler = Resampler::new(SAMPLE_RATE, format.sample_rate, channels)?;
        let pending = Vec::with_capacity(resampler.max_outputs_per_input() * channels);
        Ok(PlaybackConverter {
            format,
            channels,
            resampler,
            frame: vec![0.0; channels],
            pending,
            read: 0,
        })
    }

    /// Writes `frames` device frames through `write`, one sample at a time, taking what is
    /// needed from `source`. Missing frames in `source` are played as silence.
    pub fn fill_samples(
        &mut self,
        source: &mut Consumer<f32>,
        frames: usize,
        mut write: impl FnMut(f32),
    ) {
        let channels = self.channels;
        let device_channels = usize::from(self.format.channels);
        for _ in 0..frames {
            while self.read >= self.pending.len() {
                self.pending.clear();
                self.read = 0;
                if source.slots() >= channels {
                    for sample in &mut self.frame {
                        *sample = source.pop().unwrap_or(0.0);
                    }
                } else {
                    self.frame.fill(0.0);
                }
                let pending = &mut self.pending;
                self.resampler
                    .process(&self.frame, |frame| pending.extend_from_slice(frame));
            }
            let frame = &self.pending[self.read..self.read + channels];
            self.read += channels;
            match (device_channels, channels) {
                (1, 1) => write(frame[0]),
                (1, _) => write((frame[0] + frame[1]) / 2.0),
                (_, 1) => {
                    write(frame[0]);
                    write(frame[0]);
                }
                _ => {
                    write(frame[0]);
                    write(frame[1]);
                }
            }
            for _ in 2..device_channels {
                write(0.0);
            }
        }
    }

    /// Fills `out` (whole device frames) with converted frames from `source`.
    pub fn fill_bytes(&mut self, source: &mut Consumer<f32>, out: &mut [u8]) {
        let format = self.format.sample;
        let frames = out.len() / self.format.frame_bytes();
        let mut chunks = out.chunks_exact_mut(format.bytes());
        self.fill_samples(source, frames, |sample| {
            if let Some(chunk) = chunks.next() {
                format.encode(sample, chunk);
            }
        });
    }
}

/// Index of the device named `wanted`: same name (case ignored), otherwise the only name that
/// contains it.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn pick_device(names: &[String], wanted: &str) -> Result<usize, AudioError> {
    let wanted_lower = wanted.to_lowercase();
    if let Some(index) = names.iter().position(|n| n.to_lowercase() == wanted_lower) {
        return Ok(index);
    }
    let matches: Vec<usize> = names
        .iter()
        .enumerate()
        .filter(|(_, n)| n.to_lowercase().contains(&wanted_lower))
        .map(|(i, _)| i)
        .collect();
    match matches[..] {
        [index] => Ok(index),
        [] => Err(AudioError::Device(format!(
            "no device named {wanted:?}; devices: {}",
            names.join(", ")
        ))),
        _ => Err(AudioError::Device(format!(
            "{wanted:?} matches several devices: {}",
            matches
                .iter()
                .map(|&i| names[i].as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

/// Lists the microphones and speakers seen by `backend`.
pub fn list_devices(backend: Backend) -> Result<Vec<DeviceInfo>, AudioError> {
    #[cfg(windows)]
    {
        match backend {
            Backend::Wasapi => crate::wasapi::list_devices(),
            Backend::Cpal => crate::cpal_backend::list_devices(),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = backend;
        Err(unsupported())
    }
}

#[cfg(not(windows))]
fn unsupported() -> AudioError {
    AudioError::Device("live audio devices are only supported on Windows".to_owned())
}

/// The microphone, opened with [`DeviceOptions`] when the pipeline starts.
#[derive(Debug)]
pub struct DeviceCapture {
    options: DeviceOptions,
    #[cfg(windows)]
    stream: Option<crate::wasapi::Stream>,
    #[cfg(windows)]
    cpal: Option<crate::cpal_backend::Stream>,
}

/// The speakers or headset, opened with [`DeviceOptions`] when the pipeline starts.
#[derive(Debug)]
pub struct DevicePlayback {
    options: DeviceOptions,
    #[cfg(windows)]
    stream: Option<crate::wasapi::Stream>,
    #[cfg(windows)]
    cpal: Option<crate::cpal_backend::Stream>,
}

impl DeviceCapture {
    /// A microphone backend; nothing is opened before `start`.
    pub fn new(options: DeviceOptions) -> Self {
        DeviceCapture {
            options,
            #[cfg(windows)]
            stream: None,
            #[cfg(windows)]
            cpal: None,
        }
    }
}

impl DevicePlayback {
    /// A speaker backend; nothing is opened before `start`.
    pub fn new(options: DeviceOptions) -> Self {
        DevicePlayback {
            options,
            #[cfg(windows)]
            stream: None,
            #[cfg(windows)]
            cpal: None,
        }
    }
}

impl CaptureBackend for DeviceCapture {
    fn start(&mut self, channels: u16, sink: Producer<f32>) -> Result<(), AudioError> {
        self.stop();
        #[cfg(windows)]
        {
            let options = &self.options;
            let device = options.input_device.as_deref();
            let sink = match options.backend {
                Backend::Wasapi => {
                    match crate::wasapi::Stream::capture(device, options.exclusive, channels, sink)
                    {
                        Ok(stream) => {
                            self.stream = Some(stream);
                            return Ok(());
                        }
                        Err((error, Some(sink))) => {
                            tracing::warn!(%error, "WASAPI cannot open the microphone, using cpal");
                            sink
                        }
                        Err((error, None)) => return Err(error),
                    }
                }
                Backend::Cpal => sink,
            };
            self.cpal = Some(crate::cpal_backend::Stream::capture(
                device, channels, sink,
            )?);
            Ok(())
        }
        #[cfg(not(windows))]
        {
            let _ = (&self.options, channels, sink);
            Err(unsupported())
        }
    }

    fn stop(&mut self) {
        #[cfg(windows)]
        {
            self.stream = None;
            self.cpal = None;
        }
    }
}

impl PlaybackBackend for DevicePlayback {
    fn start(&mut self, channels: u16, source: Consumer<f32>) -> Result<(), AudioError> {
        self.stop();
        #[cfg(windows)]
        {
            let options = &self.options;
            let device = options.output_device.as_deref();
            let source = match options.backend {
                Backend::Wasapi => {
                    match crate::wasapi::Stream::playback(
                        device,
                        options.exclusive,
                        channels,
                        source,
                    ) {
                        Ok(stream) => {
                            self.stream = Some(stream);
                            return Ok(());
                        }
                        Err((error, Some(source))) => {
                            tracing::warn!(%error, "WASAPI cannot open the speakers, using cpal");
                            source
                        }
                        Err((error, None)) => return Err(error),
                    }
                }
                Backend::Cpal => source,
            };
            self.cpal = Some(crate::cpal_backend::Stream::playback(
                device, channels, source,
            )?);
            Ok(())
        }
        #[cfg(not(windows))]
        {
            let _ = (&self.options, channels, source);
            Err(unsupported())
        }
    }

    fn stop(&mut self) {
        #[cfg(windows)]
        {
            self.stream = None;
            self.cpal = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drain(consumer: &mut rtrb::Consumer<f32>) -> Vec<f32> {
        let mut out = Vec::new();
        while let Ok(sample) = consumer.pop() {
            out.push(sample);
        }
        out
    }

    fn format(sample_rate: u32, channels: u16, sample: SampleFormat) -> DeviceFormat {
        DeviceFormat {
            sample_rate,
            channels,
            sample,
        }
    }

    #[test]
    fn mono_mic_to_stereo_profile() {
        let (mut sink, mut ring) = rtrb::RingBuffer::new(64);
        let mut converter = CaptureConverter::new(format(48_000, 1, SampleFormat::F32), 2).unwrap();
        converter.push_samples([0.1, -0.2, 0.3], &mut sink);
        assert_eq!(drain(&mut ring), [0.1, 0.1, -0.2, -0.2, 0.3, 0.3]);
    }

    #[test]
    fn stereo_mic_to_mono_profile() {
        let (mut sink, mut ring) = rtrb::RingBuffer::new(64);
        let mut converter = CaptureConverter::new(format(48_000, 2, SampleFormat::F32), 1).unwrap();
        converter.push_samples([0.2, 0.4, -0.5, 0.5], &mut sink);
        let out = drain(&mut ring);
        assert!(
            (out[0] - 0.3).abs() < 1e-6 && out[1].abs() < 1e-6,
            "{out:?}"
        );
    }

    #[test]
    fn integer_samples_are_decoded() {
        let (mut sink, mut ring) = rtrb::RingBuffer::new(64);
        let mut bytes = Vec::new();
        for value in [16_384i16, -32_768] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        CaptureConverter::new(format(48_000, 1, SampleFormat::I16), 1)
            .unwrap()
            .push_bytes(&bytes, &mut sink);
        assert_eq!(drain(&mut ring), [0.5, -1.0]);

        let mut bytes = Vec::new();
        for value in [0x40_0000i32, -0x80_0000] {
            bytes.extend_from_slice(&value.to_le_bytes()[..3]);
        }
        CaptureConverter::new(format(48_000, 1, SampleFormat::I24), 1)
            .unwrap()
            .push_bytes(&bytes, &mut sink);
        assert_eq!(drain(&mut ring), [0.5, -1.0]);

        let bytes = (i32::MIN / 2).to_le_bytes();
        CaptureConverter::new(format(48_000, 1, SampleFormat::I32), 1)
            .unwrap()
            .push_bytes(&bytes, &mut sink);
        assert_eq!(drain(&mut ring), [-0.5]);
    }

    #[test]
    fn capture_at_44100_reaches_48000() {
        let (mut sink, mut ring) = rtrb::RingBuffer::new(100_000);
        let mut converter = CaptureConverter::new(format(44_100, 2, SampleFormat::F32), 1).unwrap();
        converter.push_samples(std::iter::repeat_n(0.25, 2 * 44_100), &mut sink);
        let out = drain(&mut ring);
        assert!((47_900..=48_000).contains(&out.len()), "{}", out.len());
        assert!((out[out.len() - 1] - 0.25).abs() < 1e-3);
    }

    #[test]
    fn full_capture_ring_drops_whole_frames() {
        let (mut sink, mut ring) = rtrb::RingBuffer::new(5);
        let mut converter = CaptureConverter::new(format(48_000, 1, SampleFormat::F32), 2).unwrap();
        converter.push_samples([0.1, 0.2, 0.3], &mut sink);
        assert_eq!(drain(&mut ring), [0.1, 0.1, 0.2, 0.2]);
    }

    #[test]
    fn stereo_profile_on_surround_speakers() {
        let (mut source_in, mut source) = rtrb::RingBuffer::new(64);
        for sample in [0.5, -0.5] {
            source_in.push(sample).unwrap();
        }
        let mut converter =
            PlaybackConverter::new(format(48_000, 6, SampleFormat::F32), 2).unwrap();
        let mut out = Vec::new();
        converter.fill_samples(&mut source, 2, |sample| out.push(sample));
        // Front left and right get the voice; the second frame is an underrun: silence.
        assert_eq!(
            out,
            [0.5, -0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]
        );
    }

    #[test]
    fn mono_profile_on_stereo_speakers_as_integers() {
        let (mut source_in, mut source) = rtrb::RingBuffer::new(64);
        source_in.push(0.5).unwrap();
        let mut converter =
            PlaybackConverter::new(format(48_000, 2, SampleFormat::I16), 1).unwrap();
        let mut bytes = [0u8; 4];
        converter.fill_bytes(&mut source, &mut bytes);
        assert_eq!(bytes, [0x00, 0x40, 0x00, 0x40]);
    }

    #[test]
    fn playback_at_44100_paces_the_ring() {
        let (mut source_in, mut source) = rtrb::RingBuffer::new(100_000);
        for _ in 0..48_000 {
            source_in.push(0.25).unwrap();
        }
        let mut converter =
            PlaybackConverter::new(format(44_100, 1, SampleFormat::F32), 1).unwrap();
        let mut out = Vec::new();
        converter.fill_samples(&mut source, 44_000, |sample| out.push(sample));
        // 44 000 device frames use about 47 891 frames of the ring.
        let used = 48_000 - source.slots();
        assert!((47_850..=47_950).contains(&used), "{used}");
        assert!((out[out.len() - 1] - 0.25).abs() < 1e-3);
    }

    #[test]
    fn device_by_exact_name_or_unique_part() {
        let names = [
            "Speakers (Realtek(R) Audio)".to_owned(),
            "Headset (USB Audio)".to_owned(),
            "Headset Earphone (USB Audio)".to_owned(),
        ];
        assert_eq!(pick_device(&names, "headset (usb audio)").unwrap(), 1);
        assert_eq!(pick_device(&names, "realtek").unwrap(), 0);
        assert!(pick_device(&names, "USB").is_err());
        assert!(pick_device(&names, "HDMI").is_err());
    }
}
