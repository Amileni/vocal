//! Key backups: what a device learnt about a message, sealed with the account's backup key
//! (AES-256-GCM, associated data: message id then channel id, big-endian).

use std::fmt;

use prost::Message;
use vocal_protocol::pb;
use zeroize::Zeroizing;

use crate::content::{open, seal};
use crate::{E2eError, random};

/// Derived from the account secret; seals the account's key backups.
#[derive(Clone)]
pub struct BackupKey(Zeroizing<[u8; 32]>);

impl BackupKey {
    /// A key kept by the application (in its encrypted local store) since the account secret gave it.
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(Zeroizing::new(bytes))
    }

    /// The raw key, to keep in the encrypted local store: never anywhere else.
    pub fn to_bytes(&self) -> Zeroizing<[u8; 32]> {
        self.0.clone()
    }

    /// A random key, for tests; accounts derive theirs from their secret.
    pub fn generate() -> Result<Self, E2eError> {
        let mut key = Zeroizing::new([0u8; 32]);
        random::fill(key.as_mut())?;
        Ok(Self(key))
    }

    /// A public name for this key (BLAKE3 keyed derivation), safe to print or compare.
    pub fn fingerprint(&self) -> [u8; 32] {
        blake3::derive_key("vocal backup key fingerprint v1", self.0.as_slice())
    }
}

impl fmt::Debug for BackupKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("BackupKey(redacted)")
    }
}

fn associated_data(message_id: u64, channel_id: u64) -> [u8; 16] {
    let mut aad = [0u8; 16];
    aad[..8].copy_from_slice(&message_id.to_be_bytes());
    aad[8..].copy_from_slice(&channel_id.to_be_bytes());
    aad
}

pub fn seal_backup(
    key: &BackupKey,
    message_id: u64,
    channel_id: u64,
    payload: &pb::KeyBackupPayload,
) -> Result<Vec<u8>, E2eError> {
    let plain = Zeroizing::new(payload.encode_to_vec());
    seal(&key.0, &plain, &associated_data(message_id, channel_id))
}

/// Opens a backup; one moved to another message or channel fails.
pub fn open_backup(
    key: &BackupKey,
    message_id: u64,
    channel_id: u64,
    sealed: &[u8],
) -> Result<pb::KeyBackupPayload, E2eError> {
    let plain = open(&key.0, sealed, &associated_data(message_id, channel_id))?;
    pb::KeyBackupPayload::decode(plain.as_slice()).map_err(|_| E2eError::Malformed)
}
