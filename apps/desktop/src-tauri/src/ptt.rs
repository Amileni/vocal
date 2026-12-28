//! Reads the keyboard and the mouse buttons for the shortcuts that work everywhere
//! ([`crate::shortcuts`], decision D7): polled every 5 ms with `device_query`, so a key is seen
//! while another application has the focus and is not taken away from it.

use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use device_query::{DeviceQuery, DeviceState, Keycode};

/// How often the keyboard and mouse are read.
pub const POLL: Duration = Duration::from_millis(5);

/// A key or mouse button.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bindings_round_trip() {
        for text in ["F13", "LControl", "Space", "Mouse4", "Mouse5"] {
            let binding: Binding = text.parse().unwrap();
            assert_eq!(binding.to_string(), text);
        }
        assert!("Mouse0".parse::<Binding>().is_err());
        assert!("Nope".parse::<Binding>().is_err());
    }
}
