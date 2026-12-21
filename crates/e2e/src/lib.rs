//! End-to-end encryption of vocal's chat (`docs/spec/06-security.md`): the account identity
//! and its recovery phrase, device certificates, message and file encryption, key backups and
//! safety codes; attachment images (`media`); each device's MLS groups (one per text channel) over the encrypted local
//! store. No I/O besides the local store file.
//!
//! Every secret is zeroized when dropped and prints as `redacted`.

mod backup;
mod cert;
mod content;
mod error;
mod identity;
pub mod media;
mod mls;
mod phrase;
mod random;
mod safety;
mod storage_provider;
mod store;

pub use backup::{BackupKey, open_backup, seal_backup};
pub use cert::{certificate_message, verify_certificate};
pub use content::{
    ContentKey, MAX_CIPHERTEXT, MAX_TEXT_CHARS, NONCE_LEN, TAG_LEN, body_hash, decrypt_blob,
    decrypt_content, encrypt_blob, encrypt_content,
};
pub use error::E2eError;
pub use identity::IdentityKey;
pub use mls::{
    CIPHERSUITE, Commit, Device, GroupCreation, GroupMember, IdentityBook, MembershipChange,
    Received, Sender,
};
pub use phrase::{AccountSecrets, RecoveryPhrase};
pub use safety::safety_code;
pub use storage_provider::StorageError;
pub use store::LocalStore;
