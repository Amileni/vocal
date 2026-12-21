//! Message content, files and key backups (T3.3).

#![allow(clippy::unwrap_used)]

use vocal_e2e::{
    BackupKey, ContentKey, E2eError, MAX_CIPHERTEXT, NONCE_LEN, TAG_LEN, body_hash, decrypt_blob,
    decrypt_content, encrypt_blob, encrypt_content, open_backup, seal_backup,
};
use vocal_protocol::pb;

fn content(text: &str) -> pb::MessageContent {
    pb::MessageContent {
        text: text.to_owned(),
        attachments: Vec::new(),
    }
}

#[test]
fn content_round_trip() {
    let original = content("hello **world**");
    let (key, ciphertext) = encrypt_content(&original).unwrap();
    assert_eq!(decrypt_content(&key, &ciphertext).unwrap(), original);
}

#[test]
fn ciphertext_layout_is_nonce_body_tag() {
    let plain = b"twelve bytes".to_vec();
    let (_, ciphertext) = encrypt_blob(&plain).unwrap();
    assert_eq!(ciphertext.len(), NONCE_LEN + plain.len() + TAG_LEN);
    assert_eq!((NONCE_LEN, TAG_LEN), (12, 16));
}

#[test]
fn tampered_ciphertext_fails() {
    let (key, mut ciphertext) = encrypt_content(&content("secret")).unwrap();
    let last = ciphertext.len() - 1;
    ciphertext[last] ^= 1;
    assert!(matches!(
        decrypt_content(&key, &ciphertext),
        Err(E2eError::Decrypt)
    ));
    let (key, ciphertext) = encrypt_content(&content("secret")).unwrap();
    assert!(decrypt_content(&key, &ciphertext[..NONCE_LEN + 3]).is_err());
    assert!(decrypt_content(&key, &[]).is_err());
}

#[test]
fn wrong_key_fails() {
    let (_, ciphertext) = encrypt_content(&content("secret")).unwrap();
    let other = ContentKey::generate().unwrap();
    assert!(matches!(
        decrypt_content(&other, &ciphertext),
        Err(E2eError::Decrypt)
    ));
}

#[test]
fn each_call_uses_a_fresh_key_and_nonce() {
    let c = content("same text");
    let (k1, c1) = encrypt_content(&c).unwrap();
    let (k2, c2) = encrypt_content(&c).unwrap();
    assert_ne!(k1.as_bytes(), k2.as_bytes());
    assert_ne!(c1[..NONCE_LEN], c2[..NONCE_LEN]);
    assert_ne!(c1, c2);
}

#[test]
fn text_over_4000_characters_is_refused() {
    let ok = "é".repeat(4000);
    assert!(encrypt_content(&content(&ok)).is_ok());
    let long = "é".repeat(4001);
    assert!(matches!(
        encrypt_content(&content(&long)),
        Err(E2eError::TooLarge)
    ));
}

#[test]
fn ciphertext_fits_the_server_limit() {
    let (_, ciphertext) = encrypt_content(&content(&"\u{1F600}".repeat(4000))).unwrap();
    assert!(ciphertext.len() <= MAX_CIPHERTEXT, "{}", ciphertext.len());
}

#[test]
fn files_round_trip_and_fail_when_changed() {
    let data: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
    let (key, mut ciphertext) = encrypt_blob(&data).unwrap();
    assert_eq!(decrypt_blob(&key, &ciphertext).unwrap(), data);
    ciphertext[NONCE_LEN + 10] ^= 0x80;
    assert!(decrypt_blob(&key, &ciphertext).is_err());
}

#[test]
fn body_hash_is_blake3() {
    assert_eq!(body_hash(b"abc"), *blake3::hash(b"abc").as_bytes());
}

fn payload() -> pb::KeyBackupPayload {
    pb::KeyBackupPayload {
        content_key: vec![3; 32],
        body_hash: vec![4; 32],
        author_id: 7,
        author_device_key: vec![5; 32],
    }
}

#[test]
fn backup_round_trip() {
    let key = BackupKey::generate().unwrap();
    let sealed = seal_backup(&key, 10, 2, &payload()).unwrap();
    assert_eq!(open_backup(&key, 10, 2, &sealed).unwrap(), payload());
}

#[test]
fn backup_bound_to_message_and_channel() {
    let key = BackupKey::generate().unwrap();
    let sealed = seal_backup(&key, 10, 2, &payload()).unwrap();
    assert!(matches!(
        open_backup(&key, 11, 2, &sealed),
        Err(E2eError::Decrypt)
    ));
    assert!(matches!(
        open_backup(&key, 10, 3, &sealed),
        Err(E2eError::Decrypt)
    ));
    assert!(open_backup(&BackupKey::generate().unwrap(), 10, 2, &sealed).is_err());
}

#[test]
fn keys_do_not_print() {
    let key = ContentKey::generate().unwrap();
    let backup = BackupKey::generate().unwrap();
    let printed = format!("{key:?} {backup:?}");
    assert!(printed.contains("redacted"), "{printed}");
    let hex: String = key.as_bytes().iter().map(|b| format!("{b:02x}")).collect();
    assert!(!printed.contains(&hex));
}

#[test]
fn content_key_from_bytes_checks_length() {
    assert!(ContentKey::from_slice(&[1; 32]).is_ok());
    assert!(matches!(
        ContentKey::from_slice(&[1; 31]),
        Err(E2eError::BadKey)
    ));
}

#[test]
fn backup_key_survives_a_round_trip_through_bytes() {
    let key = BackupKey::generate().unwrap();
    let again = BackupKey::from_bytes(*key.to_bytes());
    assert_eq!(again.fingerprint(), key.fingerprint());
    let sealed = seal_backup(&key, 10, 2, &payload()).unwrap();
    assert_eq!(open_backup(&again, 10, 2, &sealed).unwrap(), payload());
}
