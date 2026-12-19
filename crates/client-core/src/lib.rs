//! QUIC connection, session and voice pipeline for vocal clients. No UI.

mod connection;
mod error;
mod events;
mod pipeline;
mod sim;
mod transmit;
mod trust;
mod volume;

pub use connection::{Client, ConnectOptions, Credentials, VoiceSender, backoff, server_host};
pub use error::ClientError;
pub use events::ClientEvent;
pub use pipeline::{Pipeline, PipelineOptions, VoiceInput};
pub use sim::LossSim;
pub use transmit::TransmitMode;
pub use trust::{ServerTrust, fingerprint, fingerprint_hex, parse_fingerprint};
pub use volume::MAX_USER_VOLUME;
