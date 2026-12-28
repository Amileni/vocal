//! What the client reports to the application.

use bytes::Bytes;
use vocal_e2e::MembershipChange;
use vocal_protocol::{VoiceHeader, pb};

use crate::{ChatItem, ClientError, IdentityStatus};

/// Events, in the order they happen. The first one after [`Client::connect`] is
/// [`ClientEvent::State`].
///
/// [`Client::connect`]: crate::Client::connect
#[derive(Debug)]
pub enum ClientEvent {
    /// Full server state: after connecting and after each reconnection. Session ids change on
    /// reconnection, so it replaces everything known before.
    State(pb::ServerState),
    /// Right after the first `State` of a password login: the session token, to keep for the
    /// next start. Reconnections already use it.
    TokenIssued(Vec<u8>),
    /// One member changed (`connected = false`: the session is gone).
    Member(pb::VoiceState),
    /// Someone removed this client from its voice channel; it does not join again by itself.
    /// Removed from the server: [`ClientEvent::Disconnected`] with [`ClientError::Kicked`].
    Kicked {
        /// Display name of who did it.
        by: String,
    },
    /// A relayed voice packet. Dropped, never queued, when the application falls behind.
    Voice {
        speaker: u32,
        header: VoiceHeader,
        payload: Bytes,
    },
    /// A remote speaker started (first packet) or stopped (end of talk, or 300 ms without
    /// packets) speaking. Only while the pipeline plays; dropped when the application falls
    /// behind.
    Speaking {
        session_id: u32,
        active: bool,
    },
    /// The local microphone, after processing: whether the voice activity detector hears
    /// speech, whether the microphone is transmitted (with push-to-talk: the key is held),
    /// and the level compared with the detector's threshold (dBFS). On each change and at
    /// most every 50 ms otherwise, while the pipeline captures; dropped when the application
    /// falls behind.
    LocalActivity {
        speaking: bool,
        sending: bool,
        level_db: f32,
    },
    /// The connection was lost; attempts follow the reconnection schedule.
    Reconnecting,
    /// Connected again, and back in the voice channel if the client was in one.
    Reconnected,
    /// Final: no more attempts. The event channel closes after this.
    Disconnected(ClientError),
    /// A message, new or in a new version (edited): replaces what is shown for its id.
    Chat(ChatItem),
    ChatDeleted {
        channel_id: u64,
        message_id: u64,
    },
    /// Unread messages of others in a channel, and how many mention this user: after the
    /// catch-up, on new messages and when the read position moves on any device of the
    /// account.
    Unread {
        channel_id: u64,
        count: u32,
        mentions: u32,
    },
    /// A device joined or left the channel's encrypted group: shown in the channel.
    Membership {
        channel_id: u64,
        change: MembershipChange,
    },
    /// The account's identity key changed (`ResetIdentity`): warn in its channels; sending
    /// where it is waits for [`Client::accept_identity_change`]. For this user's own account,
    /// [`ClientEvent::IdentityNeeded`] follows.
    ///
    /// [`Client::accept_identity_change`]: crate::Client::accept_identity_change
    IdentityChanged {
        user_id: u64,
    },
    /// The chat waits for the user: create, recover or reset the identity.
    IdentityNeeded(IdentityStatus),
    /// After each connection: caught up, in every visible channel's group.
    ChatReady,
    /// Someone types in a channel; show it for 5 s.
    Typing {
        channel_id: u64,
        user_id: u64,
    },
}
