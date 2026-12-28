//! QUIC connection, session, voice pipeline and end-to-end encrypted chat for vocal clients.
//! No UI.

mod chat;
mod connection;
mod error;
mod events;
mod files;
mod identity;
mod pipeline;
mod profiles;
mod sim;
mod sounds;
mod sync;
mod transmit;
mod trust;
mod volume;

pub use chat::{ChatBody, ChatItem, ChatOptions, ChatPage, Draft, IdentityStatus};
pub use connection::{Client, ConnectOptions, Credentials, VoiceSender, backoff, server_host};
pub use error::ClientError;
pub use events::ClientEvent;
pub use files::{OutgoingFile, Progress, ReceivedFile};
pub use identity::PasswordStatus;
pub use pipeline::{Pipeline, PipelineOptions, VoiceInput};
pub use profiles::{ProfileChange, avatar_hash};
pub use sim::LossSim;
pub use sounds::SoundMix;
pub use transmit::TransmitMode;
pub use trust::{ServerTrust, fingerprint, fingerprint_hex, parse_fingerprint};
pub use vocal_e2e::media::{Crop, Preview, is_valid_avatar, prepare_avatar};
pub use vocal_e2e::{E2eError, MembershipChange, RecoveryPhrase, Sender};
pub use vocal_protocol::pacing::Pacer;
pub use volume::MAX_USER_VOLUME;
