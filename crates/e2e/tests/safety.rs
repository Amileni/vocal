//! Safety codes (T3.3).

#![allow(clippy::unwrap_used)]

use vocal_e2e::safety_code;

#[test]
fn safety_code_has_12_groups_of_5_digits() {
    let code = safety_code(&[1u8; 32]);
    let groups: Vec<&str> = code.split(' ').collect();
    assert_eq!(groups.len(), 12);
    assert!(
        groups
            .iter()
            .all(|g| g.len() == 5 && g.bytes().all(|b| b.is_ascii_digit()))
    );
}

#[test]
fn safety_code_is_stable() {
    // Known answer: two clients must show the same code for the same key, forever.
    assert_eq!(safety_code(&[1u8; 32]), SAFETY_ONES);
}

#[test]
fn safety_code_differs_for_another_key() {
    assert_ne!(safety_code(&[1u8; 32]), safety_code(&[2u8; 32]));
}

const SAFETY_ONES: &str = "97942 76920 65058 70894 85618 24803 35505 37064 85979 74162 61413 38307";
