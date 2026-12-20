//! End-to-end encryption of vocal's chat (`docs/spec/06-security.md`): the account identity
//! and its recovery phrase, device certificates, message and file encryption, key backups and
//! safety codes. MLS groups and the encrypted local store come on top (T3.4). No I/O.
//!
//! Every secret is zeroized when dropped and prints as `redacted`.

mod backup;
mod cert;
mod content;
mod error;
mod identity;
mod phrase;
mod random;
mod safety;

pub use backup::{BackupKey, open_backup, seal_backup};
pub use cert::{certificate_message, verify_certificate};
pub use content::{
    ContentKey, MAX_CIPHERTEXT, MAX_TEXT_CHARS, NONCE_LEN, TAG_LEN, body_hash, decrypt_blob,
    decrypt_content, encrypt_blob, encrypt_content,
};
pub use error::E2eError;
pub use identity::IdentityKey;
pub use phrase::{AccountSecrets, RecoveryPhrase};
pub use safety::safety_code;
