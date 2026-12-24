//! What the interface shows, kept on the Rust side: a window that was hidden, or a webview
//! that loaded after the start from Windows signed in, takes it with `current_view` instead
//! of waiting for the next full state. The menu of the notification area reads the user's own
//! voice state from it.

use crate::commands::{ChannelView, MemberView, UiEvent};

#[derive(Debug, Default)]
pub struct View {
    state: Option<State>,
}

#[derive(Debug, Clone)]
struct State {
    session_id: Option<u32>,
    can_invite: bool,
    can_kick: bool,
    can_manage_channels: bool,
    channels: Vec<ChannelView>,
    members: Vec<MemberView>,
}

impl View {
    /// Follows an event on its way to the interface.
    pub fn apply(&mut self, event: &UiEvent) {
        match event {
            UiEvent::State {
                session_id,
                can_invite,
                can_kick,
                can_manage_channels,
                channels,
                members,
                new_connection: _,
            } => {
                self.state = Some(State {
                    session_id: *session_id,
                    can_invite: *can_invite,
                    can_kick: *can_kick,
                    can_manage_channels: *can_manage_channels,
                    channels: channels.clone(),
                    members: members.clone(),
                });
            }
            UiEvent::Member { member } => {
                if let Some(state) = &mut self.state {
                    state.members.retain(|m| m.session_id != member.session_id);
                    if member.connected {
                        state.members.push(member.clone());
                    }
                }
            }
            UiEvent::Reconnected { session_id } => {
                if let Some(state) = &mut self.state {
                    state.session_id = *session_id;
                }
            }
            UiEvent::Disconnected { .. } => self.state = None,
            UiEvent::Speaking { .. }
            | UiEvent::LocalActivity { .. }
            | UiEvent::Reconnecting
            | UiEvent::Kicked { .. }
            | UiEvent::AudioUnavailable { .. }
            | UiEvent::Chat { .. }
            | UiEvent::Message { .. }
            | UiEvent::MessageDeleted { .. }
            | UiEvent::Unread { .. }
            | UiEvent::Typing { .. }
            | UiEvent::Upload { .. }
            | UiEvent::Membership { .. }
            | UiEvent::IdentityChanged { .. }
            | UiEvent::OpenChat { .. } => {}
        }
    }

    /// Forgets everything (signed out).
    pub fn clear(&mut self) {
        self.state = None;
    }

    /// The full state as one event, or `None` when signed out.
    pub fn snapshot(&self) -> Option<UiEvent> {
        self.state.as_ref().map(|s| UiEvent::State {
            session_id: s.session_id,
            can_invite: s.can_invite,
            can_kick: s.can_kick,
            can_manage_channels: s.can_manage_channels,
            new_connection: true,
            channels: s.channels.clone(),
            members: s.members.clone(),
        })
    }

    /// The user's own `(muted, deafened)`, once the session is known.
    pub fn own_voice(&self) -> Option<(bool, bool)> {
        let state = self.state.as_ref()?;
        let me = state.session_id?;
        state
            .members
            .iter()
            .find(|m| m.session_id == me)
            .map(|m| (m.muted, m.deafened))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(session_id: u32, muted: bool, connected: bool) -> MemberView {
        MemberView {
            session_id,
            user_id: u64::from(session_id) + 100,
            display_name: format!("user{session_id}"),
            channel_id: 0,
            muted,
            deafened: false,
            connected,
        }
    }

    fn state(members: Vec<MemberView>) -> UiEvent {
        UiEvent::State {
            session_id: Some(1),
            can_invite: true,
            can_kick: true,
            can_manage_channels: false,
            new_connection: true,
            channels: Vec::new(),
            members,
        }
    }

    #[test]
    fn follows_state_and_member_changes() {
        let mut view = View::default();
        assert!(view.snapshot().is_none());
        view.apply(&state(vec![member(1, false, true), member(2, false, true)]));
        view.apply(&UiEvent::Member {
            member: member(1, true, true),
        });
        view.apply(&UiEvent::Member {
            member: member(2, false, false),
        });
        view.apply(&UiEvent::Member {
            member: member(3, false, true),
        });
        let Some(UiEvent::State {
            session_id,
            members,
            can_invite,
            can_kick,
            ..
        }) = view.snapshot()
        else {
            panic!("no state");
        };
        assert_eq!(session_id, Some(1));
        assert!(can_invite && can_kick);
        let mut ids: Vec<u32> = members.iter().map(|m| m.session_id).collect();
        ids.sort_unstable();
        assert_eq!(ids, [1, 3]);
        assert_eq!(view.own_voice(), Some((true, false)));
    }

    #[test]
    fn reconnection_changes_the_own_session() {
        let mut view = View::default();
        view.apply(&state(vec![member(1, false, true), member(5, true, true)]));
        view.apply(&UiEvent::Reconnected {
            session_id: Some(5),
        });
        assert_eq!(view.own_voice(), Some((true, false)));
    }

    #[test]
    fn disconnection_forgets_everything() {
        let mut view = View::default();
        view.apply(&state(vec![member(1, false, true)]));
        view.apply(&UiEvent::Disconnected {
            reason: "closed".to_owned(),
        });
        assert!(view.snapshot().is_none());
        assert_eq!(view.own_voice(), None);
    }
}
