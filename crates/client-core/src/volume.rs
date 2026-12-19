//! Local volume of each user, kept across reconnections.

use std::collections::HashMap;

use vocal_protocol::pb;

/// Highest local volume: +6 dB.
pub const MAX_USER_VOLUME: f32 = 2.0;

/// Session → user, and user → volume. Sessions change on reconnection; users do not.
#[derive(Default)]
pub(crate) struct Volumes {
    users: HashMap<u32, u64>,
    gains: HashMap<u64, f32>,
}

impl Volumes {
    /// `0.0` mutes, `1.0` is unchanged; clamped to `[0, MAX_USER_VOLUME]`. NaN is ignored.
    pub(crate) fn set(&mut self, user_id: u64, gain: f32) {
        if gain.is_nan() {
            return;
        }
        let gain = gain.clamp(0.0, MAX_USER_VOLUME);
        if gain == 1.0 {
            self.gains.remove(&user_id);
        } else {
            self.gains.insert(user_id, gain);
        }
    }

    /// The gain of a speaker, by session id: 1.0 when unknown.
    pub(crate) fn gain(&self, session_id: u32) -> f32 {
        self.users
            .get(&session_id)
            .and_then(|user| self.gains.get(user))
            .copied()
            .unwrap_or(1.0)
    }

    /// A full state replaces every session; returns the sessions known before. After a
    /// reconnection a session id can come back for another user, or for the same user with a
    /// new stream, so none of them is kept.
    pub(crate) fn state(&mut self, state: &pb::ServerState) -> Vec<u32> {
        let old = std::mem::take(&mut self.users);
        self.users = state
            .members
            .iter()
            .filter(|m| m.connected)
            .map(|m| (m.session_id, m.user_id))
            .collect();
        old.into_keys().collect()
    }

    /// One member changed; returns whether its session is gone.
    pub(crate) fn member(&mut self, member: &pb::VoiceState) -> bool {
        if member.connected {
            self.users.insert(member.session_id, member.user_id);
            false
        } else {
            self.users.remove(&member.session_id);
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(session_id: u32, user_id: u64, connected: bool) -> pb::VoiceState {
        pb::VoiceState {
            session_id,
            user_id,
            connected,
            ..pb::VoiceState::default()
        }
    }

    #[test]
    fn volume_follows_the_user_across_sessions() {
        let mut volumes = Volumes::default();
        volumes.set(7, 0.5);
        volumes.member(&member(1, 7, true));
        assert_eq!(volumes.gain(1), 0.5);
        assert_eq!(volumes.gain(2), 1.0);
        let gone = volumes.state(&pb::ServerState {
            members: vec![member(9, 7, true), member(1, 8, true)],
            ..pb::ServerState::default()
        });
        assert_eq!(gone, vec![1]);
        assert_eq!(volumes.gain(1), 1.0, "session 1 is another user now");
        volumes.state(&pb::ServerState {
            members: vec![member(9, 7, true)],
            ..pb::ServerState::default()
        });
        assert_eq!(volumes.gain(1), 1.0);
        assert_eq!(volumes.gain(9), 0.5);
        assert!(volumes.member(&member(9, 7, false)));
        assert_eq!(volumes.gain(9), 1.0);
    }

    #[test]
    fn volume_is_clamped() {
        let mut volumes = Volumes::default();
        volumes.member(&member(1, 7, true));
        volumes.set(7, 5.0);
        assert_eq!(volumes.gain(1), MAX_USER_VOLUME);
        volumes.set(7, -1.0);
        assert_eq!(volumes.gain(1), 0.0);
        volumes.set(7, f32::NAN);
        assert_eq!(volumes.gain(1), 0.0);
    }
}
