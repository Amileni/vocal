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
    ///
    /// `known`: what anyone holding the server knows of the account (its names, the server's
    /// host): they count for nothing, the rest must be hard to guess by itself.
    pub fn choose(text: &str, known: &[&str]) -> Result<Self, E2eError> {
        let password = Self::typed(text);
        if !(MIN_CHAT_PASSWORD..=MAX_CHAT_PASSWORD).contains(&password.0.chars().count()) {
            return Err(E2eError::PasswordLength);
        }
        let rest = without_known(&password.0, known);
        if zxcvbn::zxcvbn(&rest, &["vocal"]).score() < zxcvbn::Score::Three {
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

/// `password` without the words of `known`, whatever their case.
fn without_known(password: &str, known: &[&str]) -> Zeroizing<String> {
    let mut rest = Zeroizing::new(password.to_owned());
    let known = known.iter().map(|name| name.to_lowercase());
    for name in known.collect::<Vec<_>>() {
        for word in name.split(|c: char| !c.is_alphanumeric()) {
            let lower = Zeroizing::new(rest.to_lowercase());
            // Shorter words are part of many others.
            if word.chars().count() > 2 && lower.contains(word) {
                rest = Zeroizing::new(lower.replace(word, " "));
            }
        }
    }
    rest
}

impl fmt::Debug for ChatPassword {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ChatPassword(redacted)")
    }
}
