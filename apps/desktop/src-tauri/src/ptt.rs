//! Global push-to-talk (decision D7): the keyboard and the mouse buttons are polled every
//! 5 ms with `device_query`, so the key is seen while another application has the focus and is
//! not taken away from it.

use std::fmt;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use device_query::{DeviceQuery, DeviceState, Keycode};

/// How often the keyboard and mouse are read.
pub const POLL: Duration = Duration::from_millis(5);

/// A push-to-talk key or mouse button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Binding {
    Key(Keycode),
    /// 1 left, 2 right, 3 middle, 4 and 5 the side buttons.
    Mouse(usize),
}

impl fmt::Display for Binding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Binding::Key(key) => write!(f, "{key}"),
            Binding::Mouse(button) => write!(f, "Mouse{button}"),
        }
    }
}

impl FromStr for Binding {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if let Some(n) = s.strip_prefix("Mouse") {
            return match n.parse::<usize>() {
                Ok(button @ 1..=16) => Ok(Binding::Mouse(button)),
                _ => Err(format!("unknown mouse button {s:?}")),
            };
        }
        Keycode::from_str(s).map(Binding::Key)
    }
}

/// What is held down right now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pressed {
    pub keys: Vec<Keycode>,
    /// Index = button number, as in [`Binding::Mouse`].
    pub buttons: Vec<bool>,
}

impl Pressed {
    pub fn holds(&self, binding: Binding) -> bool {
        match binding {
            Binding::Key(key) => self.keys.contains(&key),
            Binding::Mouse(button) => self.buttons.get(button).copied().unwrap_or(false),
        }
    }

    /// A key or button held here and not in `before`; the left and right mouse buttons are
    /// left out, since they are used to click the "set key" button.
    pub fn new_press(&self, before: &Pressed) -> Option<Binding> {
        if let Some(key) = self.keys.iter().find(|k| !before.keys.contains(k)) {
            return Some(Binding::Key(*key));
        }
        self.buttons
            .iter()
            .enumerate()
            .skip(3)
            .find(|(i, down)| **down && !before.buttons.get(*i).copied().unwrap_or(false))
            .map(|(i, _)| Binding::Mouse(i))
    }
}

/// Where the state is read: the real devices, or a script in tests. Not `Send` (the X11
/// connection is not): it is created on the thread that reads it.
pub trait Input {
    fn read(&mut self) -> Pressed;
}

/// The system's keyboard and mouse.
pub struct Devices(DeviceState);

impl Devices {
    /// `None` where the devices cannot be read (Linux without an X display, macOS without the
    /// accessibility permission).
    pub fn open() -> Option<Self> {
        DeviceState::checked_new().map(Devices)
    }
}

impl Input for Devices {
    fn read(&mut self) -> Pressed {
        Pressed {
            keys: self.0.get_keys(),
            buttons: self.0.get_mouse().button_pressed,
        }
    }
}

/// Turns the binding's state into press and release calls, once each.
pub struct Edge {
    held: bool,
}

impl Edge {
    pub fn new() -> Self {
        Self { held: false }
    }

    /// `Some(pressed)` when the state changed.
    pub fn update(&mut self, binding: Option<Binding>, pressed: &Pressed) -> Option<bool> {
        let now = binding.is_some_and(|b| pressed.holds(b));
        (now != self.held).then(|| {
            self.held = now;
            now
        })
    }
}

impl Default for Edge {
    fn default() -> Self {
        Self::new()
    }
}

/// The binding the watcher follows; changed from the settings without restarting it.
#[derive(Default)]
pub struct Watched(std::sync::Mutex<Option<Binding>>);

impl Watched {
    pub fn set(&self, binding: Option<Binding>) {
        if let Ok(mut b) = self.0.lock() {
            *b = binding;
        }
    }

    fn get(&self) -> Option<Binding> {
        self.0.lock().ok().and_then(|b| *b)
    }
}

/// A thread that polls `input` and calls `on_change(pressed)` on each press and release.
pub struct Watcher {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Watcher {
    /// `open` runs on the new thread; when it gives `None`, push-to-talk stays unavailable.
    pub fn start<I: Input>(
        open: impl FnOnce() -> Option<I> + Send + 'static,
        watched: Arc<Watched>,
        on_change: impl Fn(bool) + Send + 'static,
    ) -> std::io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let thread = std::thread::Builder::new()
            .name("vocal-ptt".to_owned())
            .spawn(move || {
                let Some(mut input) = open() else {
                    tracing::warn!("cannot read the keyboard and mouse: no push-to-talk");
                    return;
                };
                let mut edge = Edge::new();
                while !flag.load(Ordering::Acquire) {
                    if let Some(pressed) = edge.update(watched.get(), &input.read()) {
                        on_change(pressed);
                    }
                    std::thread::sleep(POLL);
                }
            })?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Waits for the next key or side mouse button pressed anywhere, for the "set key" button.
pub fn capture(input: &mut impl Input, timeout: Duration) -> Option<Binding> {
    let deadline = Instant::now() + timeout;
    let mut before = input.read();
    while Instant::now() < deadline {
        std::thread::sleep(POLL);
        let now = input.read();
        if let Some(binding) = now.new_press(&before) {
            return Some(binding);
        }
        before = now;
    }
    None
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use super::*;

    /// Plays back a list of states, then repeats the last one.
    struct Script(VecDeque<Pressed>, Pressed);

    impl Input for Script {
        fn read(&mut self) -> Pressed {
            if let Some(next) = self.0.pop_front() {
                self.1 = next;
            }
            self.1.clone()
        }
    }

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

    #[test]
    fn bindings_round_trip() {
        for text in ["F13", "LControl", "Space", "Mouse4", "Mouse5"] {
            let binding: Binding = text.parse().unwrap();
            assert_eq!(binding.to_string(), text);
        }
        assert!("Mouse0".parse::<Binding>().is_err());
        assert!("Nope".parse::<Binding>().is_err());
    }

    #[test]
    fn edge_reports_each_press_and_release_once() {
        let mut edge = Edge::new();
        let binding = Some(Binding::Key(Keycode::F13));
        assert_eq!(edge.update(binding, &keys(&[])), None);
        assert_eq!(edge.update(binding, &keys(&[Keycode::F13])), Some(true));
        assert_eq!(
            edge.update(binding, &keys(&[Keycode::F13, Keycode::A])),
            None
        );
        assert_eq!(edge.update(binding, &keys(&[Keycode::A])), Some(false));
        // Unbinding while held releases.
        assert_eq!(edge.update(binding, &keys(&[Keycode::F13])), Some(true));
        assert_eq!(edge.update(None, &keys(&[Keycode::F13])), Some(false));
        let side = Some(Binding::Mouse(4));
        assert_eq!(edge.update(side, &mouse(4)), Some(true));
        assert_eq!(edge.update(side, &mouse(5)), Some(false));
    }

    #[test]
    fn watcher_calls_back_on_press_and_release() {
        let script = Script(
            VecDeque::from([
                keys(&[]),
                keys(&[Keycode::F13]),
                keys(&[Keycode::F13]),
                keys(&[]),
            ]),
            Pressed::default(),
        );
        let watched = Arc::new(Watched::default());
        watched.set(Some(Binding::Key(Keycode::F13)));
        let calls = Arc::new(Mutex::new(Vec::new()));
        let sink = calls.clone();
        let watcher = Watcher::start(
            move || Some(script),
            watched,
            move |p| sink.lock().unwrap().push(p),
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(200));
        drop(watcher);
        assert_eq!(*calls.lock().unwrap(), vec![true, false]);
    }

    #[test]
    fn capture_takes_a_new_key_or_side_button() {
        let mut held = Script(
            VecDeque::from([keys(&[Keycode::A]), keys(&[Keycode::A, Keycode::F13])]),
            Pressed::default(),
        );
        // A key already held when capture starts does not count.
        assert_eq!(
            capture(&mut held, Duration::from_secs(1)),
            Some(Binding::Key(Keycode::F13))
        );
        let mut clicks = Script(
            VecDeque::from([Pressed::default(), mouse(1), mouse(4)]),
            Pressed::default(),
        );
        assert_eq!(
            capture(&mut clicks, Duration::from_secs(1)),
            Some(Binding::Mouse(4))
        );
        let mut idle = Script(VecDeque::new(), Pressed::default());
        assert_eq!(capture(&mut idle, Duration::from_millis(50)), None);
    }
}
