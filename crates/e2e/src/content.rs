//! Message bodies and files: AES-256-GCM under a fresh random key per plaintext, laid out as
//! `nonce (12 bytes) || ciphertext || tag (16 bytes)` (`06-security.md`).

use std::fmt;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use prost::Message;
use vocal_protocol::pb;
use zeroize::Zeroizing;

use crate::{E2eError, random};

pub const NONCE_LEN: usize = 12;
pub const TAG_LEN: usize = 16;
/// Characters of text in a message (`06-security.md`).
pub const MAX_TEXT_CHARS: usize = 4000;
/// Largest body ciphertext the server accepts (16 KiB).
pub const MAX_CIPHERTEXT: usize = 16 * 1024;

/// A 256-bit AES-GCM key for one message body or one file.
#[derive(Clone)]
pub struct ContentKey(Zeroizing<[u8; 32]>);

impl ContentKey {
    pub fn generate() -> Result<Self, E2eError> {
        let mut key = Zeroizing::new([0u8; 32]);
        random::fill(key.as_mut())?;
        Ok(Self(key))
    }

    pub fn from_slice(bytes: &[u8]) -> Result<Self, E2eError> {
        let key: [u8; 32] = bytes.try_into().map_err(|_| E2eError::BadKey)?;
        Ok(Self(Zeroizing::new(key)))
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for ContentKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ContentKey(redacted)")
    }
}

/// Encrypts `plain` under `key` with a random nonce and associated data `aad`.
pub(crate) fn seal(key: &[u8; 32], plain: &[u8], aad: &[u8]) -> Result<Vec<u8>, E2eError> {
    let cipher = Aes256Gcm::new(key.into());
    let mut nonce = [0u8; NONCE_LEN];
    random::fill(&mut nonce)?;
    let body = cipher
        .encrypt(&Nonce::from(nonce), Payload { msg: plain, aad })
        .map_err(|_| E2eError::TooLarge)?;
    let mut out = Vec::with_capacity(NONCE_LEN + body.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&body);
    Ok(out)
}

/// Decrypts a `seal` output; any change to it, the key or `aad` fails.
pub(crate) fn open(
    key: &[u8; 32],
    sealed: &[u8],
    aad: &[u8],
) -> Result<Zeroizing<Vec<u8>>, E2eError> {
    if sealed.len() < NONCE_LEN + TAG_LEN {
        return Err(E2eError::Decrypt);
    }
    let (nonce, body) = sealed.split_at(NONCE_LEN);
    let nonce: [u8; NONCE_LEN] = nonce.try_into().map_err(|_| E2eError::Decrypt)?;
    let cipher = Aes256Gcm::new(key.into());
    cipher
        .decrypt(&Nonce::from(nonce), Payload { msg: body, aad })
        .map(Zeroizing::new)
        .map_err(|_| E2eError::Decrypt)
}

/// Encrypts a message body with a fresh key. Text over [`MAX_TEXT_CHARS`] characters, or a
/// ciphertext over [`MAX_CIPHERTEXT`], is refused.
pub fn encrypt_content(content: &pb::MessageContent) -> Result<(ContentKey, Vec<u8>), E2eError> {
    if content.text.chars().count() > MAX_TEXT_CHARS {
        return Err(E2eError::TooLarge);
    }
    let plain = Zeroizing::new(content.encode_to_vec());
    let key = ContentKey::generate()?;
    let sealed = seal(key.as_bytes(), &plain, &[])?;
    if sealed.len() > MAX_CIPHERTEXT {
        return Err(E2eError::TooLarge);
    }
    Ok((key, sealed))
}

pub fn decrypt_content(
    key: &ContentKey,
    ciphertext: &[u8],
) -> Result<pb::MessageContent, E2eError> {
    let plain = open(key.as_bytes(), ciphertext, &[])?;
    pb::MessageContent::decode(plain.as_slice()).map_err(|_| E2eError::Malformed)
}

/// Encrypts a file or a thumbnail with a fresh key, in one pass.
pub fn encrypt_blob(plain: &[u8]) -> Result<(ContentKey, Vec<u8>), E2eError> {
    let key = ContentKey::generate()?;
    let sealed = seal(key.as_bytes(), plain, &[])?;
    Ok((key, sealed))
}

/// Decrypts a whole file in memory: nothing is returned before the tag is checked.
pub fn decrypt_blob(key: &ContentKey, ciphertext: &[u8]) -> Result<Vec<u8>, E2eError> {
    open(key.as_bytes(), ciphertext, &[]).map(|plain| plain.to_vec())
}

/// BLAKE3 of a body ciphertext, carried in the MLS message and the key backup.
pub fn body_hash(ciphertext: &[u8]) -> [u8; 32] {
    *blake3::hash(ciphertext).as_bytes()
}
