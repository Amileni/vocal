//! `cpal` streams (Windows): the fallback when WASAPI cannot open a device, or `--backend cpal`.
//!
//! The device's default configuration is used; the converters adapt rate, channels and sample
//! type. `cpal` follows the system default device by itself.

use std::fmt;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SizedSample};
use rtrb::{Consumer, Producer};
use tracing::info;

use crate::AudioError;
use crate::device::{
    CaptureConverter, DeviceFormat, DeviceInfo, DeviceKind, PlaybackConverter, SampleFormat,
    pick_device,
};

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

/// A playing `cpal` stream; dropping it stops the stream.
pub(crate) struct Stream {
    _stream: cpal::Stream,
}

impl fmt::Debug for Stream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("cpal::Stream")
    }
}

impl Stream {
    /// Opens the microphone.
    pub(crate) fn capture(
        device: Option<&str>,
        channels: u16,
        sink: Producer<f32>,
    ) -> Result<Stream, AudioError> {
        let device = find(DeviceKind::Input, device)?;
        let config = device
            .default_input_config()
            .map_err(|e| device_error("input configuration", e))?;
        let converter = CaptureConverter::new(device_format(&config), channels)?;
        let stream = match config.sample_format() {
            cpal::SampleFormat::F32 => input::<f32>(&device, &config, converter, sink),
            cpal::SampleFormat::I16 => input::<i16>(&device, &config, converter, sink),
            cpal::SampleFormat::I32 => input::<i32>(&device, &config, converter, sink),
            other => {
                return Err(AudioError::Format(format!("cpal sample format {other}")));
            }
        }
        .map_err(|e| device_error("input stream", e))?;
        stream.play().map_err(|e| device_error("start", e))?;
        info!(device = %name(&device), rate = config.sample_rate(), channels = config.channels(),
            "microphone opened with cpal");
        Ok(Stream { _stream: stream })
    }

    /// Opens the speakers.
    pub(crate) fn playback(
        device: Option<&str>,
        channels: u16,
        source: Consumer<f32>,
    ) -> Result<Stream, AudioError> {
        let device = find(DeviceKind::Output, device)?;
        let config = device
            .default_output_config()
            .map_err(|e| device_error("output configuration", e))?;
        let converter = PlaybackConverter::new(device_format(&config), channels)?;
        let stream = match config.sample_format() {
            cpal::SampleFormat::F32 => output::<f32>(&device, &config, converter, source),
            cpal::SampleFormat::I16 => output::<i16>(&device, &config, converter, source),
            cpal::SampleFormat::I32 => output::<i32>(&device, &config, converter, source),
            other => {
                return Err(AudioError::Format(format!("cpal sample format {other}")));
            }
        }
        .map_err(|e| device_error("output stream", e))?;
        stream.play().map_err(|e| device_error("start", e))?;
        info!(device = %name(&device), rate = config.sample_rate(), channels = config.channels(),
            "speakers opened with cpal");
        Ok(Stream { _stream: stream })
    }
}

fn input<T>(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    mut converter: CaptureConverter,
    mut sink: Producer<f32>,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    device.build_input_stream(
        config.config(),
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            converter.push_samples(data.iter().map(|&s| f32::from_sample(s)), &mut sink);
        },
        // Errors end the stream; there is nothing to do in the audio thread.
        |_| {},
        None,
    )
}

fn output<T>(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    mut converter: PlaybackConverter,
    mut source: Consumer<f32>,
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
            converter.fill_samples(&mut source, frames, |sample| {
                if let Some(slot) = out.next() {
                    *slot = T::from_sample(sample);
                }
            });
        },
        |_| {},
        None,
    )
}
