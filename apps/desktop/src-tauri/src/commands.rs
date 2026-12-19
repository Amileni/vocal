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

use crate::tokens::TokenStore;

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

/// The one event stream the interface listens to.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum UiEvent {
    /// Full state: after connecting and after each reconnection. Replaces everything. The own
    /// session id is known here after connecting, and with `Reconnected` after a reconnection.
    #[serde(rename_all = "camelCase")]
    State {
        session_id: Option<u32>,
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
    fn open(&self) -> AudioPair;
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
}

/// Where the token of an account on a server is kept.
fn token_key(server: &str, username: &str) -> String {
    format!("{username}@{server}")
}

impl Core {
    pub fn new(tokens: Arc<dyn TokenStore>, audio: Arc<dyn AudioDevices>, emit: Emit) -> Self {
        Self {
            tokens,
            audio,
            emit,
            live: tokio::sync::Mutex::new(None),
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
        let options = ConnectOptions {
            server,
            trust,
            credentials,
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
        *self.live.lock().await = Some(Live {
            client,
            shared,
            task,
        });
        info!(session_id, "connected");
        Ok(session_id)
    }

    /// Closes the connection, if any.
    pub async fn disconnect(&self) {
        let Some(live) = self.live.lock().await.take() else {
            return;
        };
        live.task.abort();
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
        let devices = self.audio.open();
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
                ..PipelineOptions::default()
            },
        );
        match pipeline {
            Ok(pipeline) => {
                *lock(&live.shared.voice) = Some(pipeline.input());
                *lock(&live.shared.pipeline) = Some(pipeline);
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

    /// Own mute and deafen, as others see them.
    pub async fn set_voice_state(&self, muted: bool, deafened: bool) -> Result<(), CommandError> {
        let live = self.live.lock().await;
        let live = live.as_ref().ok_or(CommandError::NotConnected)?;
        live.client.set_voice_state(muted, deafened).await?;
        Ok(())
    }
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
        };
        emit(ui);
    }
}
