//! The account's Ed25519 identity key, derived from the account secret.

use std::fmt;

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use vocal_protocol::pb;
use zeroize::Zeroizing;

use crate::cert::certificate_message;
use crate::{E2eError, random};

pub struct IdentityKey(SigningKey);

impl IdentityKey {
    pub(crate) fn from_seed(seed: &[u8; 32]) -> Self {
        Self(SigningKey::from_bytes(seed))
    }

    /// A random identity, for tests; accounts derive theirs from their secret.
    pub fn generate() -> Result<Self, E2eError> {
        let mut seed = Zeroizing::new([0u8; 32]);
        random::fill(seed.as_mut())?;
        Ok(Self::from_seed(&seed))
    }

    pub fn public_key(&self) -> [u8; 32] {
        self.0.verifying_key().to_bytes()
    }

    /// Certifies a device's MLS signature key for `user_id`.
    pub fn certify(&self, device_key: &[u8; 32], user_id: u64) -> pb::DeviceCertificate {
        let signature = self.0.sign(&certificate_message(user_id, device_key));
        pb::DeviceCertificate {
            user_id,
            device_key: device_key.to_vec(),
            signature: signature.to_bytes().to_vec(),
        }
    }

    /// Checks a signature of this key over `message` (tests and diagnostics).
    pub fn verify_raw(&self, message: &[u8], signature: &[u8]) -> bool {
        let Ok(signature) = Signature::from_slice(signature) else {
            return false;
        };
        VerifyingKey::from(&self.0)
            .verify(message, &signature)
            .is_ok()
    }
}

impl fmt::Debug for IdentityKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("IdentityKey").field(&"redacted").finish()
    }
}
