//! The account secret: 32 random bytes that give the identity key and the backup key.
//!
//! It never changes while the identity lasts, so the chat password that seals it can. An
//! account created with a recovery phrase has the phrase's entropy as its secret: the
//! derivation is the same.

use std::fmt;

use argon2::{Algorithm, Argon2, Params, Version};
use hkdf::Hkdf;
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::backup::BackupKey;
use crate::content::{open, seal};
use crate::identity::IdentityKey;
use crate::password::ChatPassword;
use crate::{E2eError, random};

// The names predate the chat password; changing them would lock accounts out.
const SALT: &[u8] = b"vocal-recovery-phrase-v1";
const INFO_IDENTITY: &[u8] = b"vocal identity key v1";
const INFO_BACKUP: &[u8] = b"vocal backup key v1";

/// Layout 1 of a sealed secret: version (1 byte), salt (16), then nonce, ciphertext and tag.
/// The version fixes the Argon2id parameters, so the server cannot choose them.
const SEALED_V1: u8 = 1;
const SALT_LEN: usize = 16;
const SEALED_LABEL: &[u8] = b"vocal-sealed-secret-v1";

/// Argon2id cost of the chat password: the server holds the sealed secret and can try
/// passwords on it at leisure, so each try is made about 13 times as costly as for the
/// account password.
const PASSWORD_MEMORY_KIB: u32 = 128 * 1024;
const PASSWORD_ITERATIONS: u32 = 4;

/// The secret everything of the account derives from. Wiped on drop.
#[derive(Clone)]
pub struct AccountSecret(Zeroizing<[u8; 32]>);

/// The secret and what it gives.
pub struct AccountSecrets {
    pub secret: AccountSecret,
    pub identity: IdentityKey,
    pub backup_key: BackupKey,
}

impl AccountSecret {
    pub fn generate() -> Result<Self, E2eError> {
        let mut secret = Zeroizing::new([0u8; 32]);
        random::fill(secret.as_mut())?;
        Ok(Self(secret))
    }

    /// A secret kept by the application in its encrypted local store.
    pub fn from_bytes(bytes: &Zeroizing<[u8; 32]>) -> Self {
        Self(bytes.clone())
    }

    /// The raw secret, to keep in the encrypted local store: never anywhere else.
    pub fn to_bytes(&self) -> Zeroizing<[u8; 32]> {
        self.0.clone()
    }

    pub(crate) fn from_entropy(entropy: &Zeroizing<[u8; 32]>) -> Self {
        Self(entropy.clone())
    }

    /// The identity and backup keys. Slow (Argon2id): call it off the interface thread.
    pub fn derive(&self) -> Result<AccountSecrets, E2eError> {
        // The secret is already 256 random bits: the parameters of 06-security.md for the
        // account password are plenty.
        let stretched = argon2id(self.0.as_slice(), SALT, 19 * 1024, 2)?;
        let hkdf = Hkdf::<Sha256>::new(None, stretched.as_slice());
        let mut identity_seed = Zeroizing::new([0u8; 32]);
        let mut backup = Zeroizing::new([0u8; 32]);
        hkdf.expand(INFO_IDENTITY, identity_seed.as_mut())
            .map_err(|_| E2eError::Derivation)?;
        hkdf.expand(INFO_BACKUP, backup.as_mut())
            .map_err(|_| E2eError::Derivation)?;
        Ok(AccountSecrets {
            secret: self.clone(),
            identity: IdentityKey::from_seed(&identity_seed),
            backup_key: BackupKey::from_bytes(*backup),
        })
    }

    /// Seals the secret with the chat password, for the server to keep. Slow on purpose.
    pub fn seal(&self, password: &ChatPassword, user_id: u64) -> Result<Vec<u8>, E2eError> {
        let mut salt = [0u8; SALT_LEN];
        random::fill(&mut salt)?;
        let key = password_key(password, &salt)?;
        let body = seal(&key, self.0.as_slice(), &sealed_data(user_id))?;
        let mut out = Vec::with_capacity(1 + SALT_LEN + body.len());
        out.push(SEALED_V1);
        out.extend_from_slice(&salt);
        out.extend_from_slice(&body);
        Ok(out)
    }

    /// Opens what [`AccountSecret::seal`] made for the same account. `Decrypt`: wrong
    /// password, or the server changed the data. Slow on purpose.
    pub fn open(sealed: &[u8], password: &ChatPassword, user_id: u64) -> Result<Self, E2eError> {
        let Some((&SEALED_V1, rest)) = sealed.split_first() else {
            return Err(E2eError::Malformed);
        };
        let (salt, body) = rest.split_at_checked(SALT_LEN).ok_or(E2eError::Malformed)?;
        let key = password_key(password, salt)?;
        let plain = open(&key, body, &sealed_data(user_id))?;
        let secret: [u8; 32] = plain
            .as_slice()
            .try_into()
            .map_err(|_| E2eError::Malformed)?;
        Ok(Self(Zeroizing::new(secret)))
    }
}

/// Associated data: the secret of one account cannot be passed off as another's.
fn sealed_data(user_id: u64) -> Vec<u8> {
    [SEALED_LABEL, &user_id.to_be_bytes()].concat()
}

fn password_key(password: &ChatPassword, salt: &[u8]) -> Result<Zeroizing<[u8; 32]>, E2eError> {
    argon2id(
        password.as_bytes(),
        salt,
        PASSWORD_MEMORY_KIB,
        PASSWORD_ITERATIONS,
    )
}

fn argon2id(
    input: &[u8],
    salt: &[u8],
    memory_kib: u32,
    iterations: u32,
) -> Result<Zeroizing<[u8; 32]>, E2eError> {
    let params =
        Params::new(memory_kib, iterations, 1, Some(32)).map_err(|_| E2eError::Derivation)?;
    let mut out = Zeroizing::new([0u8; 32]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(input, salt, out.as_mut())
        .map_err(|_| E2eError::Derivation)?;
    Ok(out)
}

impl fmt::Debug for AccountSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AccountSecret(redacted)")
    }
}

impl fmt::Debug for AccountSecrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AccountSecrets(redacted)")
    }
}
