//! WASAPI streams (Windows).
//!
//! Shared mode uses `IAudioClient3` at the smallest period the driver accepts, in the device's
//! own format; exclusive mode is an option. Each stream runs on its own thread, registered with
//! MMCSS ("Pro Audio"). A lost device, or a new default device when the stream follows the
//! default, is reopened on the same thread without stopping the pipeline.
//!
//! `unsafe` is used only for the MMCSS calls and COM release, each with its `SAFETY` comment.

use std::fmt::Display;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use ::wasapi::{
    AudioCaptureClient, AudioClient, AudioRenderClient, Device, DeviceEnumerator,
    DeviceEventCallbacks, DeviceEventRegistration, Direction, Handle, Role, SampleType, ShareMode,
    StreamMode, TimingMode, WaveFormat,
};
use rtrb::{Consumer, Producer};
use tracing::{info, warn};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW,
};

use crate::AudioError;
use crate::device::{
    CaptureConverter, DeviceFormat, DeviceInfo, DeviceKind, PlaybackConverter, SampleFormat,
    pick_device,
};

/// Longest wait for a device event, so that `stop` is seen quickly.
const WAIT_MS: u32 = 200;
/// Waits without an event before the device is considered lost (2 s).
const SILENT_WAITS: u32 = 10;
/// Pause between two attempts to reopen a lost device.
const RETRY: Duration = Duration::from_millis(500);

fn device_error(context: &str, error: impl Display) -> AudioError {
    AudioError::Device(format!("{context}: {error}"))
}

/// COM for the current thread, released on drop. Not `Send`: it stays on its thread.
struct Com(PhantomData<*const ()>);

impl Com {
    fn init() -> Result<Com, AudioError> {
        ::wasapi::initialize_mta()
            .ok()
            .map_err(|e| device_error("COM initialization", e))?;
        Ok(Com(PhantomData))
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: `Com` exists only after a successful `initialize_mta` on this thread (it is not
        // `Send`), and every COM object of the thread was dropped before it: it is declared first.
        unsafe { ::wasapi::deinitialize() }
    }
}

/// The current thread registered with MMCSS as "Pro Audio", reverted on drop.
struct Mmcss(HANDLE);

impl Mmcss {
    fn register() -> Option<Mmcss> {
        let mut index = 0u32;
        // SAFETY: the task name is a static NUL-terminated UTF-16 string and `index` is a valid
        // `u32` that outlives the call.
        match unsafe { AvSetMmThreadCharacteristicsW(windows::core::w!("Pro Audio"), &mut index) } {
            Ok(handle) => Some(Mmcss(handle)),
            Err(error) => {
                warn!(%error, "cannot register the audio thread with MMCSS");
                None
            }
        }
    }
}

impl Drop for Mmcss {
    fn drop(&mut self) {
        // SAFETY: the handle was returned by `AvSetMmThreadCharacteristicsW` on this thread
        // (`Mmcss` is not `Send`) and is reverted only once.
        let _ = unsafe { AvRevertMmThreadCharacteristics(self.0) };
    }
}

/// Lists the active microphones and speakers.
pub(crate) fn list_devices() -> Result<Vec<DeviceInfo>, AudioError> {
    // A thread of its own, so that COM is initialized the way this module needs it.
    std::thread::spawn(|| {
        let _com = Com::init()?;
        let enumerator = DeviceEnumerator::new().map_err(|e| device_error("devices", e))?;
        let mut list = Vec::new();
        for (kind, direction) in [
            (DeviceKind::Input, Direction::Capture),
            (DeviceKind::Output, Direction::Render),
        ] {
            let default_id = enumerator
                .get_default_device(direction)
                .and_then(|d| d.get_id())
                .ok();
            let collection = enumerator
                .get_device_collection(direction)
                .map_err(|e| device_error("devices", e))?;
            for device in &collection {
                let device = device.map_err(|e| device_error("devices", e))?;
                let name = device
                    .get_friendlyname()
                    .map_err(|e| device_error("device name", e))?;
                let id = device.get_id().ok();
                list.push(DeviceInfo {
                    kind,
                    name,
                    default: id.is_some() && id == default_id,
                });
            }
        }
        Ok(list)
    })
    .join()
    .map_err(|_| AudioError::Device("the device list thread failed".to_owned()))?
}

/// What a stream carries between the device and the pipeline.
enum Endpoint {
    Capture(Producer<f32>),
    Playback(Consumer<f32>),
}

/// What the thread needs to open (and reopen) the device.
struct Config {
    direction: Direction,
    device: Option<String>,
    exclusive: bool,
    channels: u16,
}

/// A running WASAPI stream; dropping it stops the stream and its thread.
#[derive(Debug)]
pub(crate) struct Stream {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Stream {
    /// Opens the microphone. On failure, `sink` is given back for another backend.
    pub(crate) fn capture(
        device: Option<&str>,
        exclusive: bool,
        channels: u16,
        sink: Producer<f32>,
    ) -> Result<Stream, (AudioError, Option<Producer<f32>>)> {
        let config = Config {
            direction: Direction::Capture,
            device: device.map(str::to_owned),
            exclusive,
            channels,
        };
        Stream::spawn(config, Endpoint::Capture(sink)).map_err(|(error, endpoint)| match endpoint {
            Some(Endpoint::Capture(sink)) => (error, Some(sink)),
            _ => (error, None),
        })
    }

    /// Opens the speakers. On failure, `source` is given back for another backend.
    pub(crate) fn playback(
        device: Option<&str>,
        exclusive: bool,
        channels: u16,
        source: Consumer<f32>,
    ) -> Result<Stream, (AudioError, Option<Consumer<f32>>)> {
        let config = Config {
            direction: Direction::Render,
            device: device.map(str::to_owned),
            exclusive,
            channels,
        };
        Stream::spawn(config, Endpoint::Playback(source)).map_err(
            |(error, endpoint)| match endpoint {
                Some(Endpoint::Playback(source)) => (error, Some(source)),
                _ => (error, None),
            },
        )
    }

    /// Starts the thread and waits until the device is open or has failed.
    fn spawn(config: Config, endpoint: Endpoint) -> Result<Stream, (AudioError, Option<Endpoint>)> {
        // The endpoint goes through this slot so that a failed start can give it back.
        let slot = Arc::new(Mutex::new(Some(endpoint)));
        let stop = Arc::new(AtomicBool::new(false));
        let (ready, started) = mpsc::sync_channel(1);
        let name = match config.direction {
            Direction::Capture => "vocal-wasapi-capture",
            Direction::Render => "vocal-wasapi-playback",
        };
        let thread = {
            let slot = Arc::clone(&slot);
            let stop = Arc::clone(&stop);
            std::thread::Builder::new()
                .name(name.to_owned())
                .spawn(move || worker(&config, &slot, &stop, &ready))
        };
        let take = || slot.lock().ok().and_then(|mut s| s.take());
        let thread = match thread {
            Ok(thread) => thread,
            Err(error) => return Err((device_error("audio thread", error), take())),
        };
        match started.recv() {
            Ok(Ok(())) => Ok(Stream {
                stop,
                thread: Some(thread),
            }),
            Ok(Err(error)) => {
                let _ = thread.join();
                Err((error, take()))
            }
            Err(_) => {
                let _ = thread.join();
                Err((
                    AudioError::Device("the audio thread ended".to_owned()),
                    take(),
                ))
            }
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn worker(
    config: &Config,
    slot: &Mutex<Option<Endpoint>>,
    stop: &AtomicBool,
    ready: &SyncSender<Result<(), AudioError>>,
) {
    let Some(mut endpoint) = slot.lock().ok().and_then(|mut s| s.take()) else {
        let _ = ready.send(Err(AudioError::Device("no audio endpoint".to_owned())));
        return;
    };
    let give_back = |endpoint: Endpoint, error: AudioError| {
        if let Ok(mut slot) = slot.lock() {
            *slot = Some(endpoint);
        }
        let _ = ready.send(Err(error));
    };
    // Declared first, dropped last: COM outlives every COM object below.
    let _com = match Com::init() {
        Ok(com) => com,
        Err(error) => return give_back(endpoint, error),
    };
    let mut opened = match Opened::open(config, false) {
        Ok(opened) => opened,
        Err(error) => return give_back(endpoint, error),
    };
    let changed = Arc::new(AtomicBool::new(false));
    let _watch = watch_default(config.direction, Arc::clone(&changed));
    let _mmcss = Mmcss::register();
    opened.log("audio device opened");
    let _ = ready.send(Ok(()));
    loop {
        let reason = match opened.run(&mut endpoint, stop, &changed) {
            Ok(()) => return,
            Err(reason) => reason,
        };
        drop(opened);
        warn!(%reason, "audio device lost, reopening");
        opened = loop {
            if stop.load(Ordering::Acquire) {
                return;
            }
            std::thread::sleep(RETRY);
            if let Ok(opened) = Opened::open(config, true) {
                break opened;
            }
        };
        changed.store(false, Ordering::Release);
        opened.log("audio device reopened");
    }
}

/// Sets `changed` when the system default device of `direction` changes.
fn watch_default(
    direction: Direction,
    changed: Arc<AtomicBool>,
) -> Option<DeviceEventRegistration> {
    let enumerator = DeviceEnumerator::new().ok()?;
    let mut callbacks = DeviceEventCallbacks::new();
    callbacks.set_default_device_callback(move |flow, role, _id| {
        if flow == direction && role == Role::Console {
            changed.store(true, Ordering::Release);
        }
    });
    match enumerator.register_notification_callback(callbacks) {
        Ok(registration) => Some(registration),
        Err(error) => {
            warn!(%error, "default device changes will not be followed");
            None
        }
    }
}

enum Converter {
    Capture(CaptureConverter),
    Playback(PlaybackConverter),
}

enum Io {
    Capture(AudioCaptureClient),
    Render(AudioRenderClient),
}

/// An initialized and started device stream.
struct Opened {
    client: AudioClient,
    io: Io,
    event: Handle,
    format: DeviceFormat,
    converter: Converter,
    buffer: Vec<u8>,
    exclusive: bool,
    follows_default: bool,
    name: String,
    mode: String,
}

impl Opened {
    /// Opens the configured device, or the default one. When `reopening`, a named device that
    /// has disappeared is replaced by the default device.
    fn open(config: &Config, reopening: bool) -> Result<Opened, AudioError> {
        let direction = config.direction;
        let enumerator = DeviceEnumerator::new().map_err(|e| device_error("devices", e))?;
        let default = || {
            enumerator
                .get_default_device(direction)
                .map_err(|e| device_error("default device", e))
        };
        let (device, follows_default) = match &config.device {
            None => (default()?, true),
            Some(wanted) => match find(&enumerator, direction, wanted) {
                Ok(device) => (device, false),
                Err(error) if reopening => {
                    warn!(%error, "using the default device");
                    (default()?, true)
                }
                Err(error) => return Err(error),
            },
        };
        let name = device.get_friendlyname().unwrap_or_default();
        let (client, format, mode) = if config.exclusive {
            open_exclusive(&device, direction)?
        } else {
            open_shared(&device, direction)?
        };
        let event = client
            .set_get_eventhandle()
            .map_err(|e| device_error("event", e))?;
        let frames = client
            .get_buffer_size()
            .map_err(|e| device_error("buffer size", e))? as usize;
        let mut buffer = vec![0u8; frames * format.frame_bytes()];
        let (io, converter) = match direction {
            Direction::Capture => (
                Io::Capture(
                    client
                        .get_audiocaptureclient()
                        .map_err(|e| device_error("capture client", e))?,
                ),
                Converter::Capture(CaptureConverter::new(format, config.channels)?),
            ),
            Direction::Render => {
                let render = client
                    .get_audiorenderclient()
                    .map_err(|e| device_error("render client", e))?;
                // Silence first, as WASAPI asks before starting a render stream.
                let free = client
                    .get_available_space_in_frames()
                    .map_err(|e| device_error("buffer", e))? as usize;
                let silence = &mut buffer[..free.min(frames) * format.frame_bytes()];
                silence.fill(0);
                render
                    .write_to_device(silence, None)
                    .map_err(|e| device_error("first buffer", e))?;
                (
                    Io::Render(render),
                    Converter::Playback(PlaybackConverter::new(format, config.channels)?),
                )
            }
        };
        client
            .start_stream()
            .map_err(|e| device_error("start", e))?;
        Ok(Opened {
            client,
            io,
            event,
            format,
            converter,
            buffer,
            exclusive: config.exclusive,
            follows_default,
            name,
            mode,
        })
    }

    fn log(&self, message: &str) {
        info!(
            device = %self.name,
            mode = %self.mode,
            rate = self.format.sample_rate,
            channels = self.format.channels,
            sample = ?self.format.sample,
            "{message}"
        );
    }

    /// Moves audio until `stop` (`Ok`) or until the device must be reopened (`Err`).
    /// No allocation, lock or logging here.
    fn run(
        &mut self,
        endpoint: &mut Endpoint,
        stop: &AtomicBool,
        changed: &AtomicBool,
    ) -> Result<(), AudioError> {
        let frame_bytes = self.format.frame_bytes();
        let mut silent = 0;
        while !stop.load(Ordering::Acquire) {
            if self.follows_default && changed.swap(false, Ordering::AcqRel) {
                return Err(AudioError::Device("default device changed".to_owned()));
            }
            if self.event.wait_for_event(WAIT_MS).is_err() {
                silent += 1;
                if silent >= SILENT_WAITS {
                    return Err(AudioError::Device("no event from the device".to_owned()));
                }
                continue;
            }
            silent = 0;
            match (&self.io, &mut self.converter, &mut *endpoint) {
                (Io::Capture(capture), Converter::Capture(converter), Endpoint::Capture(sink)) => {
                    loop {
                        let (frames, _) = capture
                            .read_from_device(&mut self.buffer)
                            .map_err(|e| device_error("capture", e))?;
                        if frames == 0 {
                            break;
                        }
                        converter.push_bytes(&self.buffer[..frames as usize * frame_bytes], sink);
                        if self.exclusive {
                            break;
                        }
                    }
                }
                (
                    Io::Render(render),
                    Converter::Playback(converter),
                    Endpoint::Playback(source),
                ) => {
                    let free = self
                        .client
                        .get_available_space_in_frames()
                        .map_err(|e| device_error("playback", e))?
                        as usize;
                    let len = (free * frame_bytes).min(self.buffer.len());
                    let out = &mut self.buffer[..len];
                    converter.fill_bytes(source, out);
                    render
                        .write_to_device(out, None)
                        .map_err(|e| device_error("playback", e))?;
                }
                _ => return Err(AudioError::Device("stream direction mismatch".to_owned())),
            }
        }
        Ok(())
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        let _ = self.client.stop_stream();
    }
}

/// The active device of `direction` named `wanted` (see `pick_device`).
fn find(
    enumerator: &DeviceEnumerator,
    direction: Direction,
    wanted: &str,
) -> Result<Device, AudioError> {
    let collection = enumerator
        .get_device_collection(direction)
        .map_err(|e| device_error("devices", e))?;
    let mut devices = Vec::new();
    let mut names = Vec::new();
    for device in &collection {
        let device = device.map_err(|e| device_error("devices", e))?;
        names.push(device.get_friendlyname().unwrap_or_default());
        devices.push(device);
    }
    let index = pick_device(&names, wanted)?;
    Ok(devices.swap_remove(index))
}

/// The sample storage of a WASAPI format, if supported.
fn sample_format(format: &WaveFormat) -> Result<DeviceFormat, AudioError> {
    let sample = match (format.get_subformat(), format.get_bitspersample()) {
        (Ok(SampleType::Float), 32) => SampleFormat::F32,
        (Ok(SampleType::Int), 16) => SampleFormat::I16,
        (Ok(SampleType::Int), 24) => SampleFormat::I24,
        (Ok(SampleType::Int), 32) => SampleFormat::I32,
        (subformat, bits) => {
            return Err(AudioError::Format(format!(
                "device format {subformat:?}, {bits} bits"
            )));
        }
    };
    Ok(DeviceFormat {
        sample_rate: format.get_samplespersec(),
        channels: format.get_nchannels(),
        sample,
    })
}

/// Shared mode in the engine's format: `IAudioClient3` at its smallest period, otherwise the
/// classic initialization at the device's minimum period.
fn open_shared(
    device: &Device,
    direction: Direction,
) -> Result<(AudioClient, DeviceFormat, String), AudioError> {
    let mut client = device
        .get_iaudioclient()
        .map_err(|e| device_error("audio client", e))?;
    let mix = client
        .get_mixformat()
        .map_err(|e| device_error("mix format", e))?;
    let format = sample_format(&mix)?;
    let low_latency = client
        .get_shared_mode_engine_period(&mix)
        .and_then(|period| {
            client.initialize_shared_audio_stream(&mix, TimingMode::Events, period.min)?;
            Ok(period.min)
        });
    match low_latency {
        Ok(frames) => Ok((client, format, format!("shared, {frames}-frame period"))),
        Err(error) => {
            warn!(%error, "IAudioClient3 unavailable, using the default shared period");
            // A client cannot be initialized twice: start again from a new one.
            let mut client = device
                .get_iaudioclient()
                .map_err(|e| device_error("audio client", e))?;
            let (_, min_period) = client
                .get_device_period()
                .map_err(|e| device_error("device period", e))?;
            let mode = StreamMode::EventsShared {
                autoconvert: false,
                buffer_duration_hns: min_period,
            };
            client
                .initialize_client(&mix, direction, mode, None)
                .map_err(|e| device_error("shared mode", e))?;
            Ok((
                client,
                format,
                format!("shared, {} µs period", min_period / 10),
            ))
        }
    }
}

/// Exclusive mode: the first format the device accepts, at 48 kHz then at its own rate, with
/// the smallest period aligned for HD Audio devices.
fn open_exclusive(
    device: &Device,
    direction: Direction,
) -> Result<(AudioClient, DeviceFormat, String), AudioError> {
    let probe = device
        .get_iaudioclient()
        .map_err(|e| device_error("audio client", e))?;
    let mix = probe
        .get_mixformat()
        .map_err(|e| device_error("mix format", e))?;
    let channels = usize::from(mix.get_nchannels());
    let rates = [
        crate::SAMPLE_RATE as usize,
        mix.get_samplespersec() as usize,
    ];
    let samples = [
        (32, 32, SampleType::Float),
        (32, 32, SampleType::Int),
        (32, 24, SampleType::Int),
        (24, 24, SampleType::Int),
        (16, 16, SampleType::Int),
    ];
    let wave = rates
        .iter()
        .flat_map(|&rate| {
            samples.iter().map(move |&(bits, valid, kind)| {
                WaveFormat::new(bits, valid, kind, rate, channels, None)
            })
        })
        .find(|wave| probe.is_supported(wave, ShareMode::Exclusive).is_ok())
        .ok_or_else(|| AudioError::Format("no format accepted in exclusive mode".to_owned()))?;
    let format = sample_format(&wave)?;
    let mut client = device
        .get_iaudioclient()
        .map_err(|e| device_error("audio client", e))?;
    let period = client
        .calculate_aligned_period_near(0, Some(128), &wave)
        .map_err(|e| device_error("device period", e))?;
    client
        .initialize_client(
            &wave,
            direction,
            StreamMode::EventsExclusive { period_hns: period },
            None,
        )
        .map_err(|e| device_error("exclusive mode", e))?;
    Ok((
        client,
        format,
        format!("exclusive, {} µs period", period / 10),
    ))
}
