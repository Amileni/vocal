//! Application settings, kept in `settings.json` in the application data folder
//! (`%APPDATA%\io.github.amileni.vocal` on Windows, decision D6). Never a password or a token.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tracing::warn;
use vocal_audio::{Backend, DeviceOptions, ProcessingSettings};
use vocal_client_core::{MAX_USER_VOLUME, TransmitMode};

use crate::glass::{Behind, MAX_BLUR};
use crate::shortcuts::Shortcuts;
use crate::sounds::SoundSettings;

/// File name inside the application data folder.
pub const FILE_NAME: &str = "settings.json";

/// Largest theme kept, as JSON (the interface refuses larger theme files too).
pub const MAX_THEME_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Transmit {
    PushToTalk,
    #[default]
    VoiceActivity,
    Continuous,
}

/// What the window's close button does (decision D19).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CloseButton {
    /// Hide the window; vocal keeps running in the notification area.
    #[default]
    KeepRunning,
    Quit,
}

/// Which chat messages show a Windows notification (decision D18).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NotifyOn {
    #[default]
    Mentions,
    All,
    Nothing,
}

/// When animated GIFs play in the chat (decision D15).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PlayGifs {
    Always,
    OnHover,
}

impl From<Transmit> for TransmitMode {
    fn from(t: Transmit) -> Self {
        match t {
            Transmit::PushToTalk => TransmitMode::PushToTalk,
            Transmit::VoiceActivity => TransmitMode::VoiceActivity,
            Transmit::Continuous => TransmitMode::Continuous,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AudioApi {
    /// WASAPI, falling back to `cpal` if a device cannot be opened.
    #[default]
    Wasapi,
    Cpal,
}

/// Devices and how they are opened.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AudioSettings {
    pub api: AudioApi,
    pub exclusive: bool,
    /// `None`: the system default.
    pub input_device: Option<String>,
    pub output_device: Option<String>,
}

impl AudioSettings {
    pub fn device_options(&self) -> DeviceOptions {
        DeviceOptions {
            backend: match self.api {
                AudioApi::Wasapi => Backend::Wasapi,
                AudioApi::Cpal => Backend::Cpal,
            },
            exclusive: self.exclusive,
            input_device: self.input_device.clone(),
            output_device: self.output_device.clone(),
        }
    }
}

/// The processing switches; the voice activity threshold lives in [`Settings`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Processing {
    /// The single "all off" switch.
    pub enabled: bool,
    pub noise_suppression: bool,
    pub gain_control: bool,
    pub echo_cancellation: bool,
}

impl Default for Processing {
    fn default() -> Self {
        Self {
            enabled: true,
            noise_suppression: true,
            gain_control: true,
            // Only for loudspeakers: without echo it still cuts into the voice.
            echo_cancellation: false,
        }
    }
}

/// Local volume of one person.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PersonVolume {
    /// 0 to 2 (200 %).
    pub volume: f32,
    /// Muted locally; the volume is kept for when the mute is lifted.
    pub muted: bool,
}

impl Default for PersonVolume {
    fn default() -> Self {
        Self {
            volume: 1.0,
            muted: false,
        }
    }
}

impl PersonVolume {
    /// The gain given to the pipeline.
    pub fn gain(&self) -> f32 {
        if self.muted { 0.0 } else { self.volume }
    }

    fn clamped(self) -> Self {
        let volume = if self.volume.is_nan() {
            1.0
        } else {
            self.volume.clamp(0.0, MAX_USER_VOLUME)
        };
        Self { volume, ..self }
    }
}

/// Raised when saved settings must be adapted ([`Settings::load`]).
const SETTINGS_VERSION: u32 = 2;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    /// Version of the defaults this file was written with ([`SETTINGS_VERSION`]); 0 in files
    /// from before the field existed.
    #[serde(default)]
    pub settings_version: u32,
    /// Last sign-in, to fill the form (never the password).
    pub server: String,
    pub username: String,
    pub fingerprint: String,
    pub transmit: Transmit,
    pub shortcuts: Shortcuts,
    /// Voice activity threshold, in dBFS.
    pub vad_threshold_db: f32,
    pub processing: Processing,
    pub audio: AudioSettings,
    /// Per server (`host:port`), then per user id.
    pub volumes: BTreeMap<String, BTreeMap<u64, PersonVolume>>,
    pub close_button: CloseButton,
    /// Start hidden, signed in with the saved token, when Windows starts (off by default).
    pub start_with_windows: bool,
    /// The notice "vocal is still running" was shown once already.
    pub background_notice_shown: bool,
    pub notify_on: NotifyOn,
    /// The message text goes into notifications (off by default, decision D18).
    pub notification_text: bool,
    /// `None`: always, or on hover when the system asks for reduced motion (the interface
    /// decides, since only it knows that preference).
    pub play_gifs: Option<PlayGifs>,
    /// Notification sounds ([`crate::sounds`]).
    pub sounds: SoundSettings,
    /// Pace of every upload, in MiB/s; 0 = no limit (decision D9).
    pub max_upload_mib_per_s: u64,
    /// The window's frame is translucent ([`crate::glass`]).
    pub glass_transparency: bool,
    /// What shows through the frame.
    pub glass_behind: Behind,
    /// Blur of the wallpaper seen through the frame, 0 to [`MAX_BLUR`].
    pub glass_blur: u8,
    /// Controls and dialogs change with a short transition.
    pub short_transitions: bool,
    /// Interface theme (decision D16), as the interface saved it. The interface checks it
    /// when loaded, like an imported theme file; `null`: the default theme.
    #[serde(skip_serializing_if = "Value::is_null")]
    pub theme: Value,
    /// Keys this version does not know (written by a newer one): kept as they are.
    #[serde(flatten)]
    pub unknown: Map<String, Value>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            settings_version: SETTINGS_VERSION,
            server: String::new(),
            username: String::new(),
            fingerprint: String::new(),
            transmit: Transmit::default(),
            shortcuts: Shortcuts::default(),
            vad_threshold_db: ProcessingSettings::default().vad_threshold_db,
            processing: Processing::default(),
            audio: AudioSettings::default(),
            volumes: BTreeMap::new(),
            close_button: CloseButton::default(),
            start_with_windows: false,
            background_notice_shown: false,
            notify_on: NotifyOn::default(),
            notification_text: false,
            play_gifs: None,
            sounds: SoundSettings::default(),
            max_upload_mib_per_s: 1,
            glass_transparency: true,
            glass_behind: Behind::Wallpaper,
            glass_blur: 20,
            short_transitions: true,
            theme: Value::Null,
            unknown: Map::new(),
        }
    }
}

impl Settings {
    /// Reads `path`. A missing file gives the defaults; an unreadable one is set aside as
    /// `settings.json.bad` and gives the defaults too.
    pub fn load(path: &Path) -> Settings {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Settings::default(),
            Err(error) => {
                warn!(%error, path = %path.display(), "cannot read the settings");
                return Settings::default();
            }
        };
        match serde_json::from_str::<Settings>(&text) {
            Ok(settings) => settings.migrated().sanitized(),
            Err(error) => {
                warn!(%error, path = %path.display(), "invalid settings, using the defaults");
                let _ = std::fs::rename(path, bad_path(path));
                Settings::default()
            }
        }
    }

    /// Writes `path` through a temporary file, so a crash never leaves half a file.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, path)
    }

    /// Applies the defaults that changed since the file was written.
    fn migrated(mut self) -> Settings {
        if self.settings_version < 1 {
            // Echo cancellation used to be on for everyone, so a saved `true` says nothing
            // about what the user wants.
            self.processing.echo_cancellation = false;
        }
        if self.settings_version < 2
            && let Some(key) = self.unknown.remove("pttKey")
        {
            // The only shortcut there was.
            self.shortcuts.push_to_talk = key.as_str().map(str::to_owned);
        }
        self.settings_version = self.settings_version.max(SETTINGS_VERSION);
        self
    }

    /// Values out of range are brought back into it.
    pub fn sanitized(mut self) -> Settings {
        if !self.vad_threshold_db.is_finite() {
            self.vad_threshold_db = ProcessingSettings::default().vad_threshold_db;
        }
        self.vad_threshold_db = self.vad_threshold_db.clamp(-90.0, 0.0);
        self.max_upload_mib_per_s = self.max_upload_mib_per_s.min(1000);
        self.glass_blur = self.glass_blur.min(MAX_BLUR);
        self.sounds.volume = self.sounds.volume.min(100);
        if serde_json::to_string(&self.theme).map_or(true, |t| t.len() > MAX_THEME_BYTES) {
            self.theme = Value::Null;
        }
        for people in self.volumes.values_mut() {
            for person in people.values_mut() {
                *person = person.clamped();
            }
        }
        self
    }

    pub fn processing_settings(&self) -> ProcessingSettings {
        ProcessingSettings {
            enabled: self.processing.enabled,
            noise_suppression: self.processing.noise_suppression,
            gain_control: self.processing.gain_control,
            echo_cancellation: self.processing.echo_cancellation,
            vad_threshold_db: self.vad_threshold_db,
        }
    }

    /// The volumes set for people on `server`.
    pub fn volumes_for(&self, server: &str) -> impl Iterator<Item = (u64, PersonVolume)> + '_ {
        self.volumes
            .get(server)
            .into_iter()
            .flat_map(|people| people.iter().map(|(id, v)| (*id, *v)))
    }

    /// Sets a person's volume on `server`; back to the default, the entry is removed.
    pub fn set_volume(&mut self, server: &str, user_id: u64, volume: PersonVolume) {
        let volume = volume.clamped();
        if volume == PersonVolume::default() {
            if let Some(people) = self.volumes.get_mut(server) {
                people.remove(&user_id);
                if people.is_empty() {
                    self.volumes.remove(server);
                }
            }
        } else {
            self.volumes
                .entry(server.to_owned())
                .or_default()
                .insert(user_id, volume);
        }
    }
}

fn bad_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".bad");
    PathBuf::from(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_gives_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load(&dir.path().join(FILE_NAME));
        assert_eq!(settings, Settings::default());
        assert_eq!(settings.transmit, Transmit::VoiceActivity);
        assert!(settings.processing.enabled);
    }

    #[test]
    fn background_settings_default_and_round_trip() {
        let defaults = Settings::default();
        assert_eq!(defaults.close_button, CloseButton::KeepRunning);
        assert!(!defaults.start_with_windows);
        assert!(!defaults.background_notice_shown);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        let settings = Settings {
            close_button: CloseButton::Quit,
            start_with_windows: true,
            background_notice_shown: true,
            ..Settings::default()
        };
        settings.save(&path).unwrap();
        assert_eq!(Settings::load(&path), settings);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"closeButton\": \"quit\""), "{text}");
        assert!(text.contains("\"startWithWindows\": true"), "{text}");
    }

    #[test]
    fn chat_settings_default_and_round_trip() {
        let defaults = Settings::default();
        assert_eq!(defaults.notify_on, NotifyOn::Mentions);
        assert!(!defaults.notification_text);
        assert_eq!(defaults.play_gifs, None);
        assert!(defaults.short_transitions);
        assert_eq!(defaults.max_upload_mib_per_s, 1);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        let settings = Settings {
            notify_on: NotifyOn::Nothing,
            notification_text: true,
            play_gifs: Some(PlayGifs::OnHover),
            ..Settings::default()
        };
        settings.save(&path).unwrap();
        assert_eq!(Settings::load(&path), settings);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"notifyOn\": \"nothing\""), "{text}");
        assert!(text.contains("\"playGifs\": \"onHover\""), "{text}");
        // An older file without these keys gets the defaults.
        std::fs::write(&path, "{}").unwrap();
        assert_eq!(Settings::load(&path).notify_on, NotifyOn::Mentions);
    }

    #[test]
    fn sound_settings_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        std::fs::write(
            &path,
            r#"{ "sounds": { "volume": 200, "mention": false } }"#,
        )
        .unwrap();
        let settings = Settings::load(&path);
        assert_eq!(settings.sounds.volume, 100);
        assert!(!settings.sounds.mention);
        assert!(settings.sounds.peer_joined, "others keep their default");
        settings.save(&path).unwrap();
        assert_eq!(Settings::load(&path), settings);
    }

    #[test]
    fn theme_is_kept_through_save_and_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        let theme = serde_json::json!({
            "format": "vocal-theme",
            "version": 1,
            "name": "Mine",
            "base": "light",
            "colors": { "accent": "#ff8800" }
        });
        let settings = Settings {
            theme: theme.clone(),
            ..Settings::default()
        };
        settings.save(&path).unwrap();
        let loaded = Settings::load(&path);
        assert_eq!(loaded.theme, theme);
        assert!(loaded.unknown.is_empty());
    }

    #[test]
    fn no_theme_is_not_written() {
        let text = serde_json::to_string(&Settings::default()).unwrap();
        assert!(!text.contains("theme"), "{text}");
    }

    #[test]
    fn oversized_theme_is_dropped() {
        let big = "x".repeat(MAX_THEME_BYTES + 1);
        let settings = Settings {
            theme: serde_json::json!({ "name": big }),
            ..Settings::default()
        }
        .sanitized();
        assert_eq!(settings.theme, Value::Null);
    }

    #[test]
    fn echo_cancellation_is_turned_off_once_in_older_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        std::fs::write(
            &path,
            r#"{ "processing": { "noiseSuppression": false, "echoCancellation": true } }"#,
        )
        .unwrap();
        let mut settings = Settings::load(&path);
        assert!(!settings.processing.echo_cancellation);
        assert!(!settings.processing.noise_suppression, "others are kept");
        // Turned on again by the user: it stays on.
        settings.processing.echo_cancellation = true;
        settings.save(&path).unwrap();
        assert!(Settings::load(&path).processing.echo_cancellation);
    }

    #[test]
    fn ptt_key_survives_the_update() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        for key in ["LControl", "Mouse4", "F13"] {
            std::fs::write(
                &path,
                format!(
                    r#"{{ "settingsVersion": 1, "transmit": "pushToTalk", "pttKey": "{key}",
                         "processing": {{ "echoCancellation": true }} }}"#
                ),
            )
            .unwrap();
            let settings = Settings::load(&path);
            assert_eq!(
                settings.shortcuts,
                Shortcuts {
                    push_to_talk: Some(key.to_owned()),
                    ..Shortcuts::default()
                }
            );
            assert_eq!(settings.shortcuts.mute, None);
            assert!(settings.processing.echo_cancellation, "set since version 1");
            assert!(settings.unknown.is_empty());
            settings.save(&path).unwrap();
            assert_eq!(Settings::load(&path), settings);
        }
        std::fs::write(&path, r#"{ "settingsVersion": 1, "pttKey": null }"#).unwrap();
        assert_eq!(Settings::load(&path).shortcuts, Shortcuts::default());
    }

    #[test]
    fn settings_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join(FILE_NAME);
        let mut settings = Settings {
            server: "vocal.example.org:4433".to_owned(),
            username: "alice".to_owned(),
            transmit: Transmit::PushToTalk,
            shortcuts: Shortcuts {
                push_to_talk: Some("Mouse4".to_owned()),
                next_channel: None,
                ..Shortcuts::default()
            },
            vad_threshold_db: -38.0,
            audio: AudioSettings {
                api: AudioApi::Cpal,
                exclusive: true,
                input_device: Some("Headset".to_owned()),
                output_device: None,
            },
            ..Settings::default()
        };
        settings.set_volume(
            "vocal.example.org:4433",
            7,
            PersonVolume {
                volume: 1.5,
                muted: true,
            },
        );
        settings.save(&path).unwrap();
        assert_eq!(Settings::load(&path), settings);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"pushToTalk\": \"Mouse4\""), "{text}");
        assert!(!dir.path().join("sub").join("settings.json.tmp").exists());
    }

    #[test]
    fn unknown_keys_are_kept_and_missing_keys_take_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        std::fs::write(
            &path,
            r#"{ "username": "bob", "layout": "compact", "processing": { "enabled": false, "glow": 1 } }"#,
        )
        .unwrap();
        let settings = Settings::load(&path);
        assert_eq!(settings.username, "bob");
        assert!(!settings.processing.enabled);
        assert!(
            settings.processing.noise_suppression,
            "missing key: default"
        );
        assert_eq!(settings.transmit, Transmit::VoiceActivity);
        assert_eq!(
            settings.unknown.get("layout"),
            Some(&Value::from("compact"))
        );
        settings.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"layout\": \"compact\""), "{text}");
    }

    #[test]
    fn invalid_file_is_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        std::fs::write(&path, "{ not json").unwrap();
        assert_eq!(Settings::load(&path), Settings::default());
        assert!(dir.path().join("settings.json.bad").exists());
        assert!(!path.exists());
    }

    #[test]
    fn values_are_brought_into_range() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        std::fs::write(
            &path,
            r#"{ "vadThresholdDb": 12, "volumes": { "s:1": { "3": { "volume": 9 } } } }"#,
        )
        .unwrap();
        let settings = Settings::load(&path);
        assert_eq!(settings.vad_threshold_db, 0.0);
        let (id, volume) = settings.volumes_for("s:1").next().unwrap();
        assert_eq!((id, volume.volume, volume.muted), (3, 2.0, false));
    }

    #[test]
    fn default_volume_removes_the_entry() {
        let mut settings = Settings::default();
        let louder = PersonVolume {
            volume: 1.2,
            muted: false,
        };
        settings.set_volume("s:1", 3, louder);
        assert_eq!(settings.volumes_for("s:1").count(), 1);
        assert_eq!(louder.gain(), 1.2);
        settings.set_volume("s:1", 3, PersonVolume::default());
        assert!(settings.volumes.is_empty());
        let muted = PersonVolume {
            volume: 1.2,
            muted: true,
        };
        assert_eq!(muted.gain(), 0.0);
    }
}
