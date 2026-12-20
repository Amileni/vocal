//! The recovery phrase (decision D5): 24 BIP39 English words. Argon2id (19 MiB, 2 passes,
//! fixed salt: the 256 bits of entropy are in the phrase) then HKDF-SHA256 give the identity
//! key seed and the backup key, so the phrase alone restores both.

use std::fmt;

use argon2::{Algorithm, Argon2, Params, Version};
use bip39::{Language, Mnemonic};
use hkdf::Hkdf;
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::backup::BackupKey;
use crate::identity::IdentityKey;
use crate::{E2eError, random};

const WORDS: usize = 24;
const SALT: &[u8] = b"vocal-recovery-phrase-v1";
const INFO_IDENTITY: &[u8] = b"vocal identity key v1";
const INFO_BACKUP: &[u8] = b"vocal backup key v1";

pub struct RecoveryPhrase(Zeroizing<String>);

/// What the phrase gives back.
pub struct AccountSecrets {
    pub identity: IdentityKey,
    pub backup_key: BackupKey,
}

impl fmt::Debug for AccountSecrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AccountSecrets(redacted)")
    }
}

impl RecoveryPhrase {
    pub fn generate() -> Result<Self, E2eError> {
        let mut entropy = Zeroizing::new([0u8; 32]);
        random::fill(entropy.as_mut())?;
        let mnemonic = Mnemonic::from_entropy_in(Language::English, entropy.as_slice())
            .map_err(|_| E2eError::BadPhrase)?;
        Ok(Self(Zeroizing::new(mnemonic.to_string())))
    }

    /// Reads typed words: case, extra spaces and line breaks are tolerated; the word list and
    /// the checksum are checked.
    pub fn parse(words: &str) -> Result<Self, E2eError> {
        let normalized = Zeroizing::new(
            words
                .split_whitespace()
                .map(str::to_lowercase)
                .collect::<Vec<_>>()
                .join(" "),
        );
        if normalized.split(' ').count() != WORDS {
            return Err(E2eError::BadPhrase);
        }
        let mnemonic = Mnemonic::parse_in_normalized(Language::English, &normalized)
            .map_err(|_| E2eError::BadPhrase)?;
        Ok(Self(Zeroizing::new(mnemonic.to_string())))
    }

    /// The words, separated by single spaces, to show once.
    pub fn words(&self) -> &str {
        &self.0
    }

    /// Two words to type back, by position from 1 (decision D5).
    pub fn word(&self, position: usize) -> Option<&str> {
        position
            .checked_sub(1)
            .and_then(|i| self.0.split(' ').nth(i))
    }

    /// The account secrets. Slow on purpose (Argon2id): call it off the interface thread.
    pub fn derive(&self) -> AccountSecrets {
        let entropy = Zeroizing::new(
            Mnemonic::parse_in_normalized(Language::English, &self.0)
                .map(|m| m.to_entropy())
                .unwrap_or_default(),
        );
        let mut stretched = Zeroizing::new([0u8; 32]);
        stretch(&entropy, &mut stretched);
        let hkdf = Hkdf::<Sha256>::new(None, stretched.as_slice());
        let mut identity_seed = Zeroizing::new([0u8; 32]);
        let mut backup = Zeroizing::new([0u8; 32]);
        // 32 bytes is far below HKDF-SHA256's limit of 8160: these cannot fail.
        let _ = hkdf.expand(INFO_IDENTITY, identity_seed.as_mut());
        let _ = hkdf.expand(INFO_BACKUP, backup.as_mut());
        AccountSecrets {
            identity: IdentityKey::from_seed(&identity_seed),
            backup_key: BackupKey::from_bytes(*backup),
        }
    }
}

/// Argon2id with the account password parameters of `06-security.md`.
fn stretch(entropy: &[u8], out: &mut [u8; 32]) {
    // Fixed, valid parameters and a 32-byte output: these calls cannot fail.
    if let Ok(params) = Params::new(19 * 1024, 2, 1, Some(32)) {
        let _ = Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password_into(entropy, SALT, out);
    }
}

impl fmt::Debug for RecoveryPhrase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RecoveryPhrase(redacted)")
    }
}
