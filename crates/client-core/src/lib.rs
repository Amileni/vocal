//! QUIC connection, session and voice pipeline for vocal clients. No UI.

mod connection;
mod error;
mod events;
mod pipeline;
mod sim;
mod trust;

pub use connection::{Client, ConnectOptions, Credentials, VoiceSender, backoff, server_host};
pub use error::ClientError;
pub use events::ClientEvent;
pub use pipeline::{Pipeline, PipelineOptions, VoiceInput};
pub use sim::LossSim;
pub use trust::{ServerTrust, fingerprint, fingerprint_hex, parse_fingerprint};
