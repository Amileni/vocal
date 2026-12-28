use vocal_audio::AudioError;
use vocal_e2e::E2eError;
use vocal_protocol::{ProtocolError, pb};

use crate::IdentityStatus;
use crate::trust::fingerprint_hex;

/// Errors of the client library.
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("invalid server address {0:?}: expected host:port")]
    Address(String),
    #[error("cannot resolve {server}: {source}")]
    Resolve {
        server: String,
        #[source]
        source: std::io::Error,
    },
    #[error("TLS configuration: {0}")]
    TlsConfig(String),
    #[error("cannot open the QUIC endpoint: {0}")]
    Endpoint(#[source] std::io::Error),
    #[error("cannot connect: {0}")]
    Connect(#[from] quinn::ConnectError),
    #[error("connection failed: {0}")]
    Connection(#[from] quinn::ConnectionError),
    #[error("the server certificate does not match the pinned fingerprint (server presented {})", fingerprint_hex(.actual))]
    FingerprintMismatch { actual: [u8; 32] },
    #[error("server certificate rejected: {0}")]
    Certificate(rustls::Error),
    #[error("authentication refused: {0}")]
    AuthFailed(String),
    #[error("{0} removed you from the server")]
    Kicked(String),
    #[error("the server does not support this protocol version")]
    UnsupportedVersion,
    #[error("server error {code:?}: {message}")]
    Server {
        code: pb::ErrorCode,
        message: String,
    },
    #[error("protocol error: {0}")]
    Protocol(#[from] ProtocolError),
    #[error("unexpected message from the server: {0}")]
    Unexpected(&'static str),
    #[error("cannot read the control stream: {0}")]
    Read(#[from] quinn::ReadError),
    #[error("cannot write to the control stream: {0}")]
    Write(#[from] quinn::WriteError),
    #[error("cannot send voice: {0}")]
    Datagram(#[from] quinn::SendDatagramError),
    #[error("timed out")]
    Timeout,
    #[error("not connected")]
    NotConnected,
    #[error("connection lost")]
    ConnectionLost,
    #[error("audio: {0}")]
    Audio(#[from] AudioError),
    #[error("the chat is not enabled on this client")]
    ChatDisabled,
    #[error("the chat needs this device's identity first ({0:?})")]
    IdentityNotReady(IdentityStatus),
    #[error("this recovery phrase is not the account's")]
    WrongPhrase,
    #[error("wrong chat password")]
    WrongChatPassword,
    /// The password opened the sealed secret, which is not the registered identity's.
    #[error("the secret the server keeps does not match the account's identity")]
    WrongSealedSecret,
    #[error("this device needs the current chat password")]
    CurrentPasswordNeeded,
    #[error("this account has no chat password yet, only a recovery phrase")]
    NoChatPassword,
    #[error("the chat password must differ from the account password, which the server receives")]
    SamePassword,
    #[error("the server is too old for the chat password: it must be updated first")]
    NoPasswordSupport,
    #[error("the server is too old for profiles: it must be updated first")]
    NoProfileSupport,
    #[error("the server gave a profile picture that cannot be shown")]
    BadAvatar,
    #[error("the server kept refusing the change: other changes won the race")]
    Conflict,
    #[error("message {0} is unknown on this device, or not this account's")]
    UnknownMessage(u64),
    #[error("encryption: {0}")]
    E2e(#[from] E2eError),
}

impl ClientError {
    /// Errors that stop reconnection: retrying cannot succeed without the user.
    pub fn is_final(&self) -> bool {
        matches!(
            self,
            ClientError::AuthFailed(_)
                | ClientError::Kicked(_)
                | ClientError::UnsupportedVersion
                | ClientError::FingerprintMismatch { .. }
        )
    }
}
