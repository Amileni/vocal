//! `cpal` streams (Windows): the fallback when WASAPI cannot open a device, or `--backend cpal`.
//!
//! The device's default configuration is used; the converters adapt rate, channels and sample
//! type. `cpal` follows the system default device by itself. After a fatal error (a named
//! device unplugged, for instance), the stream is reopened, on the default device if the named
//! one is gone.

use std::fmt;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, FromSample, Sample, SizedSample};
use rtrb::{Consumer, Producer};
use tracing::{info, warn};

use crate::AudioError;
use crate::device::{
    CaptureConverter, DeviceFormat, DeviceInfo, DeviceKind, PlaybackConverter, SampleFormat,
    pick_device,
};
use crate::reopen::{Lent, Opener, Reporter, Supervised};

/// Pause between two attempts to reopen a lost device, as for WASAPI.
const RETRY: Duration = Duration::from_millis(500);

fn device_error(context: &str, error: impl fmt::Display) -> AudioError {
    AudioError::Device(format!("cpal {context}: {error}"))
}

fn name(device: &cpal::Device) -> String {
    device
        .description()
        .map(|d| d.name().to_owned())
        .unwrap_or_else(|_| device.to_string())
}

/// Lists the microphones and speakers.
pub(crate) fn list_devices() -> Result<Vec<DeviceInfo>, AudioError> {
    let host = cpal::default_host();
    let default_input = host.default_input_device().and_then(|d| d.id().ok());
    let default_output = host.default_output_device().and_then(|d| d.id().ok());
    let mut list = Vec::new();
    for device in host
        .input_devices()
        .map_err(|e| device_error("devices", e))?
    {
        let id = device.id().ok();
        list.push(DeviceInfo {
            kind: DeviceKind::Input,
            name: name(&device),
            default: id.is_some() && id == default_input,
        });
    }
    for device in host
        .output_devices()
        .map_err(|e| device_error("devices", e))?
    {
        let id = device.id().ok();
        list.push(DeviceInfo {
            kind: DeviceKind::Output,
            name: name(&device),
            default: id.is_some() && id == default_output,
        });
    }
    Ok(list)
}

/// The device named `wanted` (see `pick_device`), or the default one.
fn find(kind: DeviceKind, wanted: Option<&str>) -> Result<cpal::Device, AudioError> {
    let host = cpal::default_host();
    let Some(wanted) = wanted else {
        let default = match kind {
            DeviceKind::Input => host.default_input_device(),
            DeviceKind::Output => host.default_output_device(),
        };
        return default.ok_or_else(|| AudioError::Device("cpal: no default device".to_owned()));
    };
    let devices: Vec<cpal::Device> = match kind {
        DeviceKind::Input => host.input_devices().map(Iterator::collect),
        DeviceKind::Output => host.output_devices().map(Iterator::collect),
    }
    .map_err(|e| device_error("devices", e))?;
    let names: Vec<String> = devices.iter().map(name).collect();
    let index = pick_device(&names, wanted)?;
    devices
        .into_iter()
        .nth(index)
        .ok_or_else(|| AudioError::Device("cpal: device disappeared".to_owned()))
}

fn device_format(config: &cpal::SupportedStreamConfig) -> DeviceFormat {
    DeviceFormat {
        sample_rate: config.sample_rate(),
        channels: config.channels(),
        // Samples reach the converters as `f32`, whatever the device stores.
        sample: SampleFormat::F32,
    }
}

/// The ring of a `cpal` stream.
enum Ring {
    Capture(Producer<f32>),
    Playback(Consumer<f32>),
}

/// Opens, and after a fatal error reopens, one `cpal` stream.
struct CpalOpener {
    kind: DeviceKind,
    device: Option<String>,
    channels: u16,
}

impl Opener for CpalOpener {
    type Ring = Ring;
    type Stream = cpal::Stream;
    type Error = cpal::Error;

    fn open(
        &mut self,
        reopening: bool,
        ring: Lent<Ring>,
        reporter: Reporter<cpal::Error>,
    ) -> Result<cpal::Stream, AudioError> {
        let device = match find(self.kind, self.device.as_deref()) {
            Ok(device) => device,
            Err(error) if reopening && self.device.is_some() => {
                warn!(%error, "using the default device");
                find(self.kind, None)?
            }
            Err(error) => return Err(error),
        };
        let (config, what) = match self.kind {
            DeviceKind::Input => (
                device
                    .default_input_config()
                    .map_err(|e| device_error("input configuration", e))?,
                "microphone",
            ),
            DeviceKind::Output => (
                device
                    .default_output_config()
                    .map_err(|e| device_error("output configuration", e))?,
                "speakers",
            ),
        };
        let format = device_format(&config);
        let stream = match self.kind {
            DeviceKind::Input => {
                let converter = CaptureConverter::new(format, self.channels)?;
                match config.sample_format() {
                    cpal::SampleFormat::F32 => {
                        input::<f32>(&device, &config, converter, ring, reporter)
                    }
                    cpal::SampleFormat::I16 => {
                        input::<i16>(&device, &config, converter, ring, reporter)
                    }
                    cpal::SampleFormat::I32 => {
                        input::<i32>(&device, &config, converter, ring, reporter)
                    }
                    other => {
                        return Err(AudioError::Format(format!("cpal sample format {other}")));
                    }
                }
                .map_err(|e| device_error("input stream", e))?
            }
            DeviceKind::Output => {
                let converter = PlaybackConverter::new(format, self.channels)?;
                match config.sample_format() {
                    cpal::SampleFormat::F32 => {
                        output::<f32>(&device, &config, converter, ring, reporter)
                    }
                    cpal::SampleFormat::I16 => {
                        output::<i16>(&device, &config, converter, ring, reporter)
                    }
                    cpal::SampleFormat::I32 => {
                        output::<i32>(&device, &config, converter, ring, reporter)
                    }
                    other => {
                        return Err(AudioError::Format(format!("cpal sample format {other}")));
                    }
                }
                .map_err(|e| device_error("output stream", e))?
            }
        };
        stream.play().map_err(|e| device_error("start", e))?;
        let action = if reopening { "reopened" } else { "opened" };
        info!(device = %name(&device), rate = config.sample_rate(), channels = config.channels(),
            "{what} {action} with cpal");
        Ok(stream)
    }

    /// Glitches and automatic rerouting to the new default device leave the stream running.
    fn is_fatal(error: &cpal::Error) -> bool {
        !matches!(
            error.kind(),
            ErrorKind::Xrun | ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied
        )
    }
}

/// A playing `cpal` stream, reopened after a fatal error; dropping it stops the stream.
#[derive(Debug)]
pub(crate) struct Stream(#[allow(dead_code)] Supervised<cpal::Error>);

impl Stream {
    /// Opens the microphone.
    pub(crate) fn capture(
        device: Option<&str>,
        channels: u16,
        sink: Producer<f32>,
    ) -> Result<Stream, AudioError> {
        let opener = CpalOpener {
            kind: DeviceKind::Input,
            device: device.map(str::to_owned),
            channels,
        };
        Supervised::start("vocal-cpal-capture", opener, Ring::Capture(sink), RETRY).map(Stream)
    }

    /// Opens the speakers.
    pub(crate) fn playback(
        device: Option<&str>,
        channels: u16,
        source: Consumer<f32>,
    ) -> Result<Stream, AudioError> {
        let opener = CpalOpener {
            kind: DeviceKind::Output,
            device: device.map(str::to_owned),
            channels,
        };
        Supervised::start("vocal-cpal-playback", opener, Ring::Playback(source), RETRY).map(Stream)
    }
}

fn input<T>(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    mut converter: CaptureConverter,
    mut ring: Lent<Ring>,
    reporter: Reporter<cpal::Error>,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    device.build_input_stream(
        config.config(),
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            if let Some(Ring::Capture(sink)) = ring.ring() {
                converter.push_samples(data.iter().map(|&s| f32::from_sample(s)), sink);
            }
        },
        move |error| reporter.report(error),
        None,
    )
}

fn output<T>(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    mut converter: PlaybackConverter,
    mut ring: Lent<Ring>,
    reporter: Reporter<cpal::Error>,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample + FromSample<f32>,
{
    let device_channels = usize::from(config.channels());
    device.build_output_stream(
        config.config(),
        move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
            let frames = data.len() / device_channels;
            let mut out = data.iter_mut();
            match ring.ring() {
                Some(Ring::Playback(source)) => {
                    converter.fill_samples(source, frames, |sample| {
                        if let Some(slot) = out.next() {
                            *slot = T::from_sample(sample);
                        }
                    });
                }
                _ => out.for_each(|slot| *slot = T::EQUILIBRIUM),
            }
        },
        move |error| reporter.report(error),
        None,
    )
}
