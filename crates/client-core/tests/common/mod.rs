//! Test server and client helpers shared by the integration tests.

// Each test file uses a different subset of these helpers.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use tempfile::TempDir;
use tokio::sync::mpsc;
use vocal_client_core::{Client, ClientEvent, ConnectOptions, Credentials, ServerTrust};
use vocal_server::accounts::AccountError;
use vocal_server::perm::MEMBER;
use vocal_server::{Config, ServerHandle, ServerOptions};

/// Upper bound for one wait. A reconnection normally needs about 0.5 s.
pub const STEP: Duration = Duration::from_secs(20);
/// Password of every test account.
pub const PASSWORD: &str = "correct horse battery";

/// A server that can be stopped and started again on the same port with the same certificate.
pub struct TestServer {
    pub dir: TempDir,
    pub handle: Option<ServerHandle>,
    pub addr: SocketAddr,
    pub fingerprint: [u8; 32],
}

async fn start_at(dir: &Path, listen: SocketAddr) -> std::io::Result<ServerHandle> {
    let path = dir.join("config.toml");
    std::fs::write(
        &path,
        format!("data_dir = \"data\"\nquic_listen = \"{listen}\"\nhttp_listen = \"127.0.0.1:0\"\n"),
    )?;
    let config = Config::load(&path).unwrap();
    let options = ServerOptions {
        auth_timeout: Duration::from_secs(10),
        ..ServerOptions::default()
    };
    vocal_server::start(config, options)
        .await
        .map_err(std::io::Error::other)
}

impl TestServer {
    pub async fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let handle = start_at(dir.path(), "127.0.0.1:0".parse().unwrap())
            .await
            .unwrap();
        Self {
            addr: handle.local_addr(),
            fingerprint: handle.cert_fingerprint(),
            handle: Some(handle),
            dir,
        }
    }

    pub async fn stop(&mut self) {
        self.handle.take().unwrap().shutdown().await;
    }

    /// Starts again on the same port; the port may take a moment to be released.
    pub async fn restart(&mut self) {
        let deadline = tokio::time::Instant::now() + STEP;
        loop {
            match start_at(self.dir.path(), self.addr).await {
                Ok(handle) => {
                    assert_eq!(handle.cert_fingerprint(), self.fingerprint);
                    self.handle = Some(handle);
                    return;
                }
                Err(e) if tokio::time::Instant::now() < deadline => {
                    eprintln!("restart: {e}, retrying");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Err(e) => panic!("cannot restart the server: {e}"),
            }
        }
    }

    pub fn handle(&self) -> &ServerHandle {
        self.handle.as_ref().expect("the server is stopped")
    }

    /// Password options for the Member account `username`, created if needed.
    pub async fn options(&self, username: &str) -> ConnectOptions {
        let created =
            vocal_server::accounts::create_user(self.handle().db(), username, PASSWORD, &[MEMBER])
                .await;
        assert!(
            matches!(created, Ok(_) | Err(AccountError::UsernameTaken)),
            "{created:?}"
        );
        ConnectOptions {
            server: self.addr.to_string(),
            trust: ServerTrust::Fingerprint(self.fingerprint),
            credentials: Credentials::Password {
                username: username.to_owned(),
                password: PASSWORD.to_owned(),
                device_name: "test".to_owned(),
            },
        }
    }
}

pub async fn connect(options: ConnectOptions) -> (Client, mpsc::Receiver<ClientEvent>) {
    tokio::time::timeout(STEP, Client::connect(options))
        .await
        .expect("connect timed out")
        .unwrap()
}

pub async fn next_event(events: &mut mpsc::Receiver<ClientEvent>) -> ClientEvent {
    tokio::time::timeout(STEP, events.recv())
        .await
        .expect("timed out waiting for an event")
        .expect("event channel closed")
}

/// Skips events until one matches `pred`.
pub async fn wait_event(
    events: &mut mpsc::Receiver<ClientEvent>,
    mut pred: impl FnMut(&ClientEvent) -> bool,
) -> ClientEvent {
    loop {
        let event = next_event(events).await;
        if pred(&event) {
            return event;
        }
    }
}

// ---------------------------------------------------------------- audio

pub const RATE: usize = 48_000;

/// Writes a mono 48 kHz WAV: a sine of `freq` Hz at `amplitude` for `seconds`.
pub fn write_tone(path: &Path, freq: f32, amplitude: f32, seconds: f32) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: RATE as u32,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(path, spec).unwrap();
    let samples = (RATE as f32 * seconds) as usize;
    for i in 0..samples {
        let t = i as f32 / RATE as f32;
        writer
            .write_sample(amplitude * (2.0 * std::f32::consts::PI * freq * t).sin())
            .unwrap();
    }
    writer.finalize().unwrap();
}

/// Reads a 48 kHz float WAV, mixed down to mono.
pub fn read_mono(path: &Path) -> Vec<f32> {
    let mut reader = hound::WavReader::open(path).unwrap();
    let spec = reader.spec();
    assert_eq!(spec.sample_rate, RATE as u32);
    let channels = usize::from(spec.channels);
    let samples: Vec<f32> = reader.samples::<f32>().map(Result::unwrap).collect();
    samples
        .chunks_exact(channels)
        .map(|frame| frame.iter().sum::<f32>() / channels as f32)
        .collect()
}

/// Analysis window: 20 ms.
pub const WINDOW: usize = RATE / 50;

pub fn rms(samples: &[f32]) -> f32 {
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
}

/// Share of the window's energy at `freq` (about 1 for a pure tone at that frequency).
pub fn tone_share(samples: &[f32], freq: f32) -> f32 {
    let w = 2.0 * std::f32::consts::PI * freq / RATE as f32;
    let (mut re, mut im) = (0.0f32, 0.0f32);
    for (i, s) in samples.iter().enumerate() {
        re += s * (w * i as f32).cos();
        im -= s * (w * i as f32).sin();
    }
    let energy: f32 = samples.iter().map(|s| s * s).sum();
    if energy <= f32::EPSILON {
        return 0.0;
    }
    (re * re + im * im) / (samples.len() as f32 / 2.0 * energy)
}

/// Number of 20 ms windows of `samples` that satisfy `pred`.
pub fn count_windows(samples: &[f32], pred: impl Fn(&[f32]) -> bool) -> usize {
    samples
        .as_chunks::<WINDOW>()
        .0
        .iter()
        .filter(|w| pred(w.as_slice()))
        .count()
}

/// Writes mono 48 kHz float samples to a WAV file.
pub fn write_samples(path: &Path, samples: &[f32]) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: RATE as u32,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(path, spec).unwrap();
    for s in samples {
        writer.write_sample(*s).unwrap();
    }
    writer.finalize().unwrap();
}

/// `seconds` of a sine of `freq` Hz at `amplitude`.
pub fn tone(freq: f32, amplitude: f32, seconds: f32) -> Vec<f32> {
    (0..(RATE as f32 * seconds) as usize)
        .map(|i| amplitude * (2.0 * std::f32::consts::PI * freq * i as f32 / RATE as f32).sin())
        .collect()
}
