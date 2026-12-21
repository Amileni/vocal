//! The command layer: what the interface can ask, without Tauri, so it can be tested against a
//! real server. `lib.rs` wraps each method in a Tauri command.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tracing::{info, warn};
use vocal_audio::{AudioProfile, CaptureBackend, PlaybackBackend};
use vocal_client_core::{
    Client, ClientError, ClientEvent, ConnectOptions, Credentials, Pipeline, PipelineOptions,
    ServerTrust, VoiceInput, parse_fingerprint, server_host,
};
use vocal_protocol::pb;

use crate::background::{self, Attention, TrayAction};
use crate::ptt::{Binding, Watched};
use crate::settings::{AudioSettings, PersonVolume, Settings};
use crate::tokens::TokenStore;
use crate::view::View;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The login form. An empty password means "use the saved token".
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectRequest {
    pub server: String,
    pub username: String,
    #[serde(default)]
    pub password: String,
    /// SHA-256 of a self-signed certificate (64 hexadecimal digits); empty: public certificate.
    #[serde(default)]
    pub fingerprint: String,
}

/// What the interface shows of an error. Never holds a password or a token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[serde(tag = "kind", content = "message", rename_all = "camelCase")]
pub enum CommandError {
    /// The form is incomplete or malformed.
    #[error("{0}")]
    Invalid(String),
    /// Wrong password, or saved token no longer valid (it is then forgotten).
    #[error("{0}")]
    AuthFailed(String),
    /// No password and no saved token.
    #[error("enter your password")]
    PasswordNeeded,
    #[error("not connected")]
    NotConnected,
    #[error("{0}")]
    Failed(String),
}

impl From<ClientError> for CommandError {
    fn from(error: ClientError) -> Self {
        match error {
            ClientError::AuthFailed(message) => CommandError::AuthFailed(message),
            ClientError::NotConnected => CommandError::NotConnected,
            other => CommandError::Failed(other.to_string()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelView {
    pub id: u64,
    pub parent_id: u64,
    pub name: String,
    pub position: u32,
    pub profile: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MemberView {
    pub session_id: u32,
    pub user_id: u64,
    pub display_name: String,
    pub channel_id: u64,
    pub muted: bool,
    pub deafened: bool,
    pub connected: bool,
}

impl From<&pb::VoiceState> for MemberView {
    fn from(m: &pb::VoiceState) -> Self {
        Self {
            session_id: m.session_id,
            user_id: m.user_id,
            display_name: m.display_name.clone(),
            channel_id: m.channel_id,
            muted: m.muted,
            deafened: m.deafened,
            connected: m.connected,
        }
    }
}

fn profile_name(profile: AudioProfile) -> &'static str {
    match profile {
        AudioProfile::Voice => "voice",
        AudioProfile::LowLatency => "lowLatency",
        AudioProfile::Eco => "eco",
        AudioProfile::Music => "music",
        AudioProfile::Lossy => "lossy",
    }
}

impl From<&pb::Channel> for ChannelView {
    fn from(c: &pb::Channel) -> Self {
        Self {
            id: c.id,
            parent_id: c.parent_id,
            name: c.name.clone(),
            position: c.position,
            profile: profile_name(c.profile()).to_owned(),
        }
    }
}

/// An invitation link to give to a friend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Invite {
    pub url: String,
    pub expires_at_ms: i64,
}

/// The one event stream the interface listens to.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum UiEvent {
    /// Full state: after connecting and after each reconnection. Replaces everything. The own
    /// session id is known here after connecting, and with `Reconnected` after a reconnection.
    #[serde(rename_all = "camelCase")]
    State {
        session_id: Option<u32>,
        /// The user may create invitations (`MANAGE_USERS`, decision D4).
        can_invite: bool,
        channels: Vec<ChannelView>,
        members: Vec<MemberView>,
    },
    Member {
        member: MemberView,
    },
    #[serde(rename_all = "camelCase")]
    Speaking {
        session_id: u32,
        active: bool,
    },
    #[serde(rename_all = "camelCase")]
    LocalActivity {
        speaking: bool,
        level_db: f32,
    },
    Reconnecting,
    #[serde(rename_all = "camelCase")]
    Reconnected {
        session_id: Option<u32>,
    },
    /// Final; the interface goes back to the login screen.
    Disconnected {
        reason: String,
    },
    /// Voice works without sound: the devices could not be opened.
    AudioUnavailable {
        reason: String,
    },
}

/// Opens the audio devices for a call.
pub trait AudioDevices: Send + Sync {
    fn open(&self, settings: &AudioSettings) -> AudioPair;
    /// Device names for the settings screen; empty where live audio is not supported.
    fn list(&self, settings: &AudioSettings) -> DeviceLists {
        let _ = settings;
        DeviceLists::default()
    }
}

/// Devices the settings screen offers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceLists {
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
}

/// Capture and playback for one call; `None` where the device could not be opened.
#[derive(Default)]
pub struct AudioPair {
    pub capture: Option<Box<dyn CaptureBackend>>,
    pub playback: Option<Box<dyn PlaybackBackend>>,
}

pub type Emit = Arc<dyn Fn(UiEvent) + Send + Sync>;

/// A live connection and what goes with it.
struct Live {
    client: Arc<Client>,
    shared: Arc<LiveShared>,
    task: JoinHandle<()>,
    /// `host:port`, the key of the per-person volumes.
    server: String,
}

/// Read by the event task.
struct LiveShared {
    channels: Mutex<Vec<pb::Channel>>,
    voice: Mutex<Option<VoiceInput>>,
    pipeline: Mutex<Option<Pipeline>>,
}

/// The application's state behind the commands.
pub struct Core {
    tokens: Arc<dyn TokenStore>,
    audio: Arc<dyn AudioDevices>,
    emit: Emit,
    live: tokio::sync::Mutex<Option<Live>>,
    /// The live connection's pipeline holder and server, for the push-to-talk thread and
    /// settings changes, which do not wait for `live`.
    current: Mutex<Option<(Arc<LiveShared>, String)>>,
    settings: Mutex<Settings>,
    /// `None`: settings are not saved (tests).
    settings_path: Option<std::path::PathBuf>,
    ptt_pressed: std::sync::atomic::AtomicBool,
    /// The push-to-talk binding the watcher follows.
    ptt: Arc<Watched>,
    /// What the interface shows, for a window shown later and the notification area menu.
    view: Arc<Mutex<View>>,
    /// Unread mentions (the dot of the notification area icon).
    attention: Attention,
}

/// Where the token of an account on a server is kept.
fn token_key(server: &str, username: &str) -> String {
    format!("{username}@{server}")
}

impl Core {
    /// With `settings_path`, settings are read from it now and written to it on each change.
    pub fn new(
        tokens: Arc<dyn TokenStore>,
        audio: Arc<dyn AudioDevices>,
        emit: Emit,
        settings_path: Option<std::path::PathBuf>,
    ) -> Self {
        let settings = settings_path
            .as_deref()
            .map(Settings::load)
            .unwrap_or_default();
        let ptt = Arc::new(Watched::default());
        ptt.set(binding(&settings));
        let view = Arc::new(Mutex::new(View::default()));
        let follow = view.clone();
        let emit: Emit = Arc::new(move |event| {
            lock(&follow).apply(&event);
            emit(event);
        });
        Self {
            tokens,
            audio,
            emit,
            live: tokio::sync::Mutex::new(None),
            current: Mutex::new(None),
            settings: Mutex::new(settings),
            settings_path,
            ptt_pressed: std::sync::atomic::AtomicBool::new(false),
            ptt,
            view,
            attention: Attention::default(),
        }
    }

    /// The full state the interface should show, or `None` when signed out.
    pub fn current_view(&self) -> Option<UiEvent> {
        lock(&self.view).snapshot()
    }

    /// The user's own `(muted, deafened)`, when signed in.
    pub fn own_voice(&self) -> Option<(bool, bool)> {
        lock(&self.view).own_voice()
    }

    /// The notice "vocal is still running" was shown: never again.
    pub fn background_notice_shown(&self) {
        let mut settings = lock(&self.settings);
        settings.background_notice_shown = true;
        self.save(&settings);
    }

    /// Sets "Start with Windows" without touching the entry (it was changed outside vocal).
    pub fn set_start_with_windows(&self, on: bool) {
        let mut settings = lock(&self.settings);
        settings.start_with_windows = on;
        self.save(&settings);
    }

    pub fn attention(&self) -> &Attention {
        &self.attention
    }

    /// Signs in with the last server, username and fingerprint and the saved token: the start
    /// from Windows, without a window (decision D19).
    pub async fn sign_in_saved(&self) -> Result<u32, CommandError> {
        let saved = self.settings();
        self.connect(ConnectRequest {
            server: saved.server,
            username: saved.username,
            password: String::new(),
            fingerprint: saved.fingerprint,
        })
        .await
    }

    /// Mute or Deafen from the notification area menu; other actions do nothing here.
    pub async fn tray_action(&self, action: TrayAction) -> Result<(), CommandError> {
        let (muted, deafened) = self.own_voice().ok_or(CommandError::NotConnected)?;
        match background::toggled(action, muted, deafened) {
            Some((muted, deafened)) => self.set_voice_state(muted, deafened).await,
            None => Ok(()),
        }
    }

    /// The binding the push-to-talk watcher follows.
    pub fn ptt_binding(&self) -> Arc<Watched> {
        self.ptt.clone()
    }

    /// The push-to-talk key went down or up.
    pub fn set_ptt(&self, pressed: bool) {
        self.ptt_pressed
            .store(pressed, std::sync::atomic::Ordering::Release);
        if let Some((shared, _)) = lock(&self.current).as_ref()
            && let Some(pipeline) = lock(&shared.pipeline).as_ref()
        {
            pipeline.set_ptt(pressed);
        }
    }

    pub fn settings(&self) -> Settings {
        lock(&self.settings).clone()
    }

    /// Device names for the settings screen, with the chosen API.
    pub fn devices(&self) -> DeviceLists {
        let audio = lock(&self.settings).audio.clone();
        self.audio.list(&audio)
    }

    /// Saves new settings and applies them to the call at once; changed devices are switched
    /// without reconnecting. The volumes are kept as they are (see [`Core::set_volume`]).
    pub fn update_settings(&self, new: Settings) -> Result<(), CommandError> {
        let new = new.sanitized();
        if let Some(key) = new.ptt_key.as_deref()
            && key.parse::<Binding>().is_err()
        {
            return Err(CommandError::Invalid(format!(
                "unknown push-to-talk key {key:?}"
            )));
        }
        let old = {
            let mut settings = lock(&self.settings);
            let volumes = std::mem::take(&mut settings.volumes);
            let old = std::mem::replace(
                &mut *settings,
                Settings {
                    volumes,
                    ..new.clone()
                },
            );
            self.save(&settings);
            old
        };
        self.ptt.set(binding(&new));
        let current = lock(&self.current).as_ref().map(|(s, _)| s.clone());
        let Some(shared) = current else {
            return Ok(());
        };
        let pipeline = lock(&shared.pipeline);
        let Some(pipeline) = pipeline.as_ref() else {
            return Ok(());
        };
        pipeline.set_transmit_mode(new.transmit.into());
        pipeline.set_processing(new.processing_settings());
        if old.audio != new.audio {
            let switched = match self.audio.open(&new.audio) {
                AudioPair {
                    capture: Some(capture),
                    playback: Some(playback),
                } => pipeline
                    .switch_devices(capture, playback)
                    .map_err(|e| CommandError::Failed(format!("cannot switch the devices: {e}"))),
                _ => Err(CommandError::Failed(
                    "cannot open the chosen devices".to_owned(),
                )),
            };
            if switched.is_err() {
                // The call keeps the old devices: the settings say so too.
                let mut settings = lock(&self.settings);
                settings.audio = old.audio;
                self.save(&settings);
            }
            switched?;
        }
        Ok(())
    }

    /// The local volume and mute of a person on the current server, saved and applied.
    pub fn set_volume(&self, user_id: u64, volume: PersonVolume) -> Result<(), CommandError> {
        let current = lock(&self.current).clone();
        let (shared, server) = current.ok_or(CommandError::NotConnected)?;
        {
            let mut settings = lock(&self.settings);
            settings.set_volume(&server, user_id, volume);
            self.save(&settings);
        }
        if let Some(pipeline) = lock(&shared.pipeline).as_ref() {
            pipeline.set_user_volume(user_id, volume.gain());
        }
        Ok(())
    }

    fn save(&self, settings: &Settings) {
        if let Some(path) = &self.settings_path
            && let Err(error) = settings.save(path)
        {
            warn!(%error, path = %path.display(), "cannot save the settings");
        }
    }

    /// Connects, replacing any current connection; returns the session id. With an empty
    /// password the saved token is used; a refused token is forgotten.
    pub async fn connect(&self, request: ConnectRequest) -> Result<u32, CommandError> {
        let server = request.server.trim().to_owned();
        let username = request.username.trim().to_owned();
        if username.is_empty() {
            return Err(CommandError::Invalid("enter your username".to_owned()));
        }
        let trust = if request.fingerprint.trim().is_empty() {
            let host = server_host(&server).ok_or_else(|| {
                CommandError::Invalid(
                    "server: expected host:port, such as vocal.example.org:4433".to_owned(),
                )
            })?;
            ServerTrust::WebPki {
                server_name: host.to_owned(),
            }
        } else {
            let fingerprint = parse_fingerprint(request.fingerprint.trim()).ok_or_else(|| {
                CommandError::Invalid("fingerprint: expected 64 hexadecimal digits".to_owned())
            })?;
            ServerTrust::Fingerprint(fingerprint)
        };
        let key = token_key(&server, &username);
        let (credentials, with_token) = if request.password.is_empty() {
            match self.tokens.get(&key) {
                Some(token) => (Credentials::Token(token), true),
                None => return Err(CommandError::PasswordNeeded),
            }
        } else {
            (
                Credentials::Password {
                    username: username.clone(),
                    password: request.password,
                    device_name: device_name(),
                },
                false,
            )
        };

        self.disconnect().await;
        let fingerprint_text = request.fingerprint.trim().to_owned();
        let options = ConnectOptions {
            server: server.clone(),
            trust,
            credentials,
            chat: None,
        };
        let (client, events) = match Client::connect(options).await {
            Ok(connected) => connected,
            Err(ClientError::AuthFailed(message)) if with_token => {
                self.tokens.delete(&key);
                return Err(CommandError::AuthFailed(message));
            }
            Err(error) => return Err(error.into()),
        };
        let session_id = client.session_id().ok_or(CommandError::NotConnected)?;
        let shared = Arc::new(LiveShared {
            channels: Mutex::new(Vec::new()),
            voice: Mutex::new(None),
            pipeline: Mutex::new(None),
        });
        let client = Arc::new(client);
        let task = tokio::spawn(forward(
            events,
            shared.clone(),
            self.emit.clone(),
            self.tokens.clone(),
            key,
            Arc::downgrade(&client),
        ));
        *lock(&self.current) = Some((shared.clone(), server.clone()));
        *self.live.lock().await = Some(Live {
            client,
            shared,
            task,
            server: server.clone(),
        });
        {
            // Fill the form next time; never the password.
            let mut settings = lock(&self.settings);
            settings.server = server;
            settings.username = username;
            settings.fingerprint = fingerprint_text;
            self.save(&settings);
        }
        info!(session_id, "connected");
        Ok(session_id)
    }

    /// Signed in, or signing in (the session is busy).
    pub fn is_connected(&self) -> bool {
        self.live.try_lock().map_or(true, |live| live.is_some())
    }

    /// Closes the connection, if any.
    pub async fn disconnect(&self) {
        let Some(live) = self.live.lock().await.take() else {
            return;
        };
        lock(&self.current).take();
        live.task.abort();
        lock(&self.view).clear();
        stop_pipeline(&live.shared);
        match Arc::try_unwrap(live.client) {
            Ok(client) => client.close().await,
            Err(client) => drop(client),
        }
    }

    /// Joins a voice channel and starts the audio with its profile.
    pub async fn join(&self, channel_id: u64) -> Result<(), CommandError> {
        let live = self.live.lock().await;
        let live = live.as_ref().ok_or(CommandError::NotConnected)?;
        let profile = lock(&live.shared.channels)
            .iter()
            .find(|c| c.id == channel_id)
            .map(pb::Channel::profile)
            .unwrap_or(AudioProfile::Voice);
        live.client.join(channel_id).await?;
        stop_pipeline(&live.shared);
        let settings = self.settings();
        let devices = self.audio.open(&settings.audio);
        let missing = match (&devices.capture, &devices.playback) {
            (None, None) => Some("no microphone and no speakers"),
            (None, Some(_)) => Some("no microphone"),
            (Some(_), None) => Some("no speakers"),
            _ => None,
        };
        let pipeline = Pipeline::start(
            &live.client,
            PipelineOptions {
                profile,
                capture: devices.capture,
                playback: devices.playback,
                processing: settings.processing_settings(),
                transmit: settings.transmit.into(),
                ..PipelineOptions::default()
            },
        );
        match pipeline {
            Ok(pipeline) => {
                for (user_id, volume) in settings.volumes_for(&live.server) {
                    pipeline.set_user_volume(user_id, volume.gain());
                }
                *lock(&live.shared.voice) = Some(pipeline.input());
                let mut slot = lock(&live.shared.pipeline);
                let pipeline = slot.insert(pipeline);
                // Order matters: `set_ptt` stores the key state before taking this lock, so
                // either the value read here is already the latest, or `set_ptt` takes the
                // lock after us and applies it to this pipeline. A release is never lost.
                pipeline.set_ptt(self.ptt_pressed.load(std::sync::atomic::Ordering::Acquire));
                drop(slot);
                if let Some(reason) = missing {
                    (self.emit)(UiEvent::AudioUnavailable {
                        reason: reason.to_owned(),
                    });
                }
            }
            Err(error) => {
                warn!(%error, "cannot start the audio");
                (self.emit)(UiEvent::AudioUnavailable {
                    reason: error.to_string(),
                });
            }
        }
        Ok(())
    }

    /// Leaves the voice channel and stops the audio.
    pub async fn leave(&self) -> Result<(), CommandError> {
        let live = self.live.lock().await;
        let live = live.as_ref().ok_or(CommandError::NotConnected)?;
        stop_pipeline(&live.shared);
        live.client.leave().await?;
        Ok(())
    }

    /// A single-use invitation link (7 days); needs `MANAGE_USERS`.
    pub async fn create_invite(&self) -> Result<Invite, CommandError> {
        let live = self.live.lock().await;
        let live = live.as_ref().ok_or(CommandError::NotConnected)?;
        match live.client.create_invite().await {
            Ok(invite) => Ok(Invite {
                url: invite.url,
                expires_at_ms: invite.expires_at_ms,
            }),
            Err(ClientError::Server {
                code: pb::ErrorCode::Forbidden,
                ..
            }) => Err(CommandError::Failed(
                "you are not allowed to invite people".to_owned(),
            )),
            Err(error) => Err(error.into()),
        }
    }

    /// Own mute and deafen, as others see them.
    pub async fn set_voice_state(&self, muted: bool, deafened: bool) -> Result<(), CommandError> {
        let live = self.live.lock().await;
        let live = live.as_ref().ok_or(CommandError::NotConnected)?;
        live.client.set_voice_state(muted, deafened).await?;
        Ok(())
    }
}

fn binding(settings: &Settings) -> Option<Binding> {
    settings.ptt_key.as_deref().and_then(|k| k.parse().ok())
}

fn stop_pipeline(shared: &LiveShared) {
    lock(&shared.voice).take();
    if let Some(pipeline) = lock(&shared.pipeline).take() {
        pipeline.stop();
    }
}

/// The device name shown in the account's sessions.
fn device_name() -> String {
    format!("vocal desktop ({})", std::env::consts::OS)
}

/// Gives voice to the pipeline and turns the rest into interface events.
async fn forward(
    mut events: mpsc::Receiver<ClientEvent>,
    shared: Arc<LiveShared>,
    emit: Emit,
    tokens: Arc<dyn TokenStore>,
    key: String,
    client: Weak<Client>,
) {
    let session_id = || client.upgrade().and_then(|c| c.session_id());
    let can_invite = || {
        client
            .upgrade()
            .and_then(|c| c.global_permissions())
            .is_some_and(|p| p & vocal_protocol::perm::MANAGE_USERS != 0)
    };
    while let Some(event) = events.recv().await {
        if let Some(voice) = lock(&shared.voice).as_ref() {
            voice.observe(&event);
        }
        let ui = match event {
            ClientEvent::Voice { .. } => continue,
            ClientEvent::State(state) => {
                *lock(&shared.channels) = state.channels.clone();
                UiEvent::State {
                    session_id: session_id(),
                    can_invite: can_invite(),
                    channels: state.channels.iter().map(ChannelView::from).collect(),
                    members: state.members.iter().map(MemberView::from).collect(),
                }
            }
            ClientEvent::TokenIssued(token) => {
                tokens.set(&key, &token);
                continue;
            }
            ClientEvent::Member(member) => UiEvent::Member {
                member: MemberView::from(&member),
            },
            ClientEvent::Speaking { session_id, active } => {
                UiEvent::Speaking { session_id, active }
            }
            ClientEvent::LocalActivity { speaking, level_db } => {
                UiEvent::LocalActivity { speaking, level_db }
            }
            ClientEvent::Reconnecting => UiEvent::Reconnecting,
            ClientEvent::Reconnected => UiEvent::Reconnected {
                session_id: session_id(),
            },
            ClientEvent::Disconnected(error) => {
                if matches!(error, ClientError::AuthFailed(_)) {
                    tokens.delete(&key);
                }
                stop_pipeline(&shared);
                UiEvent::Disconnected {
                    reason: error.to_string(),
                }
            }
            // The chat pane comes with T3.9; the chat is not enabled before.
            _ => continue,
        };
        emit(ui);
    }
}
