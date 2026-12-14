//! Protocol types, framing and voice header for vocal. No I/O.

/// Version of the control and voice protocol. An incompatible change bumps it and [`ALPN`].
pub const PROTOCOL_VERSION: u32 = 1;

/// ALPN identifier negotiated on the QUIC connection.
pub const ALPN: &[u8] = b"vocal/1";

/// Messages generated from `proto/vocal.proto` (package `vocal.v1`).
#[allow(clippy::all, clippy::pedantic, missing_docs)]
pub mod pb {
    include!(concat!(env!("OUT_DIR"), "/vocal.v1.rs"));
}
