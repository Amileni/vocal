//! QUIC connection, session and voice pipeline for vocal clients. No UI.

mod connection;
mod error;
mod events;
mod trust;

pub use connection::{Client, ConnectOptions, backoff};
pub use error::ClientError;
pub use events::ClientEvent;
pub use trust::{ServerTrust, fingerprint, fingerprint_hex};
