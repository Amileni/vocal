//! Who hears whom: channel membership and deafened members.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

/// Channel membership. Each member's recipient list is kept as an immutable `Arc`, rebuilt
/// whenever its channel changes, so the relay only clones a pointer.
#[derive(Debug, Default)]
pub struct Router {
    /// Members of each channel, in join order.
    channels: BTreeMap<u64, Vec<u32>>,
    channel_of: HashMap<u32, u64>,
    deafened: HashSet<u32>,
    recipients: HashMap<u32, Arc<[u32]>>,
    empty: Arc<[u32]>,
}

impl Router {
    /// Puts `session` in `channel`, leaving its previous channel.
    pub fn join(&mut self, session: u32, channel: u64) {
        if self.channel_of.get(&session) == Some(&channel) {
            return;
        }
        self.leave(session);
        self.channels.entry(channel).or_default().push(session);
        self.channel_of.insert(session, channel);
        self.rebuild(channel);
    }

    /// Removes `session` from its channel, if any.
    pub fn leave(&mut self, session: u32) {
        let Some(channel) = self.channel_of.remove(&session) else {
            return;
        };
        if let Some(members) = self.channels.get_mut(&channel) {
            members.retain(|&m| m != session);
            if members.is_empty() {
                self.channels.remove(&channel);
            }
        }
        self.recipients.remove(&session);
        self.rebuild(channel);
    }

    /// A deafened member receives nothing but can still be heard.
    pub fn set_deafened(&mut self, session: u32, deafened: bool) {
        let changed = if deafened {
            self.deafened.insert(session)
        } else {
            self.deafened.remove(&session)
        };
        if let (true, Some(&channel)) = (changed, self.channel_of.get(&session)) {
            self.rebuild(channel);
        }
    }

    /// Drops everything known about `session` (disconnection).
    pub fn forget(&mut self, session: u32) {
        self.leave(session);
        self.deafened.remove(&session);
    }

    pub fn channel_of(&self, session: u32) -> Option<u64> {
        self.channel_of.get(&session).copied()
    }

    /// Members of the sender's channel, without the sender and without deafened members.
    pub fn recipients(&self, sender: u32) -> Arc<[u32]> {
        self.recipients
            .get(&sender)
            .cloned()
            .unwrap_or_else(|| self.empty.clone())
    }

    fn rebuild(&mut self, channel: u64) {
        let Some(members) = self.channels.get(&channel) else {
            return;
        };
        for &member in members {
            let list: Arc<[u32]> = members
                .iter()
                .copied()
                .filter(|&m| m != member && !self.deafened.contains(&m))
                .collect();
            self.recipients.insert(member, list);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sorted(ids: std::sync::Arc<[u32]>) -> Vec<u32> {
        let mut ids = ids.to_vec();
        ids.sort_unstable();
        ids
    }

    #[test]
    fn recipients_are_the_other_members_of_the_channel() {
        let mut router = Router::default();
        router.join(1, 10);
        router.join(2, 10);
        router.join(3, 10);
        router.join(4, 20);
        assert_eq!(sorted(router.recipients(1)), [2, 3]);
        assert_eq!(sorted(router.recipients(4)), Vec::<u32>::new());
        assert_eq!(router.channel_of(4), Some(20));
    }

    #[test]
    fn deafened_members_are_not_recipients() {
        let mut router = Router::default();
        router.join(1, 10);
        router.join(2, 10);
        router.join(3, 10);
        router.set_deafened(2, true);
        assert_eq!(sorted(router.recipients(1)), [3]);
        // A deafened member can still be heard.
        assert_eq!(sorted(router.recipients(2)), [1, 3]);
        router.set_deafened(2, false);
        assert_eq!(sorted(router.recipients(1)), [2, 3]);
    }

    #[test]
    fn moving_and_leaving_update_recipients() {
        let mut router = Router::default();
        router.join(1, 10);
        router.join(2, 10);
        router.join(2, 20);
        assert_eq!(sorted(router.recipients(1)), Vec::<u32>::new());
        router.join(3, 20);
        assert_eq!(sorted(router.recipients(2)), [3]);
        router.leave(3);
        assert_eq!(sorted(router.recipients(2)), Vec::<u32>::new());
        assert_eq!(router.channel_of(3), None);
        assert_eq!(sorted(router.recipients(3)), Vec::<u32>::new());
    }

    #[test]
    fn deafened_state_survives_a_move() {
        let mut router = Router::default();
        router.set_deafened(2, true);
        router.join(1, 10);
        router.join(2, 10);
        assert_eq!(sorted(router.recipients(1)), Vec::<u32>::new());
        router.forget(2);
        router.join(2, 10);
        assert_eq!(sorted(router.recipients(1)), [2]);
    }
}
