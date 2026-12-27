//! The glass of the window's frame (phase 3.5, decision D2): the desktop blurred by Windows
//! behind a translucent frame where Windows does it well, a drawn glass elsewhere.
//!
//! The window is always created transparent, because that cannot change later: with the drawn
//! glass, the page paints an opaque background itself.

use serde::Serialize;
use tauri::window::{Effect, EffectsBuilder};
use tauri::{AppHandle, Emitter, Manager, Runtime};

use crate::settings::Settings;

/// Event sent to the interface when the mode changes; its payload is the [`GlassMode`].
pub const EVENT: &str = "vocal:glass";

/// Windows 11 22H2: the first build with the documented system backdrop. Windows 10 blurs too,
/// but moving and resizing such a window is slow there.
const FIRST_BUILD: u32 = 22621;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum GlassMode {
    /// The desktop shows, blurred, through the frame.
    Desktop,
    /// The frame is opaque and its reflections are drawn.
    Drawn,
}

/// `windows_build`: `None` on other systems.
pub fn mode(windows_build: Option<u32>, settings: &Settings) -> GlassMode {
    let high_contrast = settings.theme.get("base").and_then(|b| b.as_str()) == Some("highContrast");
    if settings.glass_transparency
        && !high_contrast
        && windows_build.is_some_and(|build| build >= FIRST_BUILD)
    {
        GlassMode::Desktop
    } else {
        GlassMode::Drawn
    }
}

/// The mode for this computer.
pub fn current(settings: &Settings) -> GlassMode {
    mode(windows_build(), settings)
}

#[cfg(windows)]
fn windows_build() -> Option<u32> {
    Some(windows_version::OsVersion::current().build)
}

#[cfg(not(windows))]
fn windows_build() -> Option<u32> {
    None
}

/// Turns the system's blur on or off for the main window and tells the interface.
pub fn apply<R: Runtime>(app: &AppHandle<R>, mode: GlassMode) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let effects =
        (mode == GlassMode::Desktop).then(|| EffectsBuilder::new().effect(Effect::Acrylic).build());
    if let Err(error) = window.set_effects(effects) {
        tracing::info!(%error, "cannot change the window's glass");
    }
    let _ = app.emit(EVENT, mode);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glass_mode_follows_the_system() {
        let settings = Settings::default();
        for (build, expected) in [
            (None, GlassMode::Drawn),
            (Some(19045), GlassMode::Drawn),
            (Some(22000), GlassMode::Drawn),
            (Some(22621), GlassMode::Desktop),
            (Some(26100), GlassMode::Desktop),
        ] {
            assert_eq!(mode(build, &settings), expected, "{build:?}");
        }
    }

    #[test]
    fn glass_mode_follows_the_setting_and_the_theme() {
        let off = Settings {
            glass_transparency: false,
            ..Settings::default()
        };
        assert_eq!(mode(Some(26100), &off), GlassMode::Drawn);
        let theme = |base: &str| Settings {
            theme: serde_json::json!({ "base": base }),
            ..Settings::default()
        };
        assert_eq!(mode(Some(26100), &theme("highContrast")), GlassMode::Drawn);
        assert_eq!(mode(Some(26100), &theme("light")), GlassMode::Desktop);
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
