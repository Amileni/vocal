//! The command layer against a real local server, without a webview.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tempfile::TempDir;
use tokio::sync::mpsc;
use vocal_audio::{FileCapture, FileSink};
use vocal_desktop::{
    AudioDevices, AudioPair, CommandError, ConnectRequest, Core, Emit, MemoryStore, TokenStore,
    UiEvent,
};
use vocal_server::perm::MEMBER;
use vocal_server::{Config, ServerHandle, ServerOptions};

const STEP: Duration = Duration::from_secs(20);
const PASSWORD: &str = "correct horse battery";

struct Server {
    _dir: TempDir,
    handle: ServerHandle,
}

impl Server {
    async fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "data_dir = \"data\"\nquic_listen = \"127.0.0.1:0\"\nhttp_listen = \"127.0.0.1:0\"\n",
        )
        .unwrap();
        let handle = vocal_server::start(Config::load(&path).unwrap(), ServerOptions::default())
            .await
            .unwrap();
        for name in ["alice", "bob"] {
            vocal_server::accounts::create_user(handle.db(), name, PASSWORD, &[MEMBER])
                .await
                .unwrap();
        }
        Self { _dir: dir, handle }
    }

    fn request(&self, username: &str, password: &str) -> ConnectRequest {
        let fingerprint: String = self
            .handle
            .cert_fingerprint()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        ConnectRequest {
            server: self.handle.local_addr().to_string(),
            username: username.to_owned(),
            password: password.to_owned(),
            fingerprint,
        }
    }
}

/// File devices: an optional WAV to send, and a WAV where received voice is written.
#[derive(Default)]
struct Files {
    input: Option<PathBuf>,
    output: Option<PathBuf>,
}

impl AudioDevices for Files {
    fn open(&self) -> AudioPair {
        AudioPair {
            capture: self
                .input
                .as_ref()
                .map(|p| Box::new(FileCapture::open(p).unwrap()) as _),
            playback: self
                .output
                .as_ref()
                .map(|p| Box::new(FileSink::new(p)) as _),
        }
    }
}

struct App {
    core: Core,
    tokens: Arc<MemoryStore>,
    events: mpsc::UnboundedReceiver<UiEvent>,
}

fn app(files: Files) -> App {
    let tokens = Arc::new(MemoryStore::default());
    let (tx, events) = mpsc::unbounded_channel();
    let tx = Mutex::new(tx);
    let emit: Emit = Arc::new(move |event| {
        let _ = tx.lock().unwrap().send(event);
    });
    App {
        core: Core::new(tokens.clone(), Arc::new(files), emit),
        tokens,
        events,
    }
}

async fn wait(app: &mut App, mut pred: impl FnMut(&UiEvent) -> bool) -> UiEvent {
    tokio::time::timeout(STEP, async {
        loop {
            let event = app.events.recv().await.expect("event stream closed");
            if pred(&event) {
                return event;
            }
        }
    })
    .await
    .expect("timed out waiting for an event")
}

fn tone(path: &Path, seconds: f32) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 48_000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(path, spec).unwrap();
    for i in 0..(48_000.0 * seconds) as usize {
        let t = i as f32 / 48_000.0;
        writer
            .write_sample(0.5 * (2.0 * std::f32::consts::PI * 440.0 * t).sin())
            .unwrap();
    }
    writer.finalize().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn password_login_saves_a_token_used_next_time() {
    let server = Server::start().await;
    let mut alice = app(Files::default());
    let session = alice
        .core
        .connect(server.request("alice", PASSWORD))
        .await
        .unwrap();
    let UiEvent::State {
        session_id,
        channels,
        ..
    } = wait(&mut alice, |e| matches!(e, UiEvent::State { .. })).await
    else {
        unreachable!()
    };
    assert_eq!(session_id, Some(session));
    assert!(
        channels
            .iter()
            .any(|c| c.name == "Lobby" && c.profile == "voice")
    );

    // The token arrives right after the state.
    tokio::time::timeout(STEP, async {
        while alice
            .tokens
            .get(&format!("alice@{}", server.handle.local_addr()))
            .is_none()
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("no token saved");

    alice.core.disconnect().await;
    // No password: the saved token is used.
    alice
        .core
        .connect(server.request("alice", ""))
        .await
        .unwrap();
    wait(&mut alice, |e| matches!(e, UiEvent::State { .. })).await;
    alice.core.disconnect().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn login_errors_are_explained() {
    let server = Server::start().await;
    let alice = app(Files::default());
    assert!(matches!(
        alice.core.connect(server.request("alice", "wrong")).await,
        Err(CommandError::AuthFailed(_))
    ));
    assert_eq!(
        alice.core.connect(server.request("alice", "")).await,
        Err(CommandError::PasswordNeeded)
    );
    let mut bad = server.request("alice", PASSWORD);
    bad.fingerprint = "12".to_owned();
    assert!(matches!(
        alice.core.connect(bad).await,
        Err(CommandError::Invalid(_))
    ));
    assert_eq!(
        alice.core.join(1).await,
        Err(CommandError::NotConnected),
        "join before connecting"
    );

    // A refused token is forgotten, so the next attempt asks for the password.
    let key = format!("alice@{}", server.handle.local_addr());
    alice.tokens.set(&key, &[7; 32]);
    assert!(matches!(
        alice.core.connect(server.request("alice", "")).await,
        Err(CommandError::AuthFailed(_))
    ));
    assert_eq!(alice.tokens.get(&key), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn members_join_and_mute() {
    let server = Server::start().await;
    let mut alice = app(Files::default());
    let mut bob = app(Files::default());
    let alice_session = alice
        .core
        .connect(server.request("alice", PASSWORD))
        .await
        .unwrap();
    bob.core
        .connect(server.request("bob", PASSWORD))
        .await
        .unwrap();
    wait(&mut bob, |e| matches!(e, UiEvent::State { .. })).await;

    alice.core.join(1).await.unwrap();
    wait(&mut bob, |e| {
        matches!(e, UiEvent::Member { member }
            if member.session_id == alice_session && member.channel_id == 1)
    })
    .await;
    alice.core.set_voice_state(true, true).await.unwrap();
    wait(&mut bob, |e| {
        matches!(e, UiEvent::Member { member }
            if member.session_id == alice_session && member.muted && member.deafened)
    })
    .await;
    alice.core.leave().await.unwrap();
    wait(&mut bob, |e| {
        matches!(e, UiEvent::Member { member }
            if member.session_id == alice_session && member.channel_id == 0)
    })
    .await;
    // Without devices the call still works; the interface is told there is no sound.
    wait(&mut alice, |e| {
        matches!(e, UiEvent::AudioUnavailable { .. })
    })
    .await;
    alice.core.disconnect().await;
    bob.core.disconnect().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn speaking_reaches_the_interface() {
    let server = Server::start().await;
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("in.wav");
    tone(&input, 3.0);
    let mut alice = app(Files {
        input: Some(input),
        output: None,
    });
    let mut bob = app(Files {
        input: None,
        output: Some(dir.path().join("out.wav")),
    });
    let alice_session = alice
        .core
        .connect(server.request("alice", PASSWORD))
        .await
        .unwrap();
    bob.core
        .connect(server.request("bob", PASSWORD))
        .await
        .unwrap();
    bob.core.join(1).await.unwrap();
    alice.core.join(1).await.unwrap();
    wait(&mut bob, |e| {
        matches!(e, UiEvent::Speaking { session_id, active: true } if *session_id == alice_session)
    })
    .await;
    wait(&mut alice, |e| {
        matches!(e, UiEvent::LocalActivity { speaking: true, .. })
    })
    .await;
    alice.core.disconnect().await;
    wait(&mut bob, |e| {
        matches!(e, UiEvent::Speaking { session_id, active: false } if *session_id == alice_session)
    })
    .await;
    bob.core.disconnect().await;
}
