//! Keyboard shortcuts (T3.5.6): those that work everywhere, read here, and those of the window,
//! read by the interface; which ones may be chosen, and the thread that acts on the global ones.
//!
//! No key and no key state is ever logged, at any level.

use std::fmt;
use std::str::FromStr;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use device_query::Keycode;
use serde::{Deserialize, Serialize};

use crate::ptt::{Binding, Input, POLL, Pressed};

/// How long a new key is awaited.
pub const CAPTURE_TIMEOUT: Duration = Duration::from_secs(10);
/// A pause asked by the interface ends by itself after this, in case it never asks again.
const PAUSE_LIMIT: Duration = Duration::from_secs(15);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The shortcuts of `settings.json`, as text; `None`: no key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Shortcuts {
    pub push_to_talk: Option<String>,
    pub mute: Option<String>,
    pub deafen: Option<String>,
    pub leave_voice: Option<String>,
    pub show_window: Option<String>,
    pub previous_channel: Option<String>,
    pub next_channel: Option<String>,
    pub next_unread: Option<String>,
    pub attach_file: Option<String>,
    pub open_settings: Option<String>,
}

impl Default for Shortcuts {
    fn default() -> Self {
        let key = |text: &str| Some(text.to_owned());
        Self {
            push_to_talk: None,
            mute: None,
            deafen: None,
            leave_voice: None,
            show_window: None,
            previous_channel: key("Alt+Up"),
            next_channel: key("Alt+Down"),
            next_unread: key("Ctrl+U"),
            attach_file: key("Ctrl+O"),
            open_settings: key("Ctrl+,"),
        }
    }
}

/// Where a shortcut works.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    PushToTalk,
    /// Everywhere, read by [`Watcher`].
    Global,
    /// While the window is in front, read by the interface.
    Front,
}

impl Shortcuts {
    /// Every action, with its name in the settings.
    fn all(&self) -> [(&'static str, Scope, Option<&str>); 10] {
        [
            ("Push-to-talk", Scope::PushToTalk, &self.push_to_talk),
            ("Mute or unmute", Scope::Global, &self.mute),
            ("Deafen or undeafen", Scope::Global, &self.deafen),
            ("Leave voice", Scope::Global, &self.leave_voice),
            ("Show vocal", Scope::Global, &self.show_window),
            ("Previous channel", Scope::Front, &self.previous_channel),
            ("Next channel", Scope::Front, &self.next_channel),
            ("Next unread channel", Scope::Front, &self.next_unread),
            ("Attach a file", Scope::Front, &self.attach_file),
            ("Open the settings", Scope::Front, &self.open_settings),
        ]
        .map(|(name, scope, key)| (name, scope, key.as_deref()))
    }

    /// Whether these may replace `old`. Only what changes is judged: a key kept from an older
    /// version never blocks another setting.
    pub fn check_change(&self, old: &Shortcuts) -> Result<(), String> {
        let new = self.all();
        for (at, (_, scope, key)) in new.iter().enumerate() {
            let Some(key) = key.filter(|key| Some(*key) != old.all()[at].2) else {
                continue;
            };
            let stroke =
                Stroke::parse(key, *scope).ok_or_else(|| format!("unknown key {key:?}"))?;
            stroke.check(*scope)?;
            let taken = new.iter().enumerate().find(|(other, (_, scope, key))| {
                *other != at && key.and_then(|k| Stroke::parse(k, *scope)).as_ref() == Some(&stroke)
            });
            if let Some((_, (name, ..))) = taken {
                return Err(format!("this shortcut is already used by \"{name}\""));
            }
        }
        Ok(())
    }

    /// What the watcher acts on. Push-to-talk counts only in its mode.
    pub fn global(&self, push_to_talk: bool) -> Globals {
        let parse = |key: &Option<String>| key.as_deref().and_then(|k| k.parse().ok());
        Globals([
            parse(&self.push_to_talk).filter(|_| push_to_talk),
            parse(&self.mute),
            parse(&self.deafen),
            parse(&self.leave_voice),
            parse(&self.show_window),
        ])
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Modifiers {
    ctrl: bool,
    alt: bool,
    shift: bool,
    win: bool,
}

/// What the modifiers held mean.
struct Held {
    modifiers: Modifiers,
    /// `AltGr`, which Windows reports as the left Ctrl with the right Alt: it types a
    /// character, it is neither Ctrl nor Alt.
    alt_gr: bool,
}

impl Held {
    fn of(pressed: &Pressed) -> Self {
        let any = |keys: &[Keycode]| keys.iter().any(|key| pressed.keys.contains(key));
        let alt_gr = any(&[Keycode::LControl]) && any(&[Keycode::RAlt]);
        Self {
            modifiers: Modifiers {
                ctrl: any(&[Keycode::RControl]) || (!alt_gr && any(&[Keycode::LControl])),
                alt: any(&[Keycode::LAlt, Keycode::LOption, Keycode::ROption])
                    || (!alt_gr && any(&[Keycode::RAlt])),
                shift: any(&[Keycode::LShift, Keycode::RShift]),
                win: any(&[
                    Keycode::LMeta,
                    Keycode::RMeta,
                    Keycode::Command,
                    Keycode::RCommand,
                ]),
            },
            alt_gr,
        }
    }
}

fn is_modifier(key: Keycode) -> bool {
    matches!(
        key,
        Keycode::LControl
            | Keycode::RControl
            | Keycode::LShift
            | Keycode::RShift
            | Keycode::LAlt
            | Keycode::RAlt
            | Keycode::LOption
            | Keycode::ROption
            | Keycode::LMeta
            | Keycode::RMeta
            | Keycode::Command
            | Keycode::RCommand
    )
}

impl fmt::Display for Modifiers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (held, name) in [
            (self.ctrl, "Ctrl+"),
            (self.alt, "Alt+"),
            (self.shift, "Shift+"),
            (self.win, "Win+"),
        ] {
            if held {
                f.write_str(name)?;
            }
        }
        Ok(())
    }
}

/// The modifiers of a shortcut's text, and its key. The key itself may be `+`.
fn split(text: &str) -> (Modifiers, &str) {
    let mut modifiers = Modifiers::default();
    let mut key = text;
    while let Some((name, rest)) = key.split_once('+') {
        let held = match name {
            "Ctrl" => &mut modifiers.ctrl,
            "Alt" => &mut modifiers.alt,
            "Shift" => &mut modifiers.shift,
            "Win" => &mut modifiers.win,
            _ => break,
        };
        *held = true;
        key = rest;
    }
    (modifiers, key)
}

/// A shortcut that works everywhere: `Ctrl+Shift+M`, `Mouse4`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Combo {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    pub key: Binding,
}

impl Combo {
    fn new(modifiers: Modifiers, key: Binding) -> Self {
        let Modifiers {
            ctrl,
            alt,
            shift,
            win,
        } = modifiers;
        Self {
            ctrl,
            alt,
            shift,
            win,
            key,
        }
    }

    fn modifiers(&self) -> Modifiers {
        Modifiers {
            ctrl: self.ctrl,
            alt: self.alt,
            shift: self.shift,
            win: self.win,
        }
    }

    /// Exactly its modifiers are held.
    fn exact(&self, held: &Held) -> bool {
        !held.alt_gr && self.modifiers() == held.modifiers
    }

    /// Its modifiers are held, maybe with others: one talks while running or crouching.
    fn at_least(&self, held: &Held) -> bool {
        let (wanted, held) = (self.modifiers(), held.modifiers);
        (!wanted.ctrl || held.ctrl)
            && (!wanted.alt || held.alt)
            && (!wanted.shift || held.shift)
            && (!wanted.win || held.win)
    }
}

impl fmt::Display for Combo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.modifiers(), self.key)
    }
}

impl FromStr for Combo {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (modifiers, key) = split(text);
        Ok(Self::new(modifiers, key.parse()?))
    }
}

/// A shortcut as both the watcher and the interface understand it, to compare and judge it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stroke {
    modifiers: Modifiers,
    /// The character for a key that types one, as on a US keyboard for the global shortcuts:
    /// Windows names those keys by their place.
    key: String,
    is_modifier: bool,
}

/// Keys the interface names, besides characters and `F1` to `F24`.
const FRONT_KEYS: [&str; 16] = [
    "Up",
    "Down",
    "Left",
    "Right",
    "Home",
    "End",
    "PageUp",
    "PageDown",
    "Insert",
    "Delete",
    "Backspace",
    "Space",
    "Escape",
    "Tab",
    "Enter",
    "CapsLock",
];

/// Keys that move in a text or change it.
const EDITING_KEYS: [&str; 10] = [
    "Up",
    "Down",
    "Left",
    "Right",
    "Home",
    "End",
    "Delete",
    "Backspace",
    "Space",
    "CapsLock",
];

fn is_function_key(key: &str) -> bool {
    key.strip_prefix('F')
        .and_then(|n| n.parse::<u8>().ok())
        .is_some_and(|n| (1..=24).contains(&n))
}

impl Stroke {
    fn parse(text: &str, scope: Scope) -> Option<Self> {
        let (modifiers, key) = split(text);
        if scope == Scope::Front {
            let mut characters = key.chars();
            let character = characters
                .next()
                .filter(|c| characters.next().is_none() && !c.is_control() && *c != ' ');
            return match character {
                Some(c) => Some(c.to_uppercase().to_string()),
                None if FRONT_KEYS.contains(&key) || is_function_key(key) => Some(key.to_owned()),
                None => None,
            }
            .map(|key| Self {
                modifiers,
                key,
                is_modifier: false,
            });
        }
        let binding: Binding = key.parse().ok()?;
        let key = binding.to_string();
        let typed = match key.as_str() {
            "Comma" => ",",
            "Dot" => ".",
            "Minus" => "-",
            "Equal" => "=",
            "Slash" => "/",
            "BackSlash" => "\\",
            "Semicolon" => ";",
            "Apostrophe" => "'",
            "Grave" => "`",
            "LeftBracket" => "[",
            "RightBracket" => "]",
            other => other.strip_prefix("Key").unwrap_or(other),
        };
        Some(Self {
            modifiers,
            key: typed.to_owned(),
            is_modifier: matches!(binding, Binding::Key(key) if is_modifier(key)),
        })
    }

    /// Whether this shortcut may be chosen.
    fn check(&self, scope: Scope) -> Result<(), String> {
        let Modifiers {
            ctrl,
            alt,
            shift,
            win,
        } = self.modifiers;
        let key = self.key.as_str();
        let refused = |why: &str| Err(why.to_owned());
        if matches!(key, "Escape" | "Tab" | "Enter" | "NumpadEnter") {
            return refused("Escape, Tab and Enter cannot be shortcuts");
        }
        if matches!(key, "Mouse1" | "Mouse2") {
            return refused("the left and right mouse buttons cannot be shortcuts");
        }
        if ctrl && !alt && !shift && !win && matches!(key, "C" | "V" | "X" | "A" | "Z") {
            return refused("this shortcut is used to edit text");
        }
        if scope == Scope::PushToTalk {
            return Ok(());
        }
        if self.is_modifier {
            return refused("add a key to Ctrl, Alt, Shift or Win");
        }
        let types = key.chars().count() == 1
            || EDITING_KEYS.contains(&key)
            || (key.starts_with("Numpad") && key != "NumpadEnter");
        if types && !ctrl && !alt && !win {
            return refused("this key is used to write: add Ctrl, Alt or Win");
        }
        Ok(())
    }
}

/// What a global shortcut does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlobalAction {
    PushToTalk,
    Mute,
    Deafen,
    LeaveVoice,
    ShowWindow,
}

impl GlobalAction {
    /// In the order of [`Globals`].
    const ALL: [GlobalAction; 5] = [
        GlobalAction::PushToTalk,
        GlobalAction::Mute,
        GlobalAction::Deafen,
        GlobalAction::LeaveVoice,
        GlobalAction::ShowWindow,
    ];
}

/// The global shortcuts in use, one per [`GlobalAction`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Globals([Option<Combo>; 5]);

impl Globals {
    fn is_empty(&self) -> bool {
        self.0.iter().all(Option::is_none)
    }
}

/// An action to do; `pressed` is false only when push-to-talk is released.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fired {
    pub action: GlobalAction,
    pub pressed: bool,
}

/// Turns what is held into actions, once per press.
struct Detector {
    globals: Globals,
    /// The key was held at the last read. Also true for a shortcut that has just changed: it
    /// acts at its next press, not because its key is still held from being chosen.
    down: [bool; 5],
    talking: bool,
}

impl Detector {
    fn new() -> Self {
        Self {
            globals: Globals::default(),
            down: [true; 5],
            talking: false,
        }
    }

    /// The input is no longer read: push-to-talk is released, and every key must be released
    /// before it acts again.
    fn stop(&mut self) -> Option<Fired> {
        self.down = [true; 5];
        self.release()
    }

    fn release(&mut self) -> Option<Fired> {
        std::mem::take(&mut self.talking).then_some(Fired {
            action: GlobalAction::PushToTalk,
            pressed: false,
        })
    }

    fn update(&mut self, globals: Globals, pressed: &Pressed) -> Vec<Fired> {
        let held = Held::of(pressed);
        let mut fired = Vec::new();
        for (i, action) in GlobalAction::ALL.into_iter().enumerate() {
            let combo = globals.0[i];
            if combo != self.globals.0[i] {
                self.down[i] = true;
                if action == GlobalAction::PushToTalk {
                    fired.extend(self.release());
                }
            }
            let down = combo.is_some_and(|c| pressed.holds(c.key));
            let was_down = std::mem::replace(&mut self.down[i], down);
            let new_press = down && !was_down;
            let Some(combo) = combo else { continue };
            if action != GlobalAction::PushToTalk {
                if new_press && combo.exact(&held) {
                    fired.push(Fired {
                        action,
                        pressed: true,
                    });
                }
            } else if !down {
                fired.extend(self.release());
            } else if held.alt_gr && combo.key == Binding::Key(Keycode::LControl) {
                // The left Ctrl that comes with AltGr: a character is being typed.
            } else if !self.talking && new_press && combo.at_least(&held) {
                self.talking = true;
                fired.push(Fired {
                    action,
                    pressed: true,
                });
            }
        }
        self.globals = globals;
        fired
    }
}

#[derive(Default)]
struct Shared {
    globals: Globals,
    /// A new key is being chosen: nothing acts until then.
    paused_until: Option<Instant>,
    stop: bool,
}

enum Work {
    Read(Globals),
    /// No global shortcut has a key, or they are paused.
    Wait,
    Stop,
}

impl Shared {
    fn work(&self, now: Instant) -> Work {
        if self.stop {
            Work::Stop
        } else if self.globals.is_empty() || self.paused_until.is_some_and(|until| now < until) {
            Work::Wait
        } else {
            Work::Read(self.globals)
        }
    }
}

/// The shortcuts the watcher follows; changed from the settings without restarting it.
#[derive(Default)]
pub struct Watched {
    shared: Mutex<Shared>,
    changed: Condvar,
}

impl Watched {
    pub fn set(&self, globals: Globals) {
        lock(&self.shared).globals = globals;
        self.changed.notify_all();
    }

    /// No shortcut acts until [`Watched::resume`], or for 15 s.
    pub fn pause(&self) {
        lock(&self.shared).paused_until = Some(Instant::now() + PAUSE_LIMIT);
        self.changed.notify_all();
    }

    pub fn resume(&self) {
        lock(&self.shared).paused_until = None;
        self.changed.notify_all();
    }

    fn work(&self) -> Work {
        lock(&self.shared).work(Instant::now())
    }

    /// Sleeps until something may have changed.
    fn wait(&self) {
        let shared = lock(&self.shared);
        let now = Instant::now();
        if !matches!(shared.work(now), Work::Wait) {
            return;
        }
        // Without a key there is nothing to resume at the end of a pause.
        match shared.paused_until.filter(|_| !shared.globals.is_empty()) {
            Some(until) => drop(
                self.changed
                    .wait_timeout(shared, until.saturating_duration_since(now)),
            ),
            None => drop(self.changed.wait(shared)),
        }
    }
}

/// Follows `watched` until it says to stop. `open` runs when the first key is needed, on this
/// thread; when it gives `None`, the global shortcuts stay unavailable.
fn follow<I: Input>(
    open: impl FnOnce() -> Option<I>,
    watched: &Watched,
    mut on_action: impl FnMut(Fired),
) {
    let mut detector = Detector::new();
    let mut open = Some(open);
    let mut input: Option<I> = None;
    loop {
        match watched.work() {
            Work::Stop => {
                detector.stop().into_iter().for_each(&mut on_action);
                return;
            }
            Work::Wait => {
                detector.stop().into_iter().for_each(&mut on_action);
                watched.wait();
            }
            Work::Read(globals) => {
                if let Some(open) = open.take() {
                    input = open();
                    if input.is_none() {
                        tracing::warn!("cannot read the keyboard and mouse: no global shortcuts");
                    }
                }
                let Some(input) = &mut input else { return };
                for fired in detector.update(globals, &input.read()) {
                    on_action(fired);
                }
                std::thread::sleep(POLL);
            }
        }
    }
}

/// The thread that reads the input and calls `on_action`.
pub struct Watcher {
    watched: Arc<Watched>,
    thread: Option<JoinHandle<()>>,
}

impl Watcher {
    pub fn start<I: Input>(
        open: impl FnOnce() -> Option<I> + Send + 'static,
        watched: Arc<Watched>,
        on_action: impl Fn(Fired) + Send + 'static,
    ) -> std::io::Result<Self> {
        let followed = watched.clone();
        let thread = std::thread::Builder::new()
            .name("vocal-shortcuts".to_owned())
            .spawn(move || follow(open, &followed, on_action))?;
        Ok(Self {
            watched,
            thread: Some(thread),
        })
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        lock(&self.watched.shared).stop = true;
        self.watched.changed.notify_all();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Waits for the next shortcut pressed anywhere, to set one that works everywhere. With
/// `modifier_alone`, for push-to-talk, a modifier released without another key counts. `None`
/// when nothing came, or after Escape.
pub fn capture(input: &mut impl Input, modifier_alone: bool, timeout: Duration) -> Option<Combo> {
    let deadline = Instant::now() + timeout;
    let mut before = input.read();
    let mut alone: Option<Keycode> = None;
    while Instant::now() < deadline {
        std::thread::sleep(POLL);
        let now = input.read();
        let new_keys = || now.keys.iter().filter(|key| !before.keys.contains(key));
        let key = new_keys().find(|key| !is_modifier(**key));
        // The left and right mouse buttons click the button that starts this.
        let button = (3..now.buttons.len())
            .find(|&b| now.buttons[b] && !before.buttons.get(b).copied().unwrap_or(false));
        let binding = key
            .map(|key| Binding::Key(*key))
            .or(button.map(Binding::Mouse));
        match binding {
            Some(Binding::Key(Keycode::Escape)) => return None,
            Some(binding) => return Some(Combo::new(Held::of(&now).modifiers, binding)),
            None => {}
        }
        if let Some(modifier) = new_keys().next() {
            // AltGr comes with a left Ctrl.
            alone = if new_keys().any(|key| *key == Keycode::RAlt) {
                Some(Keycode::RAlt)
            } else {
                alone.or(Some(*modifier))
            };
        }
        if now.keys.is_empty()
            && let Some(key) = alone.take()
            && modifier_alone
        {
            return Some(Combo::new(Modifiers::default(), Binding::Key(key)));
        }
        before = now;
    }
    None
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    fn keys(keys: &[Keycode]) -> Pressed {
        Pressed {
            keys: keys.to_vec(),
            buttons: Vec::new(),
        }
    }

    fn mouse(button: usize) -> Pressed {
        let mut buttons = vec![false; 6];
        buttons[button] = true;
        Pressed {
            keys: Vec::new(),
            buttons,
        }
    }

    /// Plays back a list of states, then repeats the last one.
    struct Script(VecDeque<Pressed>, Pressed);

    impl Script {
        fn new(states: impl IntoIterator<Item = Pressed>) -> Self {
            Self(states.into_iter().collect(), Pressed::default())
        }
    }

    impl Input for Script {
        fn read(&mut self) -> Pressed {
            if let Some(next) = self.0.pop_front() {
                self.1 = next;
            }
            self.1.clone()
        }
    }

    fn shortcuts(set: impl FnOnce(&mut Shortcuts)) -> Shortcuts {
        let mut shortcuts = Shortcuts::default();
        set(&mut shortcuts);
        shortcuts
    }

    fn some(text: &str) -> Option<String> {
        Some(text.to_owned())
    }

    /// The actions of a list of states; the first one is what is held when it starts.
    fn fired(globals: Globals, states: &[Pressed]) -> Vec<(GlobalAction, bool)> {
        let mut detector = Detector::new();
        states
            .iter()
            .flat_map(|state| detector.update(globals, state))
            .map(|f| (f.action, f.pressed))
            .collect()
    }

    use GlobalAction::{Deafen, Mute, PushToTalk};
    use Keycode::{F13, LAlt, LControl, LMeta, LShift, M, RAlt, RControl, W};

    #[test]
    fn combos_round_trip() {
        for text in [
            "Ctrl+Shift+M",
            "Mouse4",
            "LControl",
            "Ctrl+Alt+Shift+Win+F5",
            "Alt+Mouse5",
        ] {
            assert_eq!(text.parse::<Combo>().unwrap().to_string(), text);
        }
        for text in ["", "Ctrl+", "Ctrl+Nope", "Hyper+M", "M+Ctrl"] {
            assert!(text.parse::<Combo>().is_err(), "{text}");
        }
    }

    #[test]
    fn ptt_ignores_extra_modifiers() {
        let globals = shortcuts(|s| s.push_to_talk = some("W")).global(true);
        assert_eq!(
            fired(
                globals,
                &[
                    keys(&[LShift]),
                    keys(&[LShift, W]),
                    keys(&[LControl, W]),
                    keys(&[LControl]),
                ]
            ),
            [(PushToTalk, true), (PushToTalk, false)]
        );
        // Its own modifiers are needed to start, not to go on.
        let globals = shortcuts(|s| s.push_to_talk = some("Ctrl+W")).global(true);
        assert_eq!(fired(globals, &[keys(&[]), keys(&[W])]), []);
        assert_eq!(
            fired(
                globals,
                &[
                    keys(&[]),
                    keys(&[LControl, LShift, W]),
                    keys(&[W]),
                    keys(&[])
                ]
            ),
            [(PushToTalk, true), (PushToTalk, false)]
        );
        // A modifier alone.
        let globals = shortcuts(|s| s.push_to_talk = some("LControl")).global(true);
        assert_eq!(
            fired(globals, &[keys(&[]), keys(&[LControl, M]), keys(&[M])]),
            [(PushToTalk, true), (PushToTalk, false)]
        );
        // Another mode: its key does nothing.
        assert!(
            shortcuts(|s| s.push_to_talk = some("W"))
                .global(false)
                .is_empty()
        );
    }

    #[test]
    fn other_actions_need_their_exact_modifiers() {
        let globals = shortcuts(|s| {
            s.mute = some("Ctrl+M");
            s.deafen = some("Ctrl+Shift+M");
        })
        .global(true);
        let press = |held: &[Keycode]| fired(globals, &[keys(&[]), keys(held)]);
        assert_eq!(press(&[LControl, M]), [(Mute, true)]);
        assert_eq!(press(&[RControl, M]), [(Mute, true)]);
        assert_eq!(press(&[LControl, LShift, M]), [(Deafen, true)]);
        assert_eq!(press(&[M]), []);
        assert_eq!(press(&[LControl, LAlt, M]), []);
        assert_eq!(press(&[LControl, LMeta, M]), []);
        // Another key held, such as one that moves in a game, changes nothing.
        assert_eq!(press(&[LControl, W, M]), [(Mute, true)]);
    }

    #[test]
    fn altgr_is_not_ctrl_alt() {
        let globals = shortcuts(|s| {
            s.mute = some("Ctrl+Alt+M");
            s.deafen = some("F13");
            s.leave_voice = some("Ctrl+M");
            s.show_window = some("Alt+M");
        })
        .global(true);
        let press = |held: &[Keycode]| fired(globals, &[keys(&[]), keys(held)]);
        assert_eq!(press(&[LControl, LAlt, M]), [(Mute, true)]);
        assert_eq!(press(&[LControl, RAlt, M]), []);
        assert_eq!(press(&[LControl, RAlt, F13]), []);
        // The right Alt without the left Ctrl is an Alt, on a US keyboard.
        assert_eq!(press(&[RAlt, M]), [(GlobalAction::ShowWindow, true)]);
        let ptt = shortcuts(|s| s.push_to_talk = some("Ctrl+W")).global(true);
        assert_eq!(fired(ptt, &[keys(&[]), keys(&[LControl, RAlt, W])]), []);
        // Typing `@` or `€` does not open the microphone of someone who talks with the left Ctrl.
        let ptt = shortcuts(|s| s.push_to_talk = some("LControl")).global(true);
        let typed = [keys(&[]), keys(&[LControl, RAlt]), keys(&[])];
        assert_eq!(fired(ptt, &typed), []);
        assert_eq!(
            fired(ptt, &[keys(&[]), keys(&[LControl])]),
            [(PushToTalk, true)]
        );
    }

    #[test]
    fn held_combination_acts_once() {
        let mute = shortcuts(|s| s.mute = some("Ctrl+M")).global(true);
        assert_eq!(
            fired(
                mute,
                &[
                    keys(&[LControl, M]),
                    keys(&[LControl]),
                    keys(&[LControl, M]),
                    keys(&[LControl, M]),
                    // The modifier alone released and pressed again: still the same press.
                    keys(&[M]),
                    keys(&[LControl, M]),
                    keys(&[LControl]),
                    keys(&[LControl, M]),
                ]
            ),
            // Not for the key already held at the start.
            [(Mute, true), (Mute, true)]
        );
    }

    #[test]
    fn ptt_is_released_when_its_key_changes() {
        let on = shortcuts(|s| s.push_to_talk = some("F13")).global(true);
        let other = shortcuts(|s| s.push_to_talk = some("Mouse4")).global(true);
        for next in [other, Globals::default()] {
            let mut detector = Detector::new();
            assert_eq!(detector.update(on, &keys(&[])), []);
            assert_eq!(detector.update(on, &keys(&[F13])).len(), 1);
            let released = detector.update(next, &keys(&[F13]));
            assert_eq!(
                released,
                [Fired {
                    action: PushToTalk,
                    pressed: false
                }]
            );
        }
        // Another shortcut changing does not cut the voice.
        let with_mute = shortcuts(|s| {
            s.push_to_talk = some("F13");
            s.mute = some("Ctrl+M");
        })
        .global(true);
        let mut detector = Detector::new();
        detector.update(on, &keys(&[]));
        detector.update(on, &keys(&[F13]));
        assert_eq!(detector.update(with_mute, &keys(&[F13])), []);
    }

    /// Counts the reads, and holds `F13` every other time.
    struct Counting(Arc<AtomicUsize>);

    impl Input for Counting {
        fn read(&mut self) -> Pressed {
            let read = self.0.fetch_add(1, Ordering::Relaxed);
            if read % 2 == 1 {
                keys(&[F13])
            } else {
                keys(&[])
            }
        }
    }

    fn until(what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "{what}");
            std::thread::sleep(POLL);
        }
    }

    #[test]
    fn nothing_is_read_without_a_key() {
        let reads = Arc::new(AtomicUsize::new(0));
        let watched = Arc::new(Watched::default());
        // Push-to-talk has a key, but another mode is used.
        let ptt = shortcuts(|s| s.push_to_talk = some("F13"));
        watched.set(ptt.global(false));
        let counting = Counting(reads.clone());
        let watcher = Watcher::start(move || Some(counting), watched.clone(), |_| {}).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(reads.load(Ordering::Relaxed), 0);

        watched.set(ptt.global(true));
        until("the reading starts", || reads.load(Ordering::Relaxed) > 2);

        watched.set(Globals::default());
        std::thread::sleep(Duration::from_millis(100));
        let before = reads.load(Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(reads.load(Ordering::Relaxed), before);
        drop(watcher);
    }

    #[test]
    fn capture_does_not_trigger_actions() {
        let reads = Arc::new(AtomicUsize::new(0));
        let actions = Arc::new(AtomicUsize::new(0));
        let watched = Arc::new(Watched::default());
        watched.pause();
        watched.set(shortcuts(|s| s.mute = some("F13")).global(true));
        let (counting, sink) = (Counting(reads.clone()), actions.clone());
        let watcher = Watcher::start(
            move || Some(counting),
            watched.clone(),
            move |_| {
                sink.fetch_add(1, Ordering::Relaxed);
            },
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(actions.load(Ordering::Relaxed), 0);
        assert_eq!(reads.load(Ordering::Relaxed), 0);
        watched.resume();
        until("shortcuts act again", || {
            actions.load(Ordering::Relaxed) > 0
        });
        drop(watcher);

        // The key just chosen is still held: it acts at its next press.
        let mut detector = Detector::new();
        let old = shortcuts(|s| s.mute = some("F13")).global(true);
        let new = shortcuts(|s| s.mute = some("Ctrl+M")).global(true);
        detector.update(old, &keys(&[]));
        assert_eq!(detector.update(new, &keys(&[LControl, M])), []);
        assert_eq!(detector.update(new, &keys(&[])), []);
        assert_eq!(detector.update(new, &keys(&[LControl, M])).len(), 1);
    }

    #[test]
    fn capture_takes_a_combination_or_a_button() {
        let take = |states: Vec<Pressed>, alone: bool| {
            capture(&mut Script::new(states), alone, Duration::from_millis(200))
                .map(|combo| combo.to_string())
        };
        let ctrl_shift_m = vec![
            keys(&[]),
            keys(&[LControl]),
            keys(&[LControl, LShift]),
            keys(&[LControl, LShift, M]),
        ];
        assert_eq!(take(ctrl_shift_m, false), some("Ctrl+Shift+M"));
        // A key already held does not count, nor do the buttons that click.
        assert_eq!(take(vec![keys(&[M]), keys(&[M, F13])], false), some("F13"));
        assert_eq!(
            take(vec![keys(&[]), mouse(1), mouse(4)], false),
            some("Mouse4")
        );
        // Escape cancels.
        let escape = vec![keys(&[]), keys(&[Keycode::Escape]), keys(&[]), keys(&[M])];
        assert_eq!(take(escape, false), None);
        // A modifier alone is for push-to-talk, once released.
        let ctrl = || vec![keys(&[]), keys(&[LControl]), keys(&[])];
        assert_eq!(take(ctrl(), true), some("LControl"));
        assert_eq!(take(ctrl(), false), None);
        assert_eq!(take(vec![keys(&[]), keys(&[LControl])], true), None);
        let alt_gr = vec![keys(&[]), keys(&[LControl, RAlt]), keys(&[])];
        assert_eq!(take(alt_gr, true), some("RAlt"));
        // Mouse button held with a modifier.
        let mut ctrl_mouse = mouse(4);
        ctrl_mouse.keys = vec![LControl];
        assert_eq!(
            take(vec![keys(&[LControl]), ctrl_mouse], false),
            some("Ctrl+Mouse4")
        );
    }

    fn change(set: impl FnOnce(&mut Shortcuts)) -> Result<(), String> {
        shortcuts(set).check_change(&Shortcuts::default())
    }

    #[test]
    fn duplicate_is_refused_with_the_action_name() {
        let both = change(|s| {
            s.mute = some("Ctrl+Shift+M");
            s.deafen = some("Ctrl+Shift+M");
        });
        assert!(both.unwrap_err().contains("Deafen or undeafen"));
        // Everywhere and in front, whatever the name of the key.
        let settings = change(|s| s.mute = some("Ctrl+Comma"));
        assert!(settings.unwrap_err().contains("Open the settings"));
        let unread = change(|s| s.attach_file = some("Ctrl+U"));
        assert!(unread.unwrap_err().contains("Next unread channel"));
        change(|s| s.mute = some("Ctrl+Shift+U")).unwrap();
        // Freed in the same change.
        change(|s| {
            s.next_unread = None;
            s.attach_file = some("Ctrl+U");
        })
        .unwrap();
    }

    #[test]
    fn plain_character_is_refused_except_for_ptt() {
        for key in [
            "M", "Shift+M", "Key1", "Numpad5", "Space", "Comma", "Up", "Delete",
        ] {
            assert!(change(|s| s.mute = some(key)).is_err(), "{key}");
            change(|s| s.push_to_talk = some(key)).unwrap();
        }
        for key in ["m", ",", "Shift+?", "é", "Down"] {
            assert!(change(|s| s.next_unread = some(key)).is_err(), "{key}");
        }
        for key in [
            "F13",
            "Mouse4",
            "Ctrl+M",
            "Alt+Left",
            "Win+Numpad5",
            "PageUp",
        ] {
            change(|s| s.mute = some(key)).unwrap();
        }
        for key in ["F5", "Ctrl+;", "Alt+é", "Ctrl++", "Ctrl+Shift+K"] {
            change(|s| s.next_unread = some(key)).unwrap();
        }
        for key in [
            "Escape", "Ctrl+Tab", "Enter", "Ctrl+C", "Ctrl+V", "Ctrl+X", "Ctrl+A", "Ctrl+Z",
        ] {
            assert!(change(|s| s.mute = some(key)).is_err(), "{key}");
            assert!(change(|s| s.push_to_talk = some(key)).is_err(), "{key}");
            assert!(change(|s| s.next_unread = some(key)).is_err(), "{key}");
        }
        for key in ["LControl", "Mouse1", "Nope", "", "Ctrl+"] {
            assert!(change(|s| s.mute = some(key)).is_err(), "{key}");
        }
        for key in ["Mouse4", "Nope", "", "Ctrl+", "ab"] {
            assert!(change(|s| s.next_unread = some(key)).is_err(), "{key}");
        }
    }

    #[test]
    fn a_key_kept_from_before_blocks_nothing() {
        let old = shortcuts(|s| s.push_to_talk = some("Tab"));
        let mut new = old.clone();
        new.mute = some("F13");
        new.check_change(&old).unwrap();
    }

    #[test]
    fn no_key_in_the_logs() {
        #[derive(Clone, Default)]
        struct Buffer(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for Buffer {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                lock(&self.0).extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let buffer = Buffer::default();
        let writer = buffer.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            tracing::trace!("the log works");
            let watched = Watched::default();
            let set = shortcuts(|s| {
                s.push_to_talk = some("F13");
                s.mute = some("Ctrl+M");
            });
            assert!(set.check_change(&Shortcuts::default()).is_ok());
            watched.set(set.global(true));
            let script = Script::new([
                keys(&[]),
                keys(&[F13]),
                keys(&[LControl, M]),
                keys(&[]),
                keys(&[]),
            ]);
            let mut count = 0;
            follow(
                || Some(script),
                &watched,
                |_| {
                    count += 1;
                    if count == 3 {
                        lock(&watched.shared).stop = true;
                    }
                },
            );
            assert_eq!(count, 3);
            capture(
                &mut Script::new([keys(&[]), keys(&[LControl, M])]),
                false,
                Duration::from_secs(1),
            )
            .unwrap();
        });
        let log = String::from_utf8(lock(&buffer.0).clone()).unwrap();
        assert_eq!(log.lines().count(), 1, "{log}");
        assert!(log.contains("the log works"));
    }

    #[test]
    fn the_interface_offers_the_same_defaults() {
        let page = include_str!("../../src/shortcuts.ts");
        let Value::Object(defaults) = serde_json::to_value(Shortcuts::default()).unwrap() else {
            panic!("not an object");
        };
        assert_eq!(defaults.len(), 10);
        for (name, key) in defaults {
            assert!(page.contains(&format!("  {name}: {key},")), "{name}: {key}");
        }
    }
    use serde_json::Value;
}
