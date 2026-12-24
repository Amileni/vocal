//! The chat password: chosen by the user, it seals the account secret
//! ([`crate::AccountSecret`]) that the server keeps for new devices.
//!
//! The server can try passwords on what it keeps with nothing to slow it down but Argon2id, so
//! a PIN or a common password is refused.

use std::fmt;

use unicode_normalization::UnicodeNormalization;
use zeroize::Zeroizing;

use crate::E2eError;

/// Shortest and longest chat password, in characters.
pub const MIN_CHAT_PASSWORD: usize = 10;
pub const MAX_CHAT_PASSWORD: usize = 128;

/// A chat password, in Unicode form NFC so that accents typed on another system match.
pub struct ChatPassword(Zeroizing<String>);

impl ChatPassword {
    /// A new password: 10 to 128 characters, and not easy to guess (zxcvbn score 3 of 4 at
    /// least, about 10^8 guesses).
    pub fn choose(text: &str) -> Result<Self, E2eError> {
        let password = Self::typed(text);
        if !(MIN_CHAT_PASSWORD..=MAX_CHAT_PASSWORD).contains(&password.0.chars().count()) {
            return Err(E2eError::PasswordLength);
        }
        if zxcvbn::zxcvbn(&password.0, &["vocal"]).score() < zxcvbn::Score::Three {
            return Err(E2eError::WeakPassword);
        }
        Ok(password)
    }

    /// A password typed to open a sealed secret: no rule applies.
    pub fn typed(text: &str) -> Self {
        // An NFC string is at most three times as long in UTF-8: no reallocation leaves a copy.
        let mut normalized = Zeroizing::new(String::with_capacity(text.len() * 3));
        normalized.extend(text.nfc());
        Self(normalized)
    }

    pub(crate) fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

impl fmt::Debug for ChatPassword {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ChatPassword(redacted)")
    }
}
