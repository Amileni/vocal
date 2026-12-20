//! Running in the background (decision D19): what the close button does, the start from
//! Windows, and what a mention does while the window is hidden. Pure logic, tested without a
//! webview; `tray.rs` and `lib.rs` wire it to the window and the notification area.
//!
//! Everything here runs in Rust because WebView2 slows down or suspends the scripts of a
//! hidden window.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::settings::{CloseButton, Settings};

/// Argument given by the "Start with Windows" entry: start in the notification area only.
pub const HIDDEN_ARG: &str = "--hidden";

/// Name of the "Start with Windows" entry (`HKCU\...\CurrentVersion\Run`); the uninstaller
/// removes the value with this name (`windows/hooks.nsh`).
pub const AUTOSTART_NAME: &str = "vocal";

/// How the application was started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Launch {
    /// A normal launch: the window shows.
    Normal,
    /// From the "Start with Windows" entry: the window stays hidden and the saved token signs
    /// in.
    Hidden,
}

impl Launch {
    pub fn from_args<I, S>(args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        if args.into_iter().any(|a| a.as_ref() == HIDDEN_ARG) {
            Launch::Hidden
        } else {
            Launch::Normal
        }
    }

    pub fn shows_window(self) -> bool {
        self == Launch::Normal
    }

    pub fn signs_in(self) -> bool {
        self == Launch::Hidden
    }
}

/// What a click on the window's close button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseOutcome {
    /// Hide the window; `notify` the first time, to say vocal is still running.
    Hide { notify: bool },
    /// Leave voice, disconnect and exit.
    Quit,
}

pub fn on_close(settings: &Settings) -> CloseOutcome {
    match settings.close_button {
        CloseButton::KeepRunning => CloseOutcome::Hide {
            notify: !settings.background_notice_shown,
        },
        CloseButton::Quit => CloseOutcome::Quit,
    }
}

/// A chat message as the background logic sees it (filled by the chat session, T3.9).
#[derive(Debug, Clone)]
pub struct Incoming<'a> {
    pub channel_id: u64,
    pub channel_name: &'a str,
    pub author_name: &'a str,
    /// The message mentions the user.
    pub mentions_me: bool,
    /// Sent by the user (from this device or another).
    pub own: bool,
    /// Received while catching up on old events, not live.
    pub catch_up: bool,
}

/// Where the user is looking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Focus {
    pub window_focused: bool,
    /// The channel whose chat is open, if any.
    pub open_channel: Option<u64>,
}

/// A Windows notification to show. Never the message text unless the user asked for it
/// (decision D18, setting added with the chat pane).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationRequest {
    pub channel_id: u64,
    pub title: String,
    pub body: String,
}

/// Unread mentions: drives the dot on the notification area icon.
#[derive(Debug, Default)]
pub struct Attention {
    dot: AtomicBool,
}

impl Attention {
    /// A live message arrived. Returns the notification to show, if any; a mention the user
    /// is not looking at also sets the dot.
    pub fn on_message(&self, message: &Incoming<'_>, focus: Focus) -> Option<NotificationRequest> {
        if message.own || message.catch_up || !message.mentions_me {
            return None;
        }
        let seen = focus.window_focused && focus.open_channel == Some(message.channel_id);
        if seen {
            return None;
        }
        self.dot.store(true, Ordering::Release);
        Some(NotificationRequest {
            channel_id: message.channel_id,
            title: format!("{} mentioned you", message.author_name),
            body: format!("in #{}", message.channel_name),
        })
    }

    /// Whether the notification area icon shows the dot.
    pub fn has_dot(&self) -> bool {
        self.dot.load(Ordering::Acquire)
    }

    /// The unread mentions were read.
    pub fn clear(&self) {
        self.dot.store(false, Ordering::Release);
    }
}

/// What to change at start when the "Start with Windows" setting and the entry differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutostartFix {
    None,
    /// The entry was turned off outside vocal: the setting follows.
    SettingOff,
    /// The setting is off but an entry is left: remove it.
    RemoveEntry,
}

pub fn reconcile_autostart(setting: bool, entry_enabled: bool) -> AutostartFix {
    match (setting, entry_enabled) {
        (true, false) => AutostartFix::SettingOff,
        (false, true) => AutostartFix::RemoveEntry,
        _ => AutostartFix::None,
    }
}

/// Items of the notification area menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    Open,
    Mute,
    Deafen,
    Quit,
}

impl TrayAction {
    pub const ALL: [TrayAction; 4] = [
        TrayAction::Open,
        TrayAction::Mute,
        TrayAction::Deafen,
        TrayAction::Quit,
    ];

    pub fn id(self) -> &'static str {
        match self {
            TrayAction::Open => "open",
            TrayAction::Mute => "mute",
            TrayAction::Deafen => "deafen",
            TrayAction::Quit => "quit",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            TrayAction::Open => "Open vocal",
            TrayAction::Mute => "Mute",
            TrayAction::Deafen => "Deafen",
            TrayAction::Quit => "Quit",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.id() == id)
    }
}

/// The voice state after a Mute or Deafen click from the menu: `(muted, deafened)`.
pub fn toggled(action: TrayAction, muted: bool, deafened: bool) -> Option<(bool, bool)> {
    match action {
        TrayAction::Mute => Some((!muted, deafened)),
        TrayAction::Deafen => Some((muted, !deafened)),
        TrayAction::Open | TrayAction::Quit => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mention<'a>() -> Incoming<'a> {
        Incoming {
            channel_id: 4,
            channel_name: "general",
            author_name: "Alice",
            mentions_me: true,
            own: false,
            catch_up: false,
        }
    }

    #[test]
    fn hidden_argument_keeps_the_window_hidden_and_signs_in() {
        let hidden = Launch::from_args(["vocal.exe", "--hidden"]);
        assert_eq!(hidden, Launch::Hidden);
        assert!(!hidden.shows_window());
        assert!(hidden.signs_in());
        let normal = Launch::from_args(["vocal.exe", "vocal://connect?server=x"]);
        assert!(normal.shows_window());
        assert!(!normal.signs_in());
    }

    #[test]
    fn close_hides_by_default_and_notifies_once() {
        let mut settings = Settings::default();
        assert_eq!(on_close(&settings), CloseOutcome::Hide { notify: true });
        settings.background_notice_shown = true;
        assert_eq!(on_close(&settings), CloseOutcome::Hide { notify: false });
        settings.close_button = CloseButton::Quit;
        assert_eq!(on_close(&settings), CloseOutcome::Quit);
    }

    #[test]
    fn mention_while_hidden_notifies_and_sets_the_dot() {
        let attention = Attention::default();
        let request = attention.on_message(&mention(), Focus::default()).unwrap();
        assert_eq!(request.channel_id, 4);
        assert_eq!(request.title, "Alice mentioned you");
        assert_eq!(request.body, "in #general");
        assert!(attention.has_dot());
        attention.clear();
        assert!(!attention.has_dot());
    }

    #[test]
    fn mention_in_another_channel_notifies_even_when_focused() {
        let attention = Attention::default();
        let focus = Focus {
            window_focused: true,
            open_channel: Some(9),
        };
        assert!(attention.on_message(&mention(), focus).is_some());
    }

    #[test]
    fn nothing_for_a_seen_own_old_or_plain_message() {
        let attention = Attention::default();
        let seen = Focus {
            window_focused: true,
            open_channel: Some(4),
        };
        assert!(attention.on_message(&mention(), seen).is_none());
        let own = Incoming {
            own: true,
            ..mention()
        };
        assert!(attention.on_message(&own, Focus::default()).is_none());
        let old = Incoming {
            catch_up: true,
            ..mention()
        };
        assert!(attention.on_message(&old, Focus::default()).is_none());
        let plain = Incoming {
            mentions_me: false,
            ..mention()
        };
        assert!(attention.on_message(&plain, Focus::default()).is_none());
        assert!(!attention.has_dot());
    }

    fn config() -> serde_json::Value {
        serde_json::from_str(include_str!("../tauri.conf.json")).unwrap()
    }

    #[test]
    fn main_window_starts_hidden_until_the_launch_is_known() {
        // `lib.rs` shows it on a normal launch; `--hidden` keeps it in the notification area.
        assert_eq!(config()["app"]["windows"][0]["visible"], false);
    }

    #[test]
    fn uninstaller_removes_the_start_with_windows_entry_but_updates_keep_it() {
        let nsis = &config()["bundle"]["windows"]["nsis"];
        assert_eq!(nsis["installerHooks"], "./windows/hooks.nsh");
        let hooks = include_str!("../windows/hooks.nsh");
        assert!(hooks.contains("!macro NSIS_HOOK_POSTUNINSTALL"), "{hooks}");
        // Updates run the uninstaller with /UPDATE: the entry must survive them. Tauri's
        // template deletes the Run value itself outside updates.
        assert!(hooks.contains("${If} $UpdateMode <> 1"), "{hooks}");
        assert!(
            !hooks.contains(r#"CurrentVersion\Run" "vocal""#),
            "the Run value must not be deleted here: {hooks}"
        );
        assert!(hooks.contains(r#"StartupApproved\Run" "vocal""#), "{hooks}");
        assert_eq!(AUTOSTART_NAME, "vocal");
    }

    #[test]
    fn windows_turning_the_entry_off_wins() {
        assert_eq!(reconcile_autostart(true, true), AutostartFix::None);
        assert_eq!(reconcile_autostart(false, false), AutostartFix::None);
        assert_eq!(reconcile_autostart(true, false), AutostartFix::SettingOff);
        assert_eq!(reconcile_autostart(false, true), AutostartFix::RemoveEntry);
    }

    #[test]
    fn tray_menu_ids_round_trip_and_toggle_voice() {
        for action in TrayAction::ALL {
            assert_eq!(TrayAction::from_id(action.id()), Some(action));
        }
        assert_eq!(TrayAction::from_id("other"), None);
        assert_eq!(toggled(TrayAction::Mute, false, false), Some((true, false)));
        assert_eq!(toggled(TrayAction::Deafen, true, false), Some((true, true)));
        assert_eq!(toggled(TrayAction::Quit, true, true), None);
    }
}
