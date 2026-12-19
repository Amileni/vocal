//! Login attempts: 5 failures per minute per (IP, username), then refusal
//! (`docs/spec/06-security.md`).

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::time::{Duration, Instant};

/// Failures allowed per (IP, username) in any sliding minute.
pub const MAX_FAILURES: usize = 5;
const WINDOW: Duration = Duration::from_secs(60);
/// Pairs tracked before expired entries are swept.
const SWEEP_ABOVE: usize = 10_000;

/// Recent failed logins per (IP, username).
#[derive(Debug, Default)]
pub struct LoginLimiter {
    failures: HashMap<(IpAddr, String), VecDeque<Instant>>,
}

impl LoginLimiter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether this pair may try to log in at `now`.
    pub fn allows(&mut self, ip: IpAddr, username: &str, now: Instant) -> bool {
        let key = (ip, username.to_ascii_lowercase());
        match self.failures.get_mut(&key) {
            Some(times) => {
                expire(times, now);
                times.len() < MAX_FAILURES
            }
            None => true,
        }
    }

    /// Counts a failed login of this pair at `now`.
    pub fn record_failure(&mut self, ip: IpAddr, username: &str, now: Instant) {
        if self.failures.len() >= SWEEP_ABOVE {
            self.failures.retain(|_, times| {
                expire(times, now);
                !times.is_empty()
            });
        }
        let times = self
            .failures
            .entry((ip, username.to_ascii_lowercase()))
            .or_default();
        expire(times, now);
        if times.len() < MAX_FAILURES {
            times.push_back(now);
        }
    }

    /// Pairs currently tracked.
    pub fn len(&self) -> usize {
        self.failures.len()
    }

    pub fn is_empty(&self) -> bool {
        self.failures.is_empty()
    }
}

fn expire(times: &mut VecDeque<Instant>, now: Instant) {
    while times
        .front()
        .is_some_and(|&t| now.saturating_duration_since(t) >= WINDOW)
    {
        times.pop_front();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const IP: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 1));
    const OTHER_IP: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 2));

    #[test]
    fn sixth_failure_in_a_minute_is_refused() {
        let t0 = Instant::now();
        let mut limiter = LoginLimiter::new();
        for i in 0..5 {
            assert!(limiter.allows(IP, "alice", t0), "attempt {i}");
            limiter.record_failure(IP, "alice", t0);
        }
        assert!(!limiter.allows(IP, "alice", t0 + Duration::from_secs(59)));
        assert!(!limiter.allows(IP, "ALICE", t0), "case does not matter");
        // Other pairs are unaffected.
        assert!(limiter.allows(IP, "bob", t0));
        assert!(limiter.allows(OTHER_IP, "alice", t0));
        // A minute later the window has moved on.
        assert!(limiter.allows(IP, "alice", t0 + Duration::from_secs(60)));
    }

    #[test]
    fn expired_pairs_are_swept() {
        let t0 = Instant::now();
        let mut limiter = LoginLimiter::new();
        for i in 0..SWEEP_ABOVE {
            limiter.record_failure(IP, &format!("user{i}"), t0);
        }
        assert_eq!(limiter.len(), SWEEP_ABOVE);
        limiter.record_failure(IP, "late", t0 + WINDOW);
        assert_eq!(limiter.len(), 1);
    }
}
