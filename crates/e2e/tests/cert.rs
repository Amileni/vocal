//! Device certificates (T3.3).

#![allow(clippy::unwrap_used)]

use vocal_e2e::{E2eError, IdentityKey, verify_certificate};

#[test]
fn certificate_verifies_with_its_identity() {
    let identity = IdentityKey::generate().unwrap();
    let device_key = [7u8; 32];
    let cert = identity.certify(&device_key, 42);
    assert_eq!(cert.user_id, 42);
    assert_eq!(cert.device_key, device_key);
    assert_eq!(cert.signature.len(), 64);
    verify_certificate(&cert, &identity.public_key()).unwrap();
}

#[test]
fn certificate_from_other_identity_is_refused() {
    let identity = IdentityKey::generate().unwrap();
    let other = IdentityKey::generate().unwrap();
    let cert = other.certify(&[7u8; 32], 42);
    assert!(matches!(
        verify_certificate(&cert, &identity.public_key()),
        Err(E2eError::BadCertificate)
    ));
}

#[test]
fn tampered_certificate_is_refused() {
    let identity = IdentityKey::generate().unwrap();
    let mut cert = identity.certify(&[7u8; 32], 42);
    cert.user_id = 43;
    assert!(verify_certificate(&cert, &identity.public_key()).is_err());
    let mut cert = identity.certify(&[7u8; 32], 42);
    cert.device_key[0] ^= 1;
    assert!(verify_certificate(&cert, &identity.public_key()).is_err());
    let mut cert = identity.certify(&[7u8; 32], 42);
    cert.device_key.push(0);
    assert!(verify_certificate(&cert, &identity.public_key()).is_err());
    let mut cert = identity.certify(&[7u8; 32], 42);
    cert.signature.truncate(63);
    assert!(verify_certificate(&cert, &identity.public_key()).is_err());
}

#[test]
fn certificate_bytes_follow_the_spec() {
    // "vocal-device-certificate-v1" || user_id (u64 big-endian) || device_key.
    let identity = IdentityKey::generate().unwrap();
    let cert = identity.certify(&[9u8; 32], 0x0102_0304_0506_0708);
    let mut message = b"vocal-device-certificate-v1".to_vec();
    message.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
    message.extend_from_slice(&[9u8; 32]);
    assert!(identity.verify_raw(&message, &cert.signature));
}
