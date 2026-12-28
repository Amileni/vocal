//! The command layer: what the interface can ask, without Tauri, so it can be tested against a
//! real server. `lib.rs` wraps each method in a Tauri command.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};
use vocal_audio::{AudioProfile, CaptureBackend, PlaybackBackend};
use vocal_client_core::{
    ChatOptions, Client, ClientError, ClientEvent, ConnectOptions, Credentials, Crop, Draft,
    IdentityStatus, MembershipChange, Pacer, PasswordStatus, Pipeline, PipelineOptions, Progress,
    RecoveryPhrase, ServerTrust, VoiceInput, parse_fingerprint, server_host,
};
use vocal_protocol::{pb, perm};

use crate::background::{self, Attention, NotifyPrefs, TrayAction, TrayState};
use crate::chat::{
    ChatShared, ChatStatus, ChatSummary, DraftView, HistoryPage, Media, MediaKind, MessageView,
    Notifier, PEOPLE, Person, SendRequest, draft_name,
};
use crate::profiles::{AvatarHash, ProfileRequest, ProfileView, avatar_name};
use crate::settings::{AudioSettings, PersonVolume, Settings, Transmit};
use crate::shortcuts::{GlobalAction, Globals, Watched};
use crate::sounds::{Cue, Output, Sound, Sounds};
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
    /// The user cancelled the operation (a send with attachments).
    #[error("cancelled")]
    Cancelled,
    /// Someone in the channel has a new identity key the user has not accepted yet.
    #[error(
        "someone in this channel has a new identity: compare their safety code and accept it first"
    )]
    IdentityChangePending,
    #[error("{0}")]
    Failed(String),
}

impl From<ClientError> for CommandError {
    fn from(error: ClientError) -> Self {
        match error {
            ClientError::AuthFailed(message) => CommandError::AuthFailed(message),
            ClientError::NotConnected => CommandError::NotConnected,
            ClientError::ChatDisabled => {
                CommandError::Failed("the chat is not available".to_owned())
            }
            ClientError::E2e(vocal_client_core::E2eError::IdentityChangePending) => {
                CommandError::IdentityChangePending
            }
            ClientError::E2e(vocal_client_core::E2eError::BadPhrase) => {
                CommandError::Invalid("not a valid 24-word recovery phrase".to_owned())
            }
            ClientError::E2e(
                e @ (vocal_client_core::E2eError::PasswordLength
                | vocal_client_core::E2eError::WeakPassword),
            ) => CommandError::Invalid(e.to_string()),
            e @ (ClientError::WrongChatPassword
            | ClientError::NoChatPassword
            | ClientError::WrongSealedSecret
            | ClientError::CurrentPasswordNeeded
            | ClientError::SamePassword) => CommandError::Invalid(e.to_string()),
            ClientError::WrongPhrase => {
                CommandError::Invalid("this recovery phrase is not the account's".to_owned())
            }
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
    /// Voice bitrate; 0 = the profile's own.
    pub bitrate_kbps: u32,
    pub can_send: bool,
    pub can_attach: bool,
    /// May delete others' messages.
    pub can_manage_messages: bool,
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
    pub personal_message: String,
    /// Names the picture in `vocal-media` (`avatar/<this>`); empty without one.
    pub avatar: String,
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
            personal_message: m.personal_message.clone(),
            avatar: avatar_name(&m.avatar_hash),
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

fn parse_profile(name: &str) -> Result<AudioProfile, CommandError> {
    [
        AudioProfile::Voice,
        AudioProfile::LowLatency,
        AudioProfile::Eco,
        AudioProfile::Music,
        AudioProfile::Lossy,
    ]
    .into_iter()
    .find(|&p| profile_name(p) == name)
    .ok_or_else(|| CommandError::Invalid("unknown audio profile".to_owned()))
}

impl From<&pb::Channel> for ChannelView {
    fn from(c: &pb::Channel) -> Self {
        Self {
            id: c.id,
            parent_id: c.parent_id,
            name: c.name.clone(),
            position: c.position,
            profile: profile_name(c.profile()).to_owned(),
            bitrate_kbps: c.bitrate_kbps,
            can_send: c.my_permissions & perm::SEND_MESSAGES != 0,
            can_attach: c.my_permissions & perm::ATTACH_FILES != 0,
            can_manage_messages: c.my_permissions & perm::MANAGE_MESSAGES != 0,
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
    /// Full state: after connecting, after each reconnection, and when channels or permissions
    /// change. Replaces everything. The own
    /// session id is known here after connecting, and with `Reconnected` after a reconnection.
    #[serde(rename_all = "camelCase")]
    State {
        session_id: Option<u32>,
        /// The user may create invitations (`MANAGE_USERS`, decision D4).
        can_invite: bool,
        /// The user may remove people (`KICK_MOVE`).
        can_kick: bool,
        /// The user may create, edit and delete channels (`MANAGE_CHANNELS`).
        can_manage_channels: bool,
        /// First state of a connection: the chat starts again. Otherwise it goes on.
        new_connection: bool,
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
        /// The microphone is transmitted.
        sending: bool,
        level_db: f32,
    },
    Reconnecting,
    #[serde(rename_all = "camelCase")]
    Reconnected {
        session_id: Option<u32>,
    },
    /// Someone removed the user from the voice channel; still signed in.
    Kicked {
        by: String,
    },
    /// Final; the interface goes back to the login screen.
    Disconnected {
        reason: String,
    },
    /// Voice works without sound: the devices could not be opened.
    AudioUnavailable {
        reason: String,
    },
    /// Whether the chat can be used: after each connection, then once caught up.
    Chat {
        status: ChatStatus,
    },
    /// A message, new or in a new version: replaces what is shown for its id.
    Message {
        message: MessageView,
    },
    #[serde(rename_all = "camelCase")]
    MessageDeleted {
        channel_id: u64,
        message_id: u64,
    },
    /// Unread messages of others in a channel, and how many mention the user.
    #[serde(rename_all = "camelCase")]
    Unread {
        channel_id: u64,
        count: u32,
        mentions: u32,
    },
    /// Someone types in a channel: shown for 5 s (decision D17).
    #[serde(rename_all = "camelCase")]
    Typing {
        channel_id: u64,
        user_id: u64,
        name: String,
    },
    /// Upload of a send's attachments, in bytes.
    #[serde(rename_all = "camelCase")]
    Upload {
        send_id: u64,
        sent: u64,
        total: u64,
    },
    /// A device joined or left the channel's encrypted group: shown in the channel.
    #[serde(rename_all = "camelCase")]
    Membership {
        channel_id: u64,
        user_id: u64,
        name: String,
        joined: bool,
    },
    /// An account's identity key changed: sending where it is waits until the user accepts.
    #[serde(rename_all = "camelCase")]
    IdentityChanged {
        user_id: u64,
        name: String,
    },
    /// Profiles of people who are away, whose messages are shown.
    Profiles {
        profiles: Vec<ProfileView>,
    },
    /// Open this channel's chat: the window gained the focus just after its notification.
    #[serde(rename_all = "camelCase")]
    OpenChat {
        channel_id: u64,
    },
}

/// What a person is removed from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum KickScope {
    Channel,
    Server,
}

impl From<KickScope> for pb::KickScope {
    fn from(scope: KickScope) -> Self {
        match scope {
            KickScope::Channel => pb::KickScope::Channel,
            KickScope::Server => pb::KickScope::Server,
        }
    }
}

/// Opens the audio devices for a call.
pub trait AudioDevices: Send + Sync {
    fn open(&self, settings: &AudioSettings) -> AudioPair;
    /// The output device in shared mode, for the notification sounds outside a call; `None`
    /// where live audio is not supported.
    fn open_playback(&self, settings: &AudioSettings) -> Option<Box<dyn PlaybackBackend>> {
        let _ = settings;
        None
    }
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
    /// The voice channel the pipeline runs for.
    joined: Mutex<Option<u64>>,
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
    current: Current,
    settings: Arc<Mutex<Settings>>,
    /// `None`: settings are not saved (tests).
    settings_path: Option<std::path::PathBuf>,
    ptt_pressed: std::sync::atomic::AtomicBool,
    /// The shortcuts the watcher follows.
    shortcuts: Arc<Watched>,
    /// What the interface shows, for a window shown later and the notification area menu.
    view: Arc<Mutex<View>>,
    /// The chat's state, with the unread mentions (the dot of the notification area icon).
    chat: Arc<ChatShared>,
    /// Where the encrypted local stores are kept; `None`: no chat.
    chat_dir: Option<std::path::PathBuf>,
    /// Paces every upload of the application (decision D9).
    pacer: Mutex<Arc<Pacer>>,
    /// Called when the notification area icon may have to change.
    on_tray: TrayHook,
    /// The notification sounds.
    sounds: Arc<Sounds>,
}

type Current = Arc<Mutex<Option<(Arc<LiveShared>, String)>>>;

/// Set once the notification area icon exists.
type TrayHook = Arc<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>>;

fn call(hook: &TrayHook) {
    let hook = lock(hook).clone();
    if let Some(hook) = hook {
        hook();
    }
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
        let shortcuts = Arc::new(Watched::default());
        shortcuts.set(globals(&settings));
        let view = Arc::new(Mutex::new(View::default()));
        let chat = Arc::new(ChatShared::default());
        chat.set_prefs(notify_prefs(&settings));
        let pacer = Mutex::new(Arc::new(Pacer::mib_per_second(
            settings.max_upload_mib_per_s,
        )));
        let on_tray = TrayHook::default();
        let settings = Arc::new(Mutex::new(settings));
        let current = Current::default();
        let sounds = Arc::new(sounds(&settings, &current, &audio));
        let (follow, hook, heard) = (view.clone(), on_tray.clone(), sounds.clone());
        let emit: Emit = Arc::new(move |event| {
            let changed = lock(&follow).apply(&event);
            if changed {
                call(&hook);
            }
            heard.on_event(&event);
            emit(event);
        });
        Self {
            tokens,
            audio,
            emit,
            live: tokio::sync::Mutex::new(None),
            current,
            settings,
            settings_path,
            ptt_pressed: std::sync::atomic::AtomicBool::new(false),
            shortcuts,
            view,
            chat,
            chat_dir: None,
            pacer,
            on_tray,
            sounds,
        }
    }

    /// Enables the chat, with the encrypted local stores in `dir`.
    #[must_use]
    pub fn with_chat_dir(mut self, dir: std::path::PathBuf) -> Self {
        self.chat_dir = Some(dir);
        self
    }

    /// Shows the chat notifications (decision D18).
    pub fn set_notifier(&self, notifier: Notifier) {
        self.chat.set_notifier(notifier);
    }

    /// Called when what the notification area icon shows may have changed: the voice state, or
    /// an unread mention. It must not block.
    pub fn set_tray_hook(&self, hook: Arc<dyn Fn() + Send + Sync>) {
        *lock(&self.on_tray) = Some(hook);
    }

    /// What the notification area icon shows, apart from the unread mentions.
    pub fn tray_state(&self) -> TrayState {
        lock(&self.view).tray()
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
        &self.chat.attention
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

    /// The shortcuts the watcher follows.
    pub fn watched_shortcuts(&self) -> Arc<Watched> {
        self.shortcuts.clone()
    }

    /// Does what a global shortcut asks; push-to-talk ([`Core::set_ptt`]) and showing the
    /// window are not done here.
    pub async fn shortcut_action(&self, action: GlobalAction) -> Result<(), CommandError> {
        match action {
            GlobalAction::Mute => self.tray_action(TrayAction::Mute).await,
            GlobalAction::Deafen => self.tray_action(TrayAction::Deafen).await,
            GlobalAction::LeaveVoice => self.leave().await,
            GlobalAction::PushToTalk | GlobalAction::ShowWindow => Ok(()),
        }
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
        new.shortcuts
            .check_change(&lock(&self.settings).shortcuts)
            .map_err(CommandError::Invalid)?;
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
        self.shortcuts.set(globals(&new));
        self.chat.set_prefs(notify_prefs(&new));
        if old.max_upload_mib_per_s != new.max_upload_mib_per_s {
            // The next connection uses it.
            *lock(&self.pacer) = Arc::new(Pacer::mib_per_second(new.max_upload_mib_per_s));
        }
        if old.audio != new.audio {
            // Opened again on the new device.
            self.sounds.release();
        }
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
        self.chat.reset();
        let fingerprint_text = request.fingerprint.trim().to_owned();
        let options = ConnectOptions {
            server: server.clone(),
            trust,
            credentials,
            chat: self.chat_options(&key),
        };
        let chat_on = options.chat.is_some();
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
            joined: Mutex::new(None),
            voice: Mutex::new(None),
            pipeline: Mutex::new(None),
        });
        let client = Arc::new(client);
        let task = tokio::spawn(forward(
            events,
            Forward {
                chat_on,
                shared: shared.clone(),
                chat: self.chat.clone(),
                emit: self.emit.clone(),
                tokens: self.tokens.clone(),
                key,
                client: Arc::downgrade(&client),
                on_tray: self.on_tray.clone(),
                sounds: self.sounds.clone(),
            },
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
        self.sounds.reset();
        call(&self.on_tray);
        self.chat.reset();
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
        let (profile, bitrate_kbps) = lock(&live.shared.channels)
            .iter()
            .find(|c| c.id == channel_id)
            .map(|c| (c.profile(), c.bitrate_kbps))
            .unwrap_or((AudioProfile::Voice, 0));
        let before = live.client.current_channel();
        live.client.join(channel_id).await?;
        stop_pipeline(&live.shared);
        *lock(&live.shared.joined) = Some(channel_id);
        let settings = self.settings();
        let kept_closed = settings.audio.exclusive.then(|| self.sounds.keep_closed());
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
                bitrate_kbps,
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
                // Kicked since the server's reply: `forward` may have looked for a pipeline
                // before this one was there. Any later kick finds it.
                if live.client.current_channel().is_none() {
                    stop_pipeline(&live.shared);
                }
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
        drop(kept_closed);
        // Not when the audio only starts again, for a changed profile.
        if before != Some(channel_id) {
            self.sounds.play(Sound::SelfJoined);
        }
        Ok(())
    }

    /// Leaves the voice channel and stops the audio.
    pub async fn leave(&self) -> Result<(), CommandError> {
        let live = self.live.lock().await;
        let live = live.as_ref().ok_or(CommandError::NotConnected)?;
        let was_in = live.client.current_channel().is_some();
        stop_pipeline(&live.shared);
        live.client.leave().await?;
        if was_in {
            self.sounds.play(Sound::SelfLeft);
        }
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

    /// Removes someone from their voice channel or from the server; they may come back. Needs
    /// `KICK_MOVE`.
    pub async fn kick(&self, session_id: u32, scope: KickScope) -> Result<(), CommandError> {
        let live = self.live.lock().await;
        let live = live.as_ref().ok_or(CommandError::NotConnected)?;
        match live.client.kick(session_id, scope.into()).await {
            Err(ClientError::Server {
                code: pb::ErrorCode::Forbidden,
                ..
            }) => Err(CommandError::Failed(
                "you are not allowed to remove this person".to_owned(),
            )),
            Err(ClientError::Server {
                code: pb::ErrorCode::NotFound,
                ..
            }) => Err(CommandError::Failed(
                "this person is no longer there".to_owned(),
            )),
            other => Ok(other?),
        }
    }

    /// A call's audio (microphone and speakers) is running.
    pub fn audio_running(&self) -> bool {
        lock(&self.current)
            .as_ref()
            .is_some_and(|(shared, _)| lock(&shared.pipeline).is_some())
    }

    /// Creates a channel under `parent_id` (0: at the top); needs `MANAGE_CHANNELS`.
    pub async fn create_channel(
        &self,
        parent_id: u64,
        name: &str,
        profile: &str,
        bitrate_kbps: u32,
    ) -> Result<(), CommandError> {
        let profile = parse_profile(profile)?;
        let live = self.live.lock().await;
        let live = live.as_ref().ok_or(CommandError::NotConnected)?;
        channel_change(
            live.client
                .create_channel(parent_id, name, profile, bitrate_kbps)
                .await,
        )
    }

    /// Replaces a channel's name, profile and bitrate.
    pub async fn update_channel(
        &self,
        channel_id: u64,
        name: &str,
        profile: &str,
        bitrate_kbps: u32,
    ) -> Result<(), CommandError> {
        let profile = parse_profile(profile)?;
        let live = self.live.lock().await;
        let live = live.as_ref().ok_or(CommandError::NotConnected)?;
        channel_change(
            live.client
                .update_channel(channel_id, name, profile, bitrate_kbps)
                .await,
        )
    }

    /// Deletes a channel with its sub-channels, messages and files.
    pub async fn delete_channel(&self, channel_id: u64) -> Result<(), CommandError> {
        let live = self.live.lock().await;
        let live = live.as_ref().ok_or(CommandError::NotConnected)?;
        channel_change(live.client.delete_channel(channel_id).await)
    }

    /// Own mute and deafen, as others see them.
    pub async fn set_voice_state(&self, muted: bool, deafened: bool) -> Result<(), CommandError> {
        let live = self.live.lock().await;
        let live = live.as_ref().ok_or(CommandError::NotConnected)?;
        live.client.set_voice_state(muted, deafened).await?;
        self.sounds.on_voice_state(muted, deafened);
        Ok(())
    }

    /// Plays the sounds of one switch of the settings, even when it is off.
    pub fn preview_sound(&self, cue: Cue) {
        self.sounds.preview(cue);
    }
}

/// The notification sounds, through the current call or on the chosen output device.
fn sounds(
    settings: &Arc<Mutex<Settings>>,
    current: &Current,
    audio: &Arc<dyn AudioDevices>,
) -> Sounds {
    let (current, audio) = (current.clone(), audio.clone());
    let (switches, chosen) = (settings.clone(), settings.clone());
    Sounds::new(
        move || lock(&switches).sounds,
        Output {
            call: Box::new(move |samples, gain| {
                let shared = lock(&current).as_ref().map(|(shared, _)| shared.clone());
                shared.is_some_and(|shared| {
                    let pipeline = lock(&shared.pipeline);
                    pipeline.as_ref().map(|p| p.play(samples, gain)).is_some()
                })
            }),
            device: Box::new(move || {
                let settings = lock(&chosen).audio.clone();
                audio.open_playback(&settings)
            }),
        },
    )
}

/// One of the account's devices.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceView {
    pub device_id: u64,
    pub name: String,
    pub created_at_ms: i64,
    /// 0 = active.
    pub revoked_at_ms: i64,
    /// This device.
    pub current: bool,
}

/// How the account's chat is protected, and what this device can do about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatPasswordView {
    pub status: ChatPasswordStatus,
    /// Changing the password on this device takes the current one (or the 24 words).
    pub needs_current: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ChatPasswordStatus {
    Set,
    /// Only the 24 words of an account created with 0.3.0-rc.1.
    PhraseOnly,
    /// The server is too old to keep a chat password.
    Unsupported,
}

/// An identity change waiting for the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IdentityChangeView {
    pub user_id: u64,
    pub name: String,
}

/// Name of the store key of an account in the token store.
fn store_key_name(account: &str) -> String {
    format!("store-key/{account}")
}

impl Core {
    /// The chat's options for an account, with its store key from the system's credential
    /// store; a new key starts a new store (the old one cannot be read without its key).
    fn chat_options(&self, account: &str) -> Option<ChatOptions> {
        let dir = self.chat_dir.as_ref()?;
        let store_path = dir.join(crate::chat::store_file_name(account));
        let name = store_key_name(account);
        let saved = self
            .tokens
            .get(&name)
            .and_then(|key| <[u8; 32]>::try_from(key.as_slice()).ok());
        let store_key = match saved {
            Some(key) => zeroize::Zeroizing::new(key),
            None => {
                let mut key = zeroize::Zeroizing::new([0u8; 32]);
                if let Err(error) = getrandom::fill(key.as_mut_slice()) {
                    warn!(%error, "no randomness for the store key: chat disabled");
                    return None;
                }
                if let Err(error) = std::fs::create_dir_all(dir) {
                    warn!(%error, "cannot create the chat folder: chat disabled");
                    return None;
                }
                for suffix in ["", "-wal", "-shm"] {
                    let mut old = store_path.clone().into_os_string();
                    old.push(suffix);
                    let _ = std::fs::remove_file(old);
                }
                self.tokens.set(&name, key.as_slice());
                key
            }
        };
        Some(ChatOptions {
            store_path,
            store_key,
            device_name: device_name(),
            upload_pacer: lock(&self.pacer).clone(),
        })
    }

    async fn client(&self) -> Result<Arc<Client>, CommandError> {
        let live = self.live.lock().await;
        Ok(live
            .as_ref()
            .ok_or(CommandError::NotConnected)?
            .client
            .clone())
    }

    /// The chat's state, for a window that loads after the events.
    pub fn chat_summary(&self) -> ChatSummary {
        self.chat.summary()
    }

    /// Creates the account's identity on its first device, under the chat password.
    pub async fn create_identity(&self, password: &str) -> Result<(), CommandError> {
        Ok(self.client().await?.create_identity(password).await?)
    }

    /// Unlocks the chat on this device with the chat password.
    pub async fn unlock_identity(&self, password: &str) -> Result<(), CommandError> {
        Ok(self.client().await?.unlock_identity(password).await?)
    }

    /// With the 24 words of an older account: unlocks this device if it needs it, and sets
    /// the chat password (empty: none, for a server that cannot keep one).
    pub async fn recover_identity(&self, words: &str, password: &str) -> Result<(), CommandError> {
        let phrase = RecoveryPhrase::parse(words.trim())
            .map_err(|_| CommandError::Invalid("not a valid 24-word recovery phrase".to_owned()))?;
        let password = (!password.is_empty()).then_some(password);
        Ok(self
            .client()
            .await?
            .recover_identity(&phrase, password)
            .await?)
    }

    /// Replaces the chat password; nothing else changes. `current` may be empty where
    /// [`ChatPasswordView::needs_current`] is false.
    pub async fn change_chat_password(&self, current: &str, new: &str) -> Result<(), CommandError> {
        let current = (!current.is_empty()).then_some(current);
        Ok(self
            .client()
            .await?
            .change_chat_password(current, new)
            .await?)
    }

    /// How the account's chat is protected.
    pub async fn chat_password(&self) -> Result<ChatPasswordView, CommandError> {
        let client = self.client().await?;
        Ok(ChatPasswordView {
            status: match client.chat_password().await? {
                PasswordStatus::Set => ChatPasswordStatus::Set,
                PasswordStatus::PhraseOnly => ChatPasswordStatus::PhraseOnly,
                PasswordStatus::Unsupported => ChatPasswordStatus::Unsupported,
            },
            needs_current: !client.keeps_account_secret().await?,
        })
    }

    /// Replaces a lost identity, under a new chat password: the account's other devices are
    /// revoked, the history sealed for the old identity is lost, and the others see a warning.
    pub async fn reset_identity(&self, password: &str) -> Result<(), CommandError> {
        Ok(self.client().await?.reset_identity(password).await?)
    }

    /// The account's devices.
    pub async fn account_devices(&self) -> Result<Vec<DeviceView>, CommandError> {
        let devices = self.client().await?.devices().await?;
        Ok(devices
            .into_iter()
            .map(|d| DeviceView {
                device_id: d.device_id,
                name: d.name,
                created_at_ms: d.created_at_ms,
                revoked_at_ms: d.revoked_at_ms,
                current: d.current,
            })
            .collect())
    }

    /// Revokes one of the account's devices: it leaves every channel's group.
    pub async fn revoke_device(&self, device_id: u64) -> Result<(), CommandError> {
        Ok(self.client().await?.revoke_device(device_id).await?)
    }

    /// The safety code of an account, to compare with that person.
    pub async fn safety_code(&self, user_id: u64) -> Result<Option<String>, CommandError> {
        Ok(self.client().await?.safety_code(user_id).await?)
    }

    /// Identity changes the user has not accepted yet.
    pub async fn pending_identity_changes(&self) -> Result<Vec<IdentityChangeView>, CommandError> {
        let pending = self.client().await?.pending_identity_changes().await?;
        Ok(pending
            .into_iter()
            .map(|user_id| IdentityChangeView {
                user_id,
                name: self.chat.name_of(user_id),
            })
            .collect())
    }

    /// Accepts an account's new identity key: sending resumes where it is.
    pub async fn accept_identity_change(&self, user_id: u64) -> Result<(), CommandError> {
        Ok(self.client().await?.accept_identity_change(user_id).await?)
    }

    /// Keeps a file to attach to the next message; returns its id.
    pub fn attach_file(&self, name: String, bytes: Vec<u8>) -> Result<u64, CommandError> {
        self.chat.attach(name, bytes)
    }

    /// Drops a file attached with [`Core::attach_file`] that will not be sent.
    pub fn discard_attachment(&self, id: u64) {
        self.chat.discard(id);
    }

    /// Sends a message, uploading its attachments first with progress reports
    /// ([`UiEvent::Upload`]); the channel's draft is erased once sent.
    pub async fn send_message(&self, request: SendRequest) -> Result<u64, CommandError> {
        let client = self.client().await?;
        let files = self.chat.take(&request.attachments)?;
        let with_files = !files.is_empty();
        let channel_id = request.channel_id;
        let send_id = request.send_id;
        let draft = Draft {
            text: request.text,
            reply_to: request.reply_to,
            mentions: request.mentions,
            files,
        };
        let progress = Progress::default();
        let mut task = tokio::spawn({
            let client = client.clone();
            let progress = progress.clone();
            async move {
                client
                    .send_message_with_progress(channel_id, draft, progress)
                    .await
            }
        });
        self.chat.track_send(send_id, task.abort_handle());
        let report = |emit: &Emit| {
            if with_files {
                emit(UiEvent::Upload {
                    send_id,
                    sent: progress.sent(),
                    total: progress.total(),
                });
            }
        };
        let joined = loop {
            tokio::select! {
                joined = &mut task => break joined,
                () = tokio::time::sleep(std::time::Duration::from_millis(200)) => report(&self.emit),
            }
        };
        self.chat.untrack_send(send_id);
        let id = match joined {
            Ok(result) => result?,
            Err(error) if error.is_cancelled() => return Err(CommandError::Cancelled),
            Err(error) => return Err(CommandError::Failed(error.to_string())),
        };
        report(&self.emit);
        if let Err(error) = client.set_local_value(&draft_name(channel_id), None).await {
            info!(%error, "cannot erase the draft");
        }
        Ok(id)
    }

    /// Stops a send while its attachments upload; nothing is sent.
    pub fn cancel_send(&self, send_id: u64) {
        self.chat.cancel_send(send_id);
    }

    pub async fn edit_message(&self, message_id: u64, text: String) -> Result<(), CommandError> {
        Ok(self.client().await?.edit_message(message_id, text).await?)
    }

    pub async fn delete_message(&self, message_id: u64) -> Result<(), CommandError> {
        Ok(self.client().await?.delete_message(message_id).await?)
    }

    /// Messages before `before` (0: the latest), oldest first.
    pub async fn history(&self, channel_id: u64, before: u64) -> Result<HistoryPage, CommandError> {
        let client = self.client().await?;
        let page = client.load_history(channel_id, before).await?;
        let authors: Vec<u64> = page.items.iter().map(|item| item.author_id).collect();
        look_up(&client, &self.chat, &authors).await;
        Ok(HistoryPage {
            profiles: self.chat.profiles.of(&authors),
            items: page.items.iter().map(|item| self.chat.view(item)).collect(),
            has_more: page.has_more,
        })
    }

    /// Who can be mentioned in a channel: the accounts that may see it, connected or not.
    pub async fn channel_members(&self, channel_id: u64) -> Result<Vec<ProfileView>, CommandError> {
        let client = self.client().await?;
        let found = client.channel_members(channel_id).await?;
        learn(&client, &self.chat, &found).await;
        Ok(found.iter().map(ProfileView::from).collect())
    }

    /// Makes a profile picture of a file, to be shown (`avatar/<name>`) and then sent with
    /// [`Core::set_profile`]; returns its name.
    pub fn crop_avatar(&self, bytes: &[u8], crop: Crop) -> Result<String, CommandError> {
        self.chat.profiles.crop(bytes, crop)
    }

    /// Changes the user's own personal message and picture.
    pub async fn set_profile(&self, request: ProfileRequest) -> Result<(), CommandError> {
        let client = self.client().await?;
        let change = self.chat.profiles.change(request)?;
        match client.set_profile(change).await {
            Err(ClientError::Server {
                code: pb::ErrorCode::RateLimited,
                ..
            }) => Err(CommandError::Failed(
                "too many changes in a minute: wait a little and try again".to_owned(),
            )),
            Err(ClientError::Server {
                code: pb::ErrorCode::BadRequest,
                message,
            }) => Err(CommandError::Invalid(message)),
            other => Ok(other?),
        }
    }

    /// A profile picture for the webview: from the memory, or from the server once.
    pub async fn avatar(&self, hash: AvatarHash) -> Result<Arc<Vec<u8>>, CommandError> {
        self.chat
            .profiles
            .avatar(hash, || async {
                let client = self.client().await.map_err(|_| ClientError::NotConnected)?;
                client.avatar(hash).await
            })
            .await
    }

    /// The channel was read up to its latest message.
    pub async fn mark_read(&self, channel_id: u64) -> Result<(), CommandError> {
        let seq = self.chat.last_seq(channel_id);
        if seq == 0 {
            return Ok(());
        }
        Ok(self.client().await?.mark_read(channel_id, seq).await?)
    }

    /// The composer changed: tells the others, at most every 3 s (decision D17).
    pub async fn typing(&self, channel_id: u64) -> Result<(), CommandError> {
        if !self.chat.may_type(channel_id, std::time::Instant::now()) {
            return Ok(());
        }
        Ok(self.client().await?.typing(channel_id).await?)
    }

    pub async fn draft(&self, channel_id: u64) -> Result<Option<DraftView>, CommandError> {
        let value = self
            .client()
            .await?
            .local_value(&draft_name(channel_id))
            .await?;
        Ok(value.and_then(|json| serde_json::from_slice(&json).ok()))
    }

    /// Keeps the composer of a channel, or erases it with `None` or an empty draft.
    pub async fn save_draft(
        &self,
        channel_id: u64,
        draft: Option<DraftView>,
    ) -> Result<(), CommandError> {
        let draft = draft.filter(|d| !d.text.is_empty() || d.reply_to != 0);
        let value = match draft {
            Some(draft) => {
                Some(serde_json::to_vec(&draft).map_err(|e| CommandError::Failed(e.to_string()))?)
            }
            None => None,
        };
        Ok(self
            .client()
            .await?
            .set_local_value(&draft_name(channel_id), value)
            .await?)
    }

    /// A picture of a message for the `vocal-media` protocol.
    pub async fn media(
        &self,
        message_id: u64,
        index: usize,
        kind: MediaKind,
    ) -> Result<Media, CommandError> {
        let client = self.client().await?;
        self.chat.media(&client, message_id, index, kind).await
    }

    /// Downloads an attachment into `dir` under its name made safe; returns where.
    pub async fn save_attachment(
        &self,
        message_id: u64,
        index: usize,
        dir: &std::path::Path,
    ) -> Result<std::path::PathBuf, CommandError> {
        let attachment = self
            .chat
            .attachment(message_id, index)
            .ok_or_else(|| CommandError::Invalid("unknown attachment".to_owned()))?;
        let file = self.client().await?.download_file(&attachment).await?;
        let dir = dir.to_owned();
        tokio::task::spawn_blocking(move || {
            crate::chat::save_new_file(&dir, &attachment.name, &file.bytes)
        })
        .await
        .map_err(|e| CommandError::Failed(e.to_string()))?
        .map_err(|e| CommandError::Failed(format!("cannot save the file: {e}")))
    }

    /// The channel whose chat is open, for notifications.
    pub fn set_open_chat(&self, channel_id: Option<u64>) {
        self.chat.set_open_chat(channel_id);
    }

    /// The window gained or lost the focus. Just after a notification, gaining it opens that
    /// notification's channel ([`UiEvent::OpenChat`]).
    pub fn window_focus(&self, focused: bool) {
        if let Some(channel_id) = self.chat.window_focus(focused) {
            (self.emit)(UiEvent::OpenChat { channel_id });
        }
    }
}

fn globals(settings: &Settings) -> Globals {
    settings
        .shortcuts
        .global(settings.transmit == Transmit::PushToTalk)
}

/// The server's refusal of a channel change, in words for the user.
fn channel_change(result: Result<(), ClientError>) -> Result<(), CommandError> {
    result.map_err(|error| match error {
        ClientError::Server { code, message } => match code {
            pb::ErrorCode::Forbidden => {
                CommandError::Failed("you are not allowed to change channels".to_owned())
            }
            pb::ErrorCode::NotFound => {
                CommandError::Failed("this channel no longer exists".to_owned())
            }
            pb::ErrorCode::BadRequest => CommandError::Invalid(message),
            code => ClientError::Server { code, message }.into(),
        },
        other => other.into(),
    })
}

fn stop_pipeline(shared: &LiveShared) {
    lock(&shared.joined).take();
    lock(&shared.voice).take();
    if let Some(pipeline) = lock(&shared.pipeline).take() {
        pipeline.stop();
    }
}

/// The device name shown in the account's sessions.
fn device_name() -> String {
    format!("vocal desktop ({})", std::env::consts::OS)
}

fn notify_prefs(settings: &Settings) -> NotifyPrefs {
    NotifyPrefs {
        on: settings.notify_on,
        show_text: settings.notification_text,
    }
}

/// What the event task needs.
struct Forward {
    shared: Arc<LiveShared>,
    chat: Arc<ChatShared>,
    emit: Emit,
    tokens: Arc<dyn TokenStore>,
    key: String,
    client: Weak<Client>,
    on_tray: TrayHook,
    sounds: Arc<Sounds>,
    chat_on: bool,
}

impl Forward {
    /// Learns names from members, and keeps them for authors who go offline.
    async fn learn(&self, members: &[pb::VoiceState]) {
        if !self.chat.learn(members) {
            return;
        }
        if let (Some(client), Some(json)) = (self.client.upgrade(), self.chat.people_json())
            && let Err(error) = client.set_local_value(PEOPLE, Some(json)).await
        {
            info!(%error, "cannot keep the names of people");
        }
    }

    async fn remember_people(&self) {
        let Some(client) = self.client.upgrade() else {
            return;
        };
        if let Ok(Some(json)) = client.local_value(PEOPLE).await
            && let Ok(saved) =
                serde_json::from_slice::<std::collections::HashMap<u64, Person>>(&json)
        {
            self.chat.remember(saved);
        }
    }

    fn channel_name(&self, channel_id: u64) -> String {
        lock(&self.shared.channels)
            .iter()
            .find(|c| c.id == channel_id)
            .map(|c| c.name.clone())
            .unwrap_or_default()
    }
}

/// Asks the server about the accounts of `user_ids` that are not known yet; returns what it
/// told. Nothing to show for a failure: the names learned earlier, or the initials, stay.
async fn look_up(client: &Client, chat: &ChatShared, user_ids: &[u64]) -> Vec<ProfileView> {
    let missing = chat.profiles.missing(user_ids);
    if missing.is_empty() {
        return Vec::new();
    }
    let found = match client.profiles(&missing).await {
        Ok(found) => found,
        Err(error) => {
            debug!(%error, "no profiles");
            return Vec::new();
        }
    };
    chat.profiles.answered(&missing);
    learn(client, chat, &found).await;
    found.iter().map(ProfileView::from).collect()
}

/// Learns the profiles the server gave, and keeps the names for the next start.
async fn learn(client: &Client, chat: &ChatShared, found: &[pb::Profile]) {
    if chat.learn_profiles(found)
        && let Some(json) = chat.people_json()
        && let Err(error) = client.set_local_value(PEOPLE, Some(json)).await
    {
        info!(%error, "cannot keep the names of people");
    }
}

/// Looks up the authors of new messages who are not connected, outside the event task: the
/// server's answer comes through the connection that fills it. Ends with the event task.
async fn look_up_authors(
    mut authors: mpsc::UnboundedReceiver<u64>,
    client: Weak<Client>,
    chat: Arc<ChatShared>,
    emit: Emit,
) {
    let mut batch = Vec::new();
    while authors.recv_many(&mut batch, 100).await > 0 {
        let Some(client) = client.upgrade() else {
            return;
        };
        let profiles = look_up(&client, &chat, &batch).await;
        drop(client);
        batch.clear();
        if !profiles.is_empty() {
            emit(UiEvent::Profiles { profiles });
        }
    }
}

/// The bitrate of the channel this session is in, if it changed during the call.
fn follow_bitrate(shared: &LiveShared, session_id: Option<u32>, state: &pb::ServerState) {
    let here = state
        .members
        .iter()
        .find(|m| Some(m.session_id) == session_id)
        .map_or(0, |m| m.channel_id);
    if let Some(channel) = state.channels.iter().find(|c| c.id == here)
        && let Some(pipeline) = lock(&shared.pipeline).as_ref()
    {
        pipeline.set_bitrate(channel.bitrate_kbps);
    }
}

/// Gives voice to the pipeline and turns the rest into interface events.
async fn forward(mut events: mpsc::Receiver<ClientEvent>, f: Forward) {
    let session_id = || f.client.upgrade().and_then(|c| c.session_id());
    let may = |permission: u32| {
        f.client
            .upgrade()
            .and_then(|c| c.global_permissions())
            .is_some_and(|p| p & permission != 0)
    };
    let mut remembered = false;
    let mut new_connection = true;
    let (authors, wanted) = mpsc::unbounded_channel();
    tokio::spawn(look_up_authors(
        wanted,
        f.client.clone(),
        f.chat.clone(),
        f.emit.clone(),
    ));
    while let Some(event) = events.recv().await {
        if let Some(voice) = lock(&f.shared.voice).as_ref() {
            voice.observe(&event);
        }
        let ui = match event {
            ClientEvent::Voice { .. } => continue,
            ClientEvent::State(state) => {
                *lock(&f.shared.channels) = state.channels.clone();
                let joined = *lock(&f.shared.joined);
                if joined.is_some_and(|id| state.channels.iter().all(|c| c.id != id)) {
                    // The voice channel was deleted, or hidden from the user.
                    stop_pipeline(&f.shared);
                }
                follow_bitrate(&f.shared, session_id(), &state);
                if let Some(user_id) = f.client.upgrade().and_then(|c| c.user_id()) {
                    f.chat.set_user(user_id);
                }
                if new_connection {
                    f.chat.profiles.reconnected();
                }
                for member in &state.members {
                    f.chat.profiles.learn(member.into());
                }
                let chat_on = f.chat_on;
                if chat_on && !remembered {
                    remembered = true;
                    f.remember_people().await;
                }
                if chat_on {
                    f.learn(&state.members).await;
                }
                (f.emit)(UiEvent::State {
                    session_id: session_id(),
                    can_invite: may(perm::MANAGE_USERS),
                    can_kick: may(perm::KICK_MOVE),
                    can_manage_channels: may(perm::MANAGE_CHANNELS),
                    new_connection,
                    channels: state.channels.iter().map(ChannelView::from).collect(),
                    members: state.members.iter().map(MemberView::from).collect(),
                });
                if !std::mem::take(&mut new_connection) {
                    // Only channels or permissions changed: the chat goes on.
                    continue;
                }
                let status = if chat_on {
                    ChatStatus::Waiting
                } else {
                    ChatStatus::Off
                };
                f.chat.set_status(status);
                UiEvent::Chat { status }
            }
            ClientEvent::TokenIssued(token) => {
                f.tokens.set(&f.key, &token);
                continue;
            }
            ClientEvent::Member(member) => {
                if member.connected {
                    f.chat.profiles.learn((&member).into());
                }
                if member.connected && f.chat_on {
                    f.learn(std::slice::from_ref(&member)).await;
                }
                UiEvent::Member {
                    member: MemberView::from(&member),
                }
            }
            ClientEvent::Speaking { session_id, active } => {
                UiEvent::Speaking { session_id, active }
            }
            ClientEvent::LocalActivity {
                speaking,
                sending,
                level_db,
            } => UiEvent::LocalActivity {
                speaking,
                sending,
                level_db,
            },
            ClientEvent::Reconnecting => {
                new_connection = true;
                f.chat.set_status(ChatStatus::Waiting);
                UiEvent::Reconnecting
            }
            ClientEvent::Reconnected => UiEvent::Reconnected {
                session_id: session_id(),
            },
            ClientEvent::Kicked { by } => {
                // Unless the user has joined again since.
                let rejoined = f.client.upgrade().and_then(|c| c.current_channel());
                if rejoined.is_none() {
                    stop_pipeline(&f.shared);
                }
                UiEvent::Kicked { by }
            }
            ClientEvent::Disconnected(error) => {
                if matches!(error, ClientError::AuthFailed(_)) {
                    f.tokens.delete(&f.key);
                }
                stop_pipeline(&f.shared);
                UiEvent::Disconnected {
                    reason: error.to_string(),
                }
            }
            ClientEvent::Chat(item) => {
                if !f.chat.profiles.missing(&[item.author_id]).is_empty() {
                    let _ = authors.send(item.author_id);
                }
                let message = f.chat.view(&item);
                let channel_name = f.channel_name(message.channel_id);
                let notified = f.chat.notify(&message, &channel_name);
                if notified.dot {
                    call(&f.on_tray);
                }
                if notified.sound {
                    f.sounds.play(Sound::Mention);
                }
                UiEvent::Message { message }
            }
            ClientEvent::ChatDeleted {
                channel_id,
                message_id,
            } => {
                f.chat.forget(message_id);
                UiEvent::MessageDeleted {
                    channel_id,
                    message_id,
                }
            }
            ClientEvent::Unread {
                channel_id,
                count,
                mentions,
            } => {
                f.chat.set_unread(channel_id, count, mentions);
                UiEvent::Unread {
                    channel_id,
                    count,
                    mentions,
                }
            }
            ClientEvent::Typing {
                channel_id,
                user_id,
            } => UiEvent::Typing {
                channel_id,
                user_id,
                name: f.chat.name_of(user_id),
            },
            ClientEvent::IdentityNeeded(status) => {
                let status = match status {
                    IdentityStatus::NeedsSetup => ChatStatus::NeedsSetup,
                    IdentityStatus::NeedsRecovery => ChatStatus::NeedsRecovery,
                    IdentityStatus::Ready => ChatStatus::Ready,
                    IdentityStatus::Unknown => ChatStatus::Waiting,
                };
                f.chat.set_status(status);
                UiEvent::Chat { status }
            }
            ClientEvent::ChatReady => {
                f.chat.caught_up();
                UiEvent::Chat {
                    status: ChatStatus::Ready,
                }
            }
            ClientEvent::Membership { channel_id, change } => {
                let (sender, joined) = match change {
                    MembershipChange::Joined(sender) => (sender, true),
                    MembershipChange::Removed(sender) => (sender, false),
                };
                UiEvent::Membership {
                    channel_id,
                    user_id: sender.user_id,
                    name: f.chat.name_of(sender.user_id),
                    joined,
                }
            }
            ClientEvent::IdentityChanged { user_id } => UiEvent::IdentityChanged {
                user_id,
                name: f.chat.name_of(user_id),
            },
        };
        (f.emit)(ui);
    }
}
