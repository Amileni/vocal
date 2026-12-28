//! The command layer against a real local server, without a webview.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tempfile::TempDir;
use tokio::sync::mpsc;
use vocal_audio::{FileCapture, FileSink};
use vocal_desktop::settings::{PersonVolume, Settings, Transmit};
use vocal_desktop::shortcuts::Shortcuts;
use vocal_desktop::{
    AudioDevices, AudioPair, CommandError, ConnectRequest, Core, Emit, KickScope, MemoryStore,
    TokenStore, UiEvent,
};
use vocal_server::perm::{ADMINISTRATOR, MEMBER};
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
        vocal_server::accounts::create_user(handle.db(), "admin", PASSWORD, &[ADMINISTRATOR])
            .await
            .unwrap();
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
    opened: AtomicUsize,
    /// The devices cannot be opened.
    broken: AtomicBool,
}

impl AudioDevices for Files {
    fn open(&self, _settings: &vocal_desktop::settings::AudioSettings) -> AudioPair {
        self.opened.fetch_add(1, Ordering::SeqCst);
        if self.broken.load(Ordering::SeqCst) {
            return AudioPair::default();
        }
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
    app_with(Arc::new(files), None)
}

fn app_with(files: Arc<Files>, settings: Option<PathBuf>) -> App {
    let tokens = Arc::new(MemoryStore::default());
    let (tx, events) = mpsc::unbounded_channel();
    let tx = Mutex::new(tx);
    let emit: Emit = Arc::new(move |event| {
        let _ = tx.lock().unwrap().send(event);
    });
    App {
        core: Core::new(tokens.clone(), files, emit, settings),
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
    assert!(!alice.core.is_connected());
    let session = alice
        .core
        .connect(server.request("alice", PASSWORD))
        .await
        .unwrap();
    // `vocal://` links are ignored while signed in.
    assert!(alice.core.is_connected());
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
    assert!(!alice.core.is_connected());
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
        ..Files::default()
    });
    let mut bob = app(Files {
        output: Some(dir.path().join("out.wav")),
        ..Files::default()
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

async fn user_id_of(app: &mut App, name: &str) -> u64 {
    loop {
        match wait(app, |e| {
            matches!(e, UiEvent::State { .. } | UiEvent::Member { .. })
        })
        .await
        {
            UiEvent::State { members, .. } => {
                if let Some(m) = members.iter().find(|m| m.display_name == name) {
                    return m.user_id;
                }
            }
            UiEvent::Member { member } if member.display_name == name => return member.user_id,
            _ => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn push_to_talk_setting_gates_the_voice() {
    let server = Server::start().await;
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("in.wav");
    tone(&input, 6.0);
    let alice = app(Files {
        input: Some(input),
        ..Files::default()
    });
    let mut bob = app(Files {
        output: Some(dir.path().join("out.wav")),
        ..Files::default()
    });
    let alice_session = alice
        .core
        .connect(server.request("alice", PASSWORD))
        .await
        .unwrap();
    alice
        .core
        .update_settings(Settings {
            transmit: Transmit::PushToTalk,
            shortcuts: Shortcuts {
                push_to_talk: Some("F13".to_owned()),
                ..Shortcuts::default()
            },
            ..alice.core.settings()
        })
        .unwrap();
    bob.core
        .connect(server.request("bob", PASSWORD))
        .await
        .unwrap();
    bob.core.join(1).await.unwrap();
    alice.core.join(1).await.unwrap();
    let quiet = tokio::time::timeout(Duration::from_millis(800), async {
        wait(&mut bob, |e| matches!(e, UiEvent::Speaking { .. })).await
    })
    .await;
    assert!(
        quiet.is_err(),
        "voice sent with the key released: {quiet:?}"
    );

    alice.core.set_ptt(true);
    wait(&mut bob, |e| {
        matches!(e, UiEvent::Speaking { session_id, active: true } if *session_id == alice_session)
    })
    .await;
    alice.core.set_ptt(false);
    wait(&mut bob, |e| {
        matches!(e, UiEvent::Speaking { session_id, active: false } if *session_id == alice_session)
    })
    .await;

    // Back to continuous during the call: voice flows without the key.
    alice
        .core
        .update_settings(Settings {
            transmit: Transmit::Continuous,
            ..alice.core.settings()
        })
        .unwrap();
    wait(&mut bob, |e| {
        matches!(e, UiEvent::Speaking { session_id, active: true } if *session_id == alice_session)
    })
    .await;
    alice.core.disconnect().await;
    bob.core.disconnect().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn settings_are_saved_without_secrets_and_volumes_per_server() {
    let server = Server::start().await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let mut alice = app_with(Arc::new(Files::default()), Some(path.clone()));
    assert_eq!(
        alice.core.set_volume(5, PersonVolume::default()),
        Err(CommandError::NotConnected)
    );
    let bob = app(Files::default());
    bob.core
        .connect(server.request("bob", PASSWORD))
        .await
        .unwrap();
    alice
        .core
        .connect(server.request("alice", PASSWORD))
        .await
        .unwrap();
    let bob_id = user_id_of(&mut alice, "bob").await;
    let quiet = PersonVolume {
        volume: 0.5,
        muted: true,
    };
    alice.core.set_volume(bob_id, quiet).unwrap();
    assert!(matches!(
        alice.core.update_settings(Settings {
            shortcuts: Shortcuts {
                push_to_talk: Some("NoSuchKey".to_owned()),
                ..Shortcuts::default()
            },
            ..alice.core.settings()
        }),
        Err(CommandError::Invalid(_))
    ));
    alice.core.disconnect().await;

    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("\"username\": \"alice\""), "{text}");
    assert!(!text.contains(PASSWORD), "password saved: {text}");
    let reloaded = Settings::load(&path);
    let server_key = server.handle.local_addr().to_string();
    assert_eq!(
        reloaded.volumes_for(&server_key).collect::<Vec<_>>(),
        vec![(bob_id, quiet)]
    );
    assert_eq!(reloaded.volumes_for("vocal.example.org:4433").count(), 0);
    // A new start reads them back.
    let again = app_with(Arc::new(Files::default()), Some(path));
    assert_eq!(again.core.settings().username, "alice");
    bob.core.disconnect().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn changed_devices_are_switched_without_reconnecting() {
    let server = Server::start().await;
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("in.wav");
    tone(&input, 3.0);
    let files = Arc::new(Files {
        input: Some(input),
        output: Some(dir.path().join("out.wav")),
        ..Files::default()
    });
    let mut alice = app_with(files.clone(), None);
    alice
        .core
        .connect(server.request("alice", PASSWORD))
        .await
        .unwrap();
    alice.core.join(1).await.unwrap();
    assert_eq!(files.opened.load(Ordering::SeqCst), 1);
    let mut settings = alice.core.settings();
    settings.audio.input_device = Some("Headset".to_owned());
    alice.core.update_settings(settings.clone()).unwrap();
    assert_eq!(files.opened.load(Ordering::SeqCst), 2);
    // Same devices again: nothing reopened.
    alice.core.update_settings(settings.clone()).unwrap();
    assert_eq!(files.opened.load(Ordering::SeqCst), 2);
    // A device that cannot be opened: the call and the settings keep the old ones.
    files.broken.store(true, Ordering::SeqCst);
    let mut unplugged = settings.clone();
    unplugged.audio.output_device = Some("Gone".to_owned());
    unplugged.transmit = Transmit::Continuous;
    assert!(matches!(
        alice.core.update_settings(unplugged),
        Err(CommandError::Failed(_))
    ));
    let kept = alice.core.settings();
    assert_eq!(kept.audio, settings.audio);
    assert_eq!(
        kept.transmit,
        Transmit::Continuous,
        "the rest still applies"
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    while let Ok(event) = alice.events.try_recv() {
        assert!(!matches!(
            event,
            UiEvent::Reconnecting | UiEvent::Disconnected { .. }
        ));
    }
    assert_eq!(alice.core.leave().await, Ok(()));
    alice.core.disconnect().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_managers_can_invite() {
    let server = Server::start().await;
    let mut alice = app(Files::default());
    alice
        .core
        .connect(server.request("alice", PASSWORD))
        .await
        .unwrap();
    let UiEvent::State { can_invite, .. } =
        wait(&mut alice, |e| matches!(e, UiEvent::State { .. })).await
    else {
        unreachable!()
    };
    assert!(!can_invite);
    assert!(matches!(
        alice.core.create_invite().await,
        Err(CommandError::Failed(_))
    ));

    let mut admin = app(Files::default());
    admin
        .core
        .connect(server.request("admin", PASSWORD))
        .await
        .unwrap();
    let UiEvent::State { can_invite, .. } =
        wait(&mut admin, |e| matches!(e, UiEvent::State { .. })).await
    else {
        unreachable!()
    };
    assert!(can_invite);
    let invite = admin.core.create_invite().await.unwrap();
    assert!(invite.url.contains("/invite/"), "{}", invite.url);
    alice.core.disconnect().await;
    admin.core.disconnect().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn background_start_signs_in_and_the_tray_toggles_voice() {
    let server = Server::start().await;
    let mut alice = app(Files::default());
    // Nothing saved yet: no background sign-in.
    assert!(matches!(
        alice.core.sign_in_saved().await,
        Err(CommandError::PasswordNeeded | CommandError::Invalid(_))
    ));
    alice
        .core
        .connect(server.request("alice", PASSWORD))
        .await
        .unwrap();
    wait(&mut alice, |e| matches!(e, UiEvent::State { .. })).await;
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
    assert!(alice.core.current_view().is_none());

    // The start from Windows: saved server, username and token, no window.
    let session = alice.core.sign_in_saved().await.unwrap();
    wait(&mut alice, |e| matches!(e, UiEvent::State { .. })).await;
    let Some(UiEvent::State { session_id, .. }) = alice.core.current_view() else {
        panic!("no view after signing in");
    };
    assert_eq!(session_id, Some(session));

    alice
        .core
        .tray_action(vocal_desktop::background::TrayAction::Mute)
        .await
        .unwrap();
    wait(
        &mut alice,
        |e| matches!(e, UiEvent::Member { member } if member.session_id == session && member.muted),
    )
    .await;
    assert_eq!(alice.core.own_voice(), Some((true, false)));
    alice
        .core
        .tray_action(vocal_desktop::background::TrayAction::Deafen)
        .await
        .unwrap();
    wait(&mut alice, |e| {
        matches!(e, UiEvent::Member { member } if member.session_id == session && member.deafened)
    })
    .await;
    assert_eq!(alice.core.own_voice(), Some((true, true)));

    alice.core.disconnect().await;
    assert!(alice.core.current_view().is_none());
    assert_eq!(alice.core.own_voice(), None);
}

async fn connected(server: &Server, name: &str) -> (App, u32, bool) {
    let mut app = app(Files::default());
    let session = app
        .core
        .connect(server.request(name, PASSWORD))
        .await
        .unwrap();
    let UiEvent::State { can_kick, .. } =
        wait(&mut app, |e| matches!(e, UiEvent::State { .. })).await
    else {
        unreachable!()
    };
    (app, session, can_kick)
}

#[tokio::test(flavor = "multi_thread")]
async fn kicks_out_of_the_channel_then_off_the_server() {
    let server = Server::start().await;
    let (mut alice, alice_session, can_kick) = connected(&server, "alice").await;
    assert!(!can_kick);
    let (admin, admin_session, can_kick) = connected(&server, "admin").await;
    assert!(can_kick);
    assert_eq!(
        alice.core.kick(admin_session, KickScope::Server).await,
        Err(CommandError::Failed(
            "you are not allowed to remove this person".to_owned()
        ))
    );

    alice.core.join(1).await.unwrap();
    assert!(alice.core.audio_running());
    admin
        .core
        .kick(alice_session, KickScope::Channel)
        .await
        .unwrap();
    wait(
        &mut alice,
        |e| matches!(e, UiEvent::Kicked { by } if by == "admin"),
    )
    .await;
    assert!(!alice.core.audio_running(), "the microphone stays open");
    // Still signed in, and may come back.
    alice.core.join(1).await.unwrap();
    assert!(alice.core.audio_running());

    admin
        .core
        .kick(alice_session, KickScope::Server)
        .await
        .unwrap();
    let end = wait(&mut alice, |e| {
        matches!(e, UiEvent::Reconnecting | UiEvent::Disconnected { .. })
    })
    .await;
    assert_eq!(
        end,
        UiEvent::Disconnected {
            reason: "admin removed you from the server".to_owned()
        }
    );
    // The saved sign-in is kept.
    let key = format!("alice@{}", server.handle.local_addr());
    assert!(alice.tokens.get(&key).is_some());
    alice.core.disconnect().await;
    admin.core.disconnect().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn channels_are_managed_with_the_permission_only() {
    let server = Server::start().await;
    let mut alice = app(Files::default());
    alice
        .core
        .connect(server.request("alice", PASSWORD))
        .await
        .unwrap();
    assert!(matches!(
        alice.core.create_channel(0, "Games", "voice", 0).await,
        Err(CommandError::Failed(_))
    ));

    let mut admin = app(Files::default());
    admin
        .core
        .connect(server.request("admin", PASSWORD))
        .await
        .unwrap();
    let UiEvent::State {
        can_manage_channels,
        new_connection,
        ..
    } = wait(&mut admin, |e| matches!(e, UiEvent::State { .. })).await
    else {
        unreachable!()
    };
    assert!(can_manage_channels);
    assert!(new_connection);
    assert!(matches!(
        admin.core.update_channel(1, "Lobby", "loud", 0).await,
        Err(CommandError::Invalid(_))
    ));
    assert!(matches!(
        admin.core.update_channel(1, " ", "voice", 0).await,
        Err(CommandError::Invalid(_))
    ));
    admin
        .core
        .update_channel(1, "Hall", "eco", 24)
        .await
        .unwrap();
    wait(&mut alice, |e| {
        matches!(e, UiEvent::State { channels, .. }
            if channels.iter().any(|c| c.id == 1 && c.name == "Hall" && c.profile == "eco" && c.bitrate_kbps == 24))
    })
    .await;
    alice.core.disconnect().await;
    admin.core.disconnect().await;
}

/// The loudest sample of a WAV file.
fn loudest(path: &Path) -> f32 {
    hound::WavReader::open(path)
        .unwrap()
        .samples::<f32>()
        .map(|s| s.unwrap().abs())
        .fold(0.0, f32::max)
}

#[tokio::test(flavor = "multi_thread")]
async fn joining_is_heard_in_the_call_unless_it_is_off() {
    let server = Server::start().await;
    let dir = tempfile::tempdir().unwrap();
    for (name, on) in [("on.wav", true), ("off.wav", false)] {
        let output = dir.path().join(name);
        let alice = app(Files {
            output: Some(output.clone()),
            ..Files::default()
        });
        let mut settings = alice.core.settings();
        settings.sounds.own_channel = on;
        alice.core.update_settings(settings).unwrap();
        alice
            .core
            .connect(server.request("alice", PASSWORD))
            .await
            .unwrap();
        alice.core.join(1).await.unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
        alice.core.disconnect().await;
        assert_eq!(loudest(&output) > 0.1, on, "{name}");
    }
}
