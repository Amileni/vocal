//! Recovery phrase of the first accounts, and what the account secret gives (T3.3, D5).

#![allow(clippy::unwrap_used)]

use vocal_e2e::{E2eError, RecoveryPhrase};

/// Fixed test phrase: 32 bytes of entropy 0x00..0x1f. Not a real account.
const FIXED: &str = "abandon amount liar amount expire adjust cage candy arch gather drum bullet \
                     absurd math era live bid rhythm alien crouch range attend journey unaware";

#[test]
fn phrase_round_trip() {
    let phrase = RecoveryPhrase::generate().unwrap();
    let words: Vec<&str> = phrase.words().split(' ').collect();
    assert_eq!(words.len(), 24);
    let parsed = RecoveryPhrase::parse(phrase.words()).unwrap();
    assert_eq!(parsed.words(), phrase.words());
    assert_ne!(RecoveryPhrase::generate().unwrap().words(), phrase.words());
}

#[test]
fn parse_tolerates_case_and_spaces() {
    let messy = format!("  {}  ", FIXED.to_uppercase().replace(' ', "   \n"));
    assert_eq!(
        RecoveryPhrase::parse(&messy).unwrap().words(),
        FIXED.split_whitespace().collect::<Vec<_>>().join(" ")
    );
}

#[test]
fn wrong_checksum_is_refused() {
    let wrong = FIXED.replace("unaware", "abandon");
    assert!(matches!(
        RecoveryPhrase::parse(&wrong),
        Err(E2eError::BadPhrase)
    ));
    assert!(matches!(
        RecoveryPhrase::parse("abandon abandon"),
        Err(E2eError::BadPhrase)
    ));
    assert!(matches!(
        RecoveryPhrase::parse(""),
        Err(E2eError::BadPhrase)
    ));
}

#[test]
fn twelve_words_are_refused() {
    // A valid 12-word BIP39 phrase has only 128 bits: the application always uses 24 words.
    let twelve = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";
    assert!(matches!(
        RecoveryPhrase::parse(twelve),
        Err(E2eError::BadPhrase)
    ));
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn derivation_known_answer() {
    // The derivation must never change silently: a change would lock every account out of
    // its history. These values were computed once with this implementation.
    let secrets = RecoveryPhrase::parse(FIXED)
        .unwrap()
        .secret()
        .derive()
        .unwrap();
    assert_eq!(hex(&secrets.identity.public_key()), IDENTITY_PUBLIC);
    assert_eq!(
        hex(secrets.backup_key.fingerprint().as_slice()),
        BACKUP_FINGERPRINT
    );
}

#[test]
fn secrets_do_not_print() {
    let phrase = RecoveryPhrase::parse(FIXED).unwrap();
    let secrets = phrase.secret().derive().unwrap();
    let printed = format!("{phrase:?} {secrets:?}");
    assert!(!printed.contains("abandon"), "{printed}");
    assert!(!printed.contains("amount"), "{printed}");
    assert!(printed.contains("redacted"), "{printed}");
}

const IDENTITY_PUBLIC: &str = "a1b5b70cc58f7c083ead0511cb54039d0e9429e9e9c5340bc622fabb9d9c0501";
const BACKUP_FINGERPRINT: &str = "82d60afe0e0bf996ccd9548b00a99f6d0a5a434b32575f5cd6e72f3b1b86b7c1";
