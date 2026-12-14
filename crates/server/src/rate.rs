//! Per-sender datagram rate limit: 250 in any sliding second.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Datagrams accepted from one sender in any sliding second (`docs/spec/03-protocol.md`).
pub const MAX_DATAGRAMS_PER_SECOND: usize = 250;

const WINDOW: Duration = Duration::from_secs(1);

/// Times of the datagrams accepted during the last second. Refused datagrams are not counted.
#[derive(Debug)]
pub struct RateWindow {
    accepted: VecDeque<Instant>,
}

impl Default for RateWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl RateWindow {
    pub fn new() -> Self {
        Self {
            accepted: VecDeque::with_capacity(MAX_DATAGRAMS_PER_SECOND),
        }
    }

    /// Whether a datagram arriving at `now` may be relayed.
    pub fn allow(&mut self, now: Instant) -> bool {
        while let Some(&oldest) = self.accepted.front() {
            if now.saturating_duration_since(oldest) < WINDOW {
                break;
            }
            self.accepted.pop_front();
        }
        if self.accepted.len() >= MAX_DATAGRAMS_PER_SECOND {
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
