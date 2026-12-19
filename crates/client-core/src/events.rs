//! What the client reports to the application.

use bytes::Bytes;
use vocal_protocol::{VoiceHeader, pb};

use crate::ClientError;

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
    /// A relayed voice packet. Dropped, never queued, when the application falls behind.
    Voice {
        speaker: u32,
        header: VoiceHeader,
        payload: Bytes,
    },
    /// A remote speaker started (first packet) or stopped (end of talk, or 300 ms without
    /// packets) speaking. Only while the pipeline plays; dropped when the application falls
    /// behind.
    Speaking { session_id: u32, active: bool },
    /// The local microphone, after processing: whether the voice activity detector hears
    /// speech, and the level it compares with its threshold (dBFS). On each change and at
    /// most every 50 ms otherwise, while the pipeline captures; dropped when the application
    /// falls behind.
    LocalActivity { speaking: bool, level_db: f32 },
    /// The connection was lost; attempts follow the reconnection schedule.
    Reconnecting,
    /// Connected again, and back in the voice channel if the client was in one.
    Reconnected,
    /// Final: no more attempts. The event channel closes after this.
    Disconnected(ClientError),
}
