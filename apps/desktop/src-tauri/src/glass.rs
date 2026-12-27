//! The glass of the window's frame (phase 3.5, decision D2): what is behind the window shows
//! through a translucent frame, or the frame is opaque and its glass is only drawn.
//!
//! The window is always created transparent, because that cannot change later: with an opaque
//! frame, the page paints the background itself. Nothing is asked from Windows' own effects,
//! which it replaces with a plain color when its transparency effects are off. A blur is thus
//! made by the page, from the desktop wallpaper ([`crate::wallpaper`]).

use serde::Serialize;
use tauri::{AppHandle, Emitter, Runtime};

use crate::settings::Settings;

/// Event sent to the interface when the glass changes; its payload is the [`Glass`].
pub const EVENT: &str = "vocal:glass";

/// Largest blur, in CSS pixels.
pub const MAX_BLUR: u8 = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Glass {
    /// The frame is translucent.
    pub transparent: bool,
    /// 0: what is behind the window shows as it is. Above: the wallpaper, blurred, does.
    pub blur: u8,
}

/// The glass to use; `windows`: the system is Windows.
pub fn glass(windows: bool, settings: &Settings) -> Glass {
    let high_contrast = settings.theme.get("base").and_then(|b| b.as_str()) == Some("highContrast");
    let transparent = windows && settings.glass_transparency && !high_contrast;
    Glass {
        transparent,
        blur: if transparent { settings.glass_blur } else { 0 },
    }
}

/// The glass on this computer.
pub fn current(settings: &Settings) -> Glass {
    glass(cfg!(windows), settings)
}

/// Tells the interface about the new glass, if it changed.
pub fn changed<R: Runtime>(app: &AppHandle<R>, before: &Settings, after: &Settings) {
    let glass = current(after);
    if glass != current(before) {
        let _ = app.emit(EVENT, glass);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_frame_is_transparent_by_default_on_windows_only() {
        let settings = Settings::default();
        assert!(glass(true, &settings).transparent);
        assert!(!glass(false, &settings).transparent);
    }

    #[test]
    fn glass_follows_the_settings_and_the_theme() {
        let blurred = Settings {
            glass_blur: 12,
            ..Settings::default()
        };
        assert_eq!(glass(true, &blurred).blur, 12);
        let opaque = Glass {
            transparent: false,
            blur: 0,
        };
        let off = Settings {
            glass_transparency: false,
            ..blurred.clone()
        };
        assert_eq!(glass(true, &off), opaque);
        let high_contrast = Settings {
            theme: serde_json::json!({ "base": "highContrast" }),
            ..blurred
        };
        assert_eq!(glass(true, &high_contrast), opaque);
    }

    #[test]
    fn the_window_can_be_transparent_and_draws_its_own_title_bar() {
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let window = &config["app"]["windows"][0];
        assert_eq!(window["transparent"], true);
        assert_eq!(window["decorations"], false);
    }
}
