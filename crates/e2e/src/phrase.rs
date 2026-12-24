//! The recovery phrase of accounts created before the chat password (0.3.0-rc.1): 24 BIP39
//! English words that encode the account secret. No longer shown to new accounts, but still
//! accepted: it sets a chat password, or a new one when it is forgotten.

use std::fmt;

use bip39::{Language, Mnemonic};
use zeroize::Zeroizing;

use crate::secret::AccountSecret;
use crate::{E2eError, random};

const WORDS: usize = 24;

/// The words and the 256 bits of entropy they encode, both wiped on drop.
pub struct RecoveryPhrase {
    words: Zeroizing<String>,
    entropy: Zeroizing<[u8; 32]>,
}

impl RecoveryPhrase {
    /// A random phrase, for tests: the application no longer creates any.
    pub fn generate() -> Result<Self, E2eError> {
        let mut entropy = Zeroizing::new([0u8; 32]);
        random::fill(entropy.as_mut())?;
        let mnemonic = Mnemonic::from_entropy_in(Language::English, entropy.as_slice())
            .map_err(|_| E2eError::BadPhrase)?;
        Self::from_mnemonic(&mnemonic)
    }

    /// Reads typed words: case, extra spaces and line breaks are tolerated; the word list and
    /// the checksum are checked.
    pub fn parse(words: &str) -> Result<Self, E2eError> {
        let mut normalized = Zeroizing::new(String::with_capacity(words.len()));
        let mut count = 0;
        for word in words.split_whitespace() {
            if count > 0 {
                normalized.push(' ');
            }
            normalized.extend(word.chars().flat_map(char::to_lowercase));
            count += 1;
        }
        if count != WORDS {
            return Err(E2eError::BadPhrase);
        }
        let mnemonic = Mnemonic::parse_in_normalized(Language::English, &normalized)
            .map_err(|_| E2eError::BadPhrase)?;
        Self::from_mnemonic(&mnemonic)
    }

    fn from_mnemonic(mnemonic: &Mnemonic) -> Result<Self, E2eError> {
        let (bytes, len) = mnemonic.to_entropy_array();
        let bytes = Zeroizing::new(bytes);
        let mut entropy = Zeroizing::new([0u8; 32]);
        match bytes.get(..len) {
            Some(read) if read.len() == entropy.len() => entropy.copy_from_slice(read),
            _ => return Err(E2eError::BadPhrase),
        }
        Ok(Self {
            words: Zeroizing::new(mnemonic.to_string()),
            entropy,
        })
    }

    /// The words, separated by single spaces.
    pub fn words(&self) -> &str {
        &self.words
    }

    /// The account secret the phrase encodes.
    pub fn secret(&self) -> AccountSecret {
        AccountSecret::from_entropy(&self.entropy)
    }
}

impl fmt::Debug for RecoveryPhrase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RecoveryPhrase(redacted)")
    }
}
