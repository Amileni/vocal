//! Rate limits over a sliding window. Per sender and per second: 250 datagrams, 30 control
//! messages.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Datagrams accepted from one sender in any sliding second (`docs/spec/03-protocol.md`).
pub const MAX_DATAGRAMS_PER_SECOND: usize = 250;

/// Control messages accepted from one session in any sliding second (`docs/spec/06-security.md`).
pub const MAX_CONTROL_PER_SECOND: usize = 30;

const WINDOW: Duration = Duration::from_secs(1);

/// Times of the items accepted during the window, a second by default. Refused items are not counted.
#[derive(Debug)]
pub struct RateWindow {
    accepted: VecDeque<Instant>,
    max: usize,
    window: Duration,
}

impl Default for RateWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl RateWindow {
    /// The datagram limit.
    pub fn new() -> Self {
        Self::with_max(MAX_DATAGRAMS_PER_SECOND)
    }

    /// At most `max` items in any sliding second.
    pub fn with_max(max: usize) -> Self {
        Self::over(WINDOW, max)
    }

    /// At most `max` items in any sliding `window`.
    pub fn over(window: Duration, max: usize) -> Self {
        Self {
            accepted: VecDeque::with_capacity(max),
            max,
            window,
        }
    }

    /// Whether no accepted item is left in the window.
    pub fn is_idle(&self, now: Instant) -> bool {
        self.accepted
            .back()
            .is_none_or(|&last| now.saturating_duration_since(last) >= self.window)
    }

    /// Whether an item arriving at `now` is accepted.
    pub fn allow(&mut self, now: Instant) -> bool {
        while let Some(&oldest) = self.accepted.front() {
            if now.saturating_duration_since(oldest) < self.window {
                break;
            }
            self.accepted.pop_front();
        }
        if self.accepted.len() >= self.max {
            return false;
        }
        self.accepted.push_back(now);
        true
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn rate_window_drops_251st_packet() {
        let t0 = Instant::now();
        let mut window = RateWindow::new();
        for _ in 0..250 {
            assert!(window.allow(t0));
        }
        assert!(!window.allow(t0));
        assert!(!window.allow(t0 + Duration::from_millis(999)));
        // One second later the first packets leave the window.
        assert!(window.allow(t0 + Duration::from_secs(1)));
    }

    #[test]
    fn window_slides() {
        let t0 = Instant::now();
        let half = t0 + Duration::from_millis(500);
        let mut window = RateWindow::new();
        for _ in 0..125 {
            assert!(window.allow(t0));
        }
        for _ in 0..125 {
            assert!(window.allow(half));
        }
        assert!(!window.allow(half));
        // At t0 + 1 s only the second half is still counted: 125 more fit.
        let later = t0 + Duration::from_secs(1);
        for _ in 0..125 {
            assert!(window.allow(later));
        }
        assert!(!window.allow(later));
    }

    #[test]
    fn control_window_allows_30() {
        let t0 = Instant::now();
        let mut window = RateWindow::with_max(MAX_CONTROL_PER_SECOND);
        for _ in 0..30 {
            assert!(window.allow(t0));
        }
        assert!(!window.allow(t0 + Duration::from_millis(10)));
        assert!(window.allow(t0 + Duration::from_secs(1)));
    }

    #[test]
    fn refused_packets_do_not_count() {
        let t0 = Instant::now();
        let mut window = RateWindow::new();
        for _ in 0..250 {
            window.allow(t0);
        }
        for _ in 0..1000 {
            assert!(!window.allow(t0 + Duration::from_millis(500)));
        }
        assert!(window.allow(t0 + Duration::from_secs(1)));
    }
}
