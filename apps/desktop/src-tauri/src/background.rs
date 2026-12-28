//! Running in the background (decision D19): what the close button does, the start from
//! Windows, and what a mention does while the window is hidden. Pure logic, tested without a
//! webview; `tray.rs` and `lib.rs` wire it to the window and the notification area.
//!
//! Everything here runs in Rust because WebView2 slows down or suspends the scripts of a
//! hidden window.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::settings::{CloseButton, NotifyOn, Settings};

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

/// A chat message as the background logic sees it (filled by the chat session).
#[derive(Debug, Clone)]
pub struct Incoming<'a> {
    pub channel_id: u64,
    pub channel_name: &'a str,
    pub author_name: &'a str,
    /// Shown only with [`NotifyPrefs::show_text`].
    pub text: &'a str,
    /// The message mentions the user.
    pub mentions_me: bool,
    /// Sent by the user (from this device or another).
    pub own: bool,
    /// Received while catching up on old events, not live, or a new version of a message.
    pub catch_up: bool,
}

/// Where the user is looking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Focus {
    pub window_focused: bool,
    /// The channel whose chat is open, if any.
    pub open_channel: Option<u64>,
}

/// The notification settings (decision D18).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NotifyPrefs {
    pub on: NotifyOn,
    /// The message text goes into the notification (off by default).
    pub show_text: bool,
}

/// A Windows notification to show. Never the message text unless the user asked for it
/// (decision D18).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationRequest {
    pub channel_id: u64,
    pub title: String,
    pub body: String,
}

/// Characters of message text in a notification, at most.
const NOTIFICATION_TEXT: usize = 120;

/// How long after a notification gaining the focus opens its channel: the click on a
/// Windows notification may only bring the window to the front.
pub const OPEN_ON_FOCUS: Duration = Duration::from_secs(60);

/// Unread mentions: drives the dot on the notification area icon; and the channel of the
/// latest notification, opened when the window gains the focus soon after.
#[derive(Debug, Default)]
pub struct Attention {
    dot: AtomicBool,
    last: Mutex<Option<(u64, Instant)>>,
}

impl Attention {
    /// A message arrived. Returns the notification to show, if any; a mention the user is
    /// not looking at also sets the dot.
    pub fn on_message(
        &self,
        message: &Incoming<'_>,
        focus: Focus,
        prefs: NotifyPrefs,
        now: Instant,
    ) -> Option<NotificationRequest> {
        if message.own || message.catch_up {
            return None;
        }
        let seen = focus.window_focused && focus.open_channel == Some(message.channel_id);
        if seen {
            return None;
        }
        if message.mentions_me {
            self.dot.store(true, Ordering::Release);
        }
        let wanted = match prefs.on {
            NotifyOn::Mentions => message.mentions_me,
            NotifyOn::All => true,
            NotifyOn::Nothing => false,
        };
        if !wanted {
            return None;
        }
        *self.last.lock().unwrap_or_else(PoisonError::into_inner) = Some((message.channel_id, now));
        let title = if message.mentions_me {
            format!("{} mentioned you", message.author_name)
        } else {
            message.author_name.to_owned()
        };
        let mut body = format!("in #{}", message.channel_name);
        if prefs.show_text && !message.text.trim().is_empty() {
            let mut text: String = message.text.chars().take(NOTIFICATION_TEXT).collect();
            if message.text.chars().count() > NOTIFICATION_TEXT {
                text.push('…');
            }
            body = format!("{body}: {text}");
        }
        Some(NotificationRequest {
            channel_id: message.channel_id,
            title,
            body,
        })
    }

    /// The window gained the focus: the channel of a notification shown less than
    /// [`OPEN_ON_FOCUS`] ago, once.
    pub fn on_focus(&self, now: Instant) -> Option<u64> {
        let last = self
            .last
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()?;
        (now.saturating_duration_since(last.1) <= OPEN_ON_FOCUS).then_some(last.0)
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

/// The user's own state, for the notification area icon.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrayState {
    pub connected: bool,
    pub reconnecting: bool,
    /// The voice channel the user is in.
    pub channel: Option<String>,
    pub muted: bool,
    pub deafened: bool,
    /// The microphone is transmitted.
    pub sending: bool,
}

/// The pictures of the notification area icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayLook {
    /// Not in voice, or not connected.
    Idle,
    InVoice,
    /// `frame` is below [`TRAY_FRAMES`].
    Speaking {
        frame: u8,
    },
    Muted,
    Deafened,
}

/// Steps of the animation while the microphone is transmitted.
pub const TRAY_FRAMES: u8 = 4;
/// How long each step shows.
pub const TRAY_FRAME: Duration = Duration::from_millis(200);
/// The step shown when nothing may move: the brightest.
const STILL_FRAME: u8 = 2;
/// Characters of a channel name in the tooltip, at most (Windows cuts tooltips at 127).
const TOOLTIP_NAME: usize = 60;

/// Deafened wins over muted, and muted over speaking.
pub fn look(
    connected: bool,
    in_voice: bool,
    muted: bool,
    deafened: bool,
    sending: bool,
    frame: u8,
) -> TrayLook {
    match () {
        () if !connected => TrayLook::Idle,
        () if deafened => TrayLook::Deafened,
        () if muted => TrayLook::Muted,
        () if in_voice && sending => TrayLook::Speaking { frame },
        () if in_voice => TrayLook::InVoice,
        () => TrayLook::Idle,
    }
}

/// "vocal: in Lobby, muted".
pub fn tooltip(state: &TrayState, dot: bool) -> String {
    let mut parts = Vec::new();
    if !state.connected {
        parts.push("not connected".to_owned());
    } else if state.reconnecting {
        parts.push("reconnecting".to_owned());
    } else {
        match &state.channel {
            Some(name) => {
                let name: String = name.chars().take(TOOLTIP_NAME).collect();
                parts.push(format!("in {name}"));
            }
            None => parts.push("not in voice".to_owned()),
        }
        if state.deafened {
            parts.push("deafened".to_owned());
        } else if state.muted {
            parts.push("muted".to_owned());
        }
    }
    if dot {
        parts.push("unread mention".to_owned());
    }
    format!("vocal: {}", parts.join(", "))
}

/// Everything the icon and its menu show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayShown {
    pub look: TrayLook,
    pub dot: bool,
    pub tooltip: String,
    /// The menu's Mute and Deafen can be used, and which are ticked.
    pub connected: bool,
    pub muted: bool,
    pub deafened: bool,
}

/// Decides what the icon shows and when it moves.
#[derive(Debug, Default)]
pub struct TrayModel {
    frame: u8,
    moving: bool,
}

impl TrayModel {
    /// What to show now; `step` when [`TRAY_FRAME`] has passed.
    pub fn update(
        &mut self,
        state: &TrayState,
        dot: bool,
        animated: bool,
        step: bool,
    ) -> TrayShown {
        let was_moving = self.moving;
        let online = state.connected && !state.reconnecting;
        let at = |frame| {
            look(
                online,
                state.channel.is_some(),
                state.muted,
                state.deafened,
                state.sending,
                frame,
            )
        };
        self.moving = animated && matches!(at(0), TrayLook::Speaking { .. });
        self.frame = match (self.moving, was_moving, step) {
            (true, true, true) => (self.frame + 1) % TRAY_FRAMES,
            (true, true, false) => self.frame,
            // The first step looks like silence: start on the next one, to answer at once.
            (true, false, _) => 1,
            (false, _, _) => STILL_FRAME,
        };
        TrayShown {
            look: at(self.frame),
            dot,
            tooltip: tooltip(state, dot),
            connected: online,
            muted: state.muted,
            deafened: state.deafened,
        }
    }

    /// Whether [`TrayModel::update`] must be called again after [`TRAY_FRAME`].
    pub fn is_moving(&self) -> bool {
        self.moving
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
            text: "hello @me",
            mentions_me: true,
            own: false,
            catch_up: false,
        }
    }

    fn notify(
        attention: &Attention,
        message: &Incoming<'_>,
        focus: Focus,
    ) -> Option<NotificationRequest> {
        attention.on_message(message, focus, NotifyPrefs::default(), Instant::now())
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
    fn mention_while_hidden_notifies_without_the_text_and_sets_the_dot() {
        let attention = Attention::default();
        let request = notify(&attention, &mention(), Focus::default()).unwrap();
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
        assert!(notify(&attention, &mention(), focus).is_some());
    }

    #[test]
    fn nothing_for_a_seen_own_old_or_plain_message() {
        let attention = Attention::default();
        let seen = Focus {
            window_focused: true,
            open_channel: Some(4),
        };
        assert!(notify(&attention, &mention(), seen).is_none());
        let own = Incoming {
            own: true,
            ..mention()
        };
        assert!(notify(&attention, &own, Focus::default()).is_none());
        let old = Incoming {
            catch_up: true,
            ..mention()
        };
        assert!(notify(&attention, &old, Focus::default()).is_none());
        let plain = Incoming {
            mentions_me: false,
            ..mention()
        };
        assert!(notify(&attention, &plain, Focus::default()).is_none());
        assert!(!attention.has_dot());
    }

    #[test]
    fn settings_choose_what_notifies_and_whether_the_text_shows() {
        let attention = Attention::default();
        let plain = Incoming {
            mentions_me: false,
            text: "a long story ".repeat(20).leak(),
            ..mention()
        };
        let now = Instant::now();
        let all = NotifyPrefs {
            on: NotifyOn::All,
            show_text: true,
        };
        let request = attention
            .on_message(&plain, Focus::default(), all, now)
            .unwrap();
        assert_eq!(request.title, "Alice");
        assert!(request.body.starts_with("in #general: a long story"));
        assert!(request.body.ends_with('…'));
        assert_eq!(request.body.chars().count(), "in #general: ".len() + 121);
        // A message that is not a mention never sets the dot.
        assert!(!attention.has_dot());
        let nothing = NotifyPrefs {
            on: NotifyOn::Nothing,
            show_text: true,
        };
        assert!(
            attention
                .on_message(&mention(), Focus::default(), nothing, now)
                .is_none()
        );
        // The mention is still unread.
        assert!(attention.has_dot());
    }

    #[test]
    fn focus_soon_after_a_notification_opens_its_channel_once() {
        let attention = Attention::default();
        let start = Instant::now();
        assert_eq!(attention.on_focus(start), None);
        attention.on_message(&mention(), Focus::default(), NotifyPrefs::default(), start);
        assert_eq!(attention.on_focus(start + Duration::from_secs(10)), Some(4));
        assert_eq!(attention.on_focus(start + Duration::from_secs(11)), None);
        attention.on_message(&mention(), Focus::default(), NotifyPrefs::default(), start);
        assert_eq!(
            attention.on_focus(start + OPEN_ON_FOCUS + Duration::from_secs(1)),
            None
        );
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

    #[test]
    fn look_follows_the_state() {
        use TrayLook::*;
        let speaking = Speaking { frame: 3 };
        // connected, in voice, muted, deafened, sending
        for (state, expected) in [
            ([false, true, true, true, true], Idle),
            ([true, false, false, false, false], Idle),
            ([true, false, false, false, true], Idle),
            ([true, true, false, false, false], InVoice),
            ([true, true, false, false, true], speaking),
            ([true, true, true, false, true], Muted),
            ([true, true, true, false, false], Muted),
            ([true, false, true, false, false], Muted),
            ([true, true, false, true, true], Deafened),
            ([true, true, true, true, true], Deafened),
            ([true, false, false, true, false], Deafened),
        ] {
            let [connected, in_voice, muted, deafened, sending] = state;
            assert_eq!(
                look(connected, in_voice, muted, deafened, sending, 3),
                expected,
                "{state:?}"
            );
        }
    }

    fn in_lobby() -> TrayState {
        TrayState {
            connected: true,
            channel: Some("Lobby".to_owned()),
            ..TrayState::default()
        }
    }

    #[test]
    fn tooltip_says_the_state() {
        let mut state = TrayState::default();
        assert_eq!(tooltip(&state, false), "vocal: not connected");
        state.connected = true;
        assert_eq!(tooltip(&state, true), "vocal: not in voice, unread mention");
        state = in_lobby();
        assert_eq!(tooltip(&state, false), "vocal: in Lobby");
        state.muted = true;
        assert_eq!(tooltip(&state, false), "vocal: in Lobby, muted");
        state.deafened = true;
        assert_eq!(tooltip(&state, false), "vocal: in Lobby, deafened");
        state.reconnecting = true;
        assert_eq!(tooltip(&state, false), "vocal: reconnecting");
        state = in_lobby();
        state.channel = Some("é".repeat(300));
        assert!(tooltip(&state, true).chars().count() < 127);
    }

    #[test]
    fn icon_moves_only_while_sending() {
        let mut tray = TrayModel::default();
        let mut state = in_lobby();
        let quiet = tray.update(&state, false, true, false);
        assert_eq!(quiet.look, TrayLook::InVoice);
        assert!(!tray.is_moving());
        // Nothing changed: the same picture, so it is not set again.
        assert_eq!(tray.update(&state, false, true, false), quiet);

        state.sending = true;
        let mut frames = Vec::new();
        for step in [false, true, true, true, true, false] {
            let TrayLook::Speaking { frame } = tray.update(&state, false, true, step).look else {
                panic!("not speaking");
            };
            assert!(tray.is_moving());
            frames.push(frame);
        }
        assert_eq!(frames, [1, 2, 3, 0, 1, 1]);
        // The dot stays over a moving icon.
        assert!(tray.update(&state, true, true, true).dot);

        // "Short transitions" off: one still picture.
        let still = tray.update(&state, false, false, true);
        assert_eq!(still.look, TrayLook::Speaking { frame: STILL_FRAME });
        assert!(!tray.is_moving());
        assert_eq!(tray.update(&state, false, false, true), still);

        state.muted = true;
        assert_eq!(tray.update(&state, false, true, true).look, TrayLook::Muted);
        assert!(!tray.is_moving());
    }
}
