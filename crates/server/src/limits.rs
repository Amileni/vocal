//! Login attempts: 5 failures per minute per (IP, username), then refusal
//! (`docs/spec/06-security.md`).
//!
//! An attempt is reserved before the password is checked, under the same lock as the check,
//! so attempts sent in parallel cannot all pass before the first failure is counted. A
//! successful login gives its reservation back.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::time::{Duration, Instant};

/// Failures allowed per (IP, username) in any sliding minute.
pub const MAX_FAILURES: usize = 5;
const WINDOW: Duration = Duration::from_secs(60);
/// Pairs tracked before expired entries are swept.
const SWEEP_ABOVE: usize = 10_000;

/// Recent failed logins per (IP, username).
#[derive(Debug)]
pub struct LoginLimiter {
    failures: HashMap<(IpAddr, String), VecDeque<Instant>>,
    max: usize,
}

impl Default for LoginLimiter {
    fn default() -> Self {
        Self::new()
    }
}

impl LoginLimiter {
    /// 5 attempts per minute, for logins.
    pub fn new() -> Self {
        Self::with_max(MAX_FAILURES)
    }

    /// `max` attempts per minute.
    pub fn with_max(max: usize) -> Self {
        Self {
            failures: HashMap::new(),
            max,
        }
    }

    /// Reserves an attempt for this pair at `now`: `false` (nothing reserved) once 5 attempts
    /// are counted in the last minute. The reservation counts as a failure unless
    /// [`LoginLimiter::succeeded`] gives it back.
    pub fn try_begin(&mut self, ip: IpAddr, username: &str, now: Instant) -> bool {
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
        if times.len() >= self.max {
            return false;
        }
        times.push_back(now);
        true
    }

    /// Gives back the attempt reserved at `at` by [`LoginLimiter::try_begin`].
    pub fn succeeded(&mut self, ip: IpAddr, username: &str, at: Instant) {
        let key = (ip, username.to_ascii_lowercase());
        if let Some(times) = self.failures.get_mut(&key) {
            if let Some(index) = times.iter().rposition(|&t| t == at) {
                times.remove(index);
            }
            if times.is_empty() {
                self.failures.remove(&key);
            }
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
        // Five attempts reserved at once, before any of them is checked.
        for i in 0..5 {
            assert!(limiter.try_begin(IP, "alice", t0), "attempt {i}");
        }
        assert!(!limiter.try_begin(IP, "alice", t0 + Duration::from_secs(59)));
        assert!(!limiter.try_begin(IP, "ALICE", t0), "case does not matter");
        // Other pairs are unaffected.
        assert!(limiter.try_begin(IP, "bob", t0));
        assert!(limiter.try_begin(OTHER_IP, "alice", t0));
        // A minute later the window has moved on.
        assert!(limiter.try_begin(IP, "alice", t0 + Duration::from_secs(60)));
    }

    #[test]
    fn success_gives_the_attempt_back() {
        let t0 = Instant::now();
        let mut limiter = LoginLimiter::new();
        for i in 0..20u64 {
            let at = t0 + Duration::from_millis(i);
            assert!(limiter.try_begin(IP, "alice", at), "login {i}");
            limiter.succeeded(IP, "alice", at);
        }
        assert!(limiter.is_empty());
    }

    #[test]
    fn expired_pairs_are_swept() {
        let t0 = Instant::now();
        let mut limiter = LoginLimiter::new();
        for i in 0..SWEEP_ABOVE {
            limiter.try_begin(IP, &format!("user{i}"), t0);
        }
        assert_eq!(limiter.len(), SWEEP_ABOVE);
        limiter.try_begin(IP, "late", t0 + WINDOW);
        assert_eq!(limiter.len(), 1);
    }
}
