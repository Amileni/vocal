//! The glass of the window's frame (phase 3.5, decision D2): what is behind the window shows
//! through a translucent frame, or the frame is opaque and its glass is only drawn.
//!
//! The window is always created transparent, because that cannot change later: with the drawn
//! glass, the page paints an opaque background itself.
//!
//! The blurs belong to Windows, which may replace them with a plain color (transparency effects
//! off, battery saver). [`GlassStyle::Clear`] asks Windows for nothing, so it does not depend on
//! that setting. The styles are all offered while they are compared on real computers (M-22).

use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use tauri::window::{Effect, EffectsBuilder};
use tauri::{AppHandle, Emitter, Manager, Runtime};

use crate::settings::Settings;

/// Event sent to the interface when the glass changes; its payload is the [`GlassStyle`].
pub const EVENT: &str = "vocal:glass";

/// Windows 11 22H2: the first build with the documented system backdrop. Windows 10 blurs too,
/// but moving and resizing such a window is slow there.
const FIRST_BLUR_BUILD: u32 = 22621;

/// The glass wanted in the settings, and the one in use.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GlassStyle {
    /// Seen through the frame as it is, without blur.
    #[default]
    Clear,
    /// Windows 11's own blurred material.
    Acrylic,
    /// The older blur of Windows.
    Blur,
    /// Opaque: the reflections are drawn, nothing shows through.
    Drawn,
}

/// The glass to use. `windows_build`: `None` on other systems.
pub fn style(windows_build: Option<u32>, settings: &Settings) -> GlassStyle {
    let high_contrast = settings.theme.get("base").and_then(|b| b.as_str()) == Some("highContrast");
    let Some(build) = windows_build.filter(|_| !high_contrast) else {
        return GlassStyle::Drawn;
    };
    match settings.glass {
        GlassStyle::Acrylic | GlassStyle::Blur if build < FIRST_BLUR_BUILD => GlassStyle::Clear,
        wanted => wanted,
    }
}

#[cfg(windows)]
fn windows_build() -> Option<u32> {
    Some(windows_version::OsVersion::current().build)
}

#[cfg(not(windows))]
fn windows_build() -> Option<u32> {
    None
}

/// The glass in use: opaque until one was applied.
pub struct Glass(Mutex<GlassStyle>);

impl Default for Glass {
    fn default() -> Self {
        Self(Mutex::new(GlassStyle::Drawn))
    }
}

impl Glass {
    pub fn current(&self) -> GlassStyle {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set(&self, style: GlassStyle) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = style;
    }
}

/// Gives the main window the glass of the settings, if it changed, and tells the interface.
pub fn apply<R: Runtime>(app: &AppHandle<R>, settings: &Settings) {
    let glass = app.state::<Glass>();
    let (before, mut wanted) = (glass.current(), style(windows_build(), settings));
    let Some(window) = app.get_webview_window("main").filter(|_| wanted != before) else {
        return;
    };
    let blurred = |style| match style {
        GlassStyle::Acrylic => Some(Effect::Acrylic),
        GlassStyle::Blur => Some(Effect::Blur),
        GlassStyle::Clear | GlassStyle::Drawn => None,
    };
    let mut result = Ok(());
    if blurred(before).is_some() {
        result = window.set_effects(None);
    }
    if let Some(effect) = blurred(wanted) {
        result =
            result.and_then(|()| window.set_effects(EffectsBuilder::new().effect(effect).build()));
    }
    if let Err(error) = result {
        tracing::info!(%error, "cannot change the window's glass");
        wanted = GlassStyle::Drawn;
    }
    glass.set(wanted);
    let _ = app.emit(EVENT, wanted);
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [GlassStyle; 4] = [
        GlassStyle::Clear,
        GlassStyle::Acrylic,
        GlassStyle::Blur,
        GlassStyle::Drawn,
    ];

    fn wanting(glass: GlassStyle) -> Settings {
        Settings {
            glass,
            ..Settings::default()
        }
    }

    #[test]
    fn glass_mode_follows_the_system() {
        for glass in ALL {
            assert_eq!(style(None, &wanting(glass)), GlassStyle::Drawn, "{glass:?}");
            assert_eq!(style(Some(22621), &wanting(glass)), glass);
            assert_eq!(style(Some(26100), &wanting(glass)), glass);
        }
        for old in [19045, 22000] {
            assert_eq!(
                style(Some(old), &wanting(GlassStyle::Acrylic)),
                GlassStyle::Clear
            );
            assert_eq!(
                style(Some(old), &wanting(GlassStyle::Blur)),
                GlassStyle::Clear
            );
            assert_eq!(
                style(Some(old), &wanting(GlassStyle::Drawn)),
                GlassStyle::Drawn
            );
        }
    }

    #[test]
    fn the_default_glass_is_transparent_on_every_windows() {
        for build in [19045, 22000, 22621, 26100] {
            assert_eq!(style(Some(build), &Settings::default()), GlassStyle::Clear);
        }
    }

    #[test]
    fn high_contrast_is_opaque() {
        for glass in ALL {
            let settings = Settings {
                theme: serde_json::json!({ "base": "highContrast" }),
                ..wanting(glass)
            };
            assert_eq!(
                style(Some(26100), &settings),
                GlassStyle::Drawn,
                "{glass:?}"
            );
        }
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
