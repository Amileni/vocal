//! Device certificates: the identity key signs
//! `"vocal-device-certificate-v1" || user_id (u64 big-endian) || device_key`.

use ed25519_dalek::{Signature, VerifyingKey};
use vocal_protocol::pb;

use crate::E2eError;

const LABEL: &[u8] = b"vocal-device-certificate-v1";

/// The signed bytes of a certificate.
pub fn certificate_message(user_id: u64, device_key: &[u8]) -> Vec<u8> {
    let mut message = Vec::with_capacity(LABEL.len() + 8 + device_key.len());
    message.extend_from_slice(LABEL);
    message.extend_from_slice(&user_id.to_be_bytes());
    message.extend_from_slice(device_key);
    message
}

/// Checks `cert` against the identity key pinned for its account.
pub fn verify_certificate(
    cert: &pb::DeviceCertificate,
    identity_public: &[u8; 32],
) -> Result<(), E2eError> {
    if cert.device_key.len() != 32 {
        return Err(E2eError::BadCertificate);
    }
    let key = VerifyingKey::from_bytes(identity_public).map_err(|_| E2eError::BadCertificate)?;
    let signature = Signature::from_slice(&cert.signature).map_err(|_| E2eError::BadCertificate)?;
    key.verify_strict(
        &certificate_message(cert.user_id, &cert.device_key),
        &signature,
    )
    .map_err(|_| E2eError::BadCertificate)
}
