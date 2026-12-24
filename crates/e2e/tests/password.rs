//! Chat password and sealed account secret.

#![allow(clippy::unwrap_used)]

use std::time::Instant;

use vocal_e2e::{AccountSecret, ChatPassword, E2eError, RecoveryPhrase};

const PASSWORD: &str = "marmotte 47 sous la neige";

fn identity(secret: &AccountSecret) -> [u8; 32] {
    secret.derive().unwrap().identity.public_key()
}

#[test]
fn sealed_secret_opens_with_the_password_only() {
    let secret = AccountSecret::generate().unwrap();
    let password = ChatPassword::choose(PASSWORD, &[]).unwrap();
    let start = Instant::now();
    let sealed = secret.seal(&password, 7).unwrap();
    println!("sealing took {:?}", start.elapsed());
    assert_eq!(sealed.len(), 77);
    let opened = AccountSecret::open(&sealed, &ChatPassword::typed(PASSWORD), 7).unwrap();
    assert_eq!(identity(&opened), identity(&secret));

    let wrong = ChatPassword::typed("marmotte 47 sous la pluie");
    assert!(matches!(
        AccountSecret::open(&sealed, &wrong, 7),
        Err(E2eError::Decrypt)
    ));
    // Another account's, or changed by the server.
    assert!(matches!(
        AccountSecret::open(&sealed, &password, 8),
        Err(E2eError::Decrypt)
    ));
    let mut changed = sealed.clone();
    changed[76] ^= 1;
    assert!(matches!(
        AccountSecret::open(&changed, &password, 7),
        Err(E2eError::Decrypt)
    ));
    // A new salt and nonce each time.
    assert_ne!(sealed[1..29], secret.seal(&password, 7).unwrap()[1..29]);
}

#[test]
fn unknown_layouts_are_refused() {
    let password = ChatPassword::typed(PASSWORD);
    for sealed in [&[][..], &[1], &[1; 10], &[2; 77]] {
        assert!(
            matches!(
                AccountSecret::open(sealed, &password, 7),
                Err(E2eError::Malformed)
            ),
            "{sealed:?}"
        );
    }
}

#[test]
fn a_phrase_account_keeps_its_identity_under_a_password() {
    let phrase = RecoveryPhrase::generate().unwrap();
    let password = ChatPassword::choose(PASSWORD, &[]).unwrap();
    let sealed = phrase.secret().seal(&password, 7).unwrap();
    let opened = AccountSecret::open(&sealed, &password, 7).unwrap();
    assert_eq!(identity(&opened), identity(&phrase.secret()));
}

#[test]
fn pins_and_common_passwords_are_refused() {
    for short in ["", "1234", "482916", "correct 9"] {
        assert!(
            matches!(
                ChatPassword::choose(short, &[]),
                Err(E2eError::PasswordLength)
            ),
            "{short}"
        );
    }
    assert!(matches!(
        ChatPassword::choose(&"é7".repeat(65), &[]),
        Err(E2eError::PasswordLength)
    ));
    for weak in [
        "1234567890",
        "password123",
        "aaaaaaaaaaaa",
        "qwertyuiop",
        "vocalvocal",
    ] {
        assert!(
            matches!(ChatPassword::choose(weak, &[]), Err(E2eError::WeakPassword)),
            "{weak}"
        );
    }
    for good in [PASSWORD, "Tr7-kiwi-fusee", "quatre chats verts dansent"] {
        assert!(ChatPassword::choose(good, &[]).is_ok(), "{good}");
    }
}

#[test]
fn names_known_to_the_server_do_not_count() {
    let password = "zorblax-quuxhost";
    assert!(ChatPassword::choose(password, &[]).is_ok());
    assert!(matches!(
        ChatPassword::choose(password, &["Zorblax", "quuxhost.example.org"]),
        Err(E2eError::WeakPassword)
    ));
    // The rest is enough by itself.
    let phrase = "Zorblax mange quatre poires vertes";
    assert!(ChatPassword::choose(phrase, &["Zorblax", "quuxhost.example.org"]).is_ok());
}

#[test]
fn accents_match_however_they_are_typed() {
    let secret = AccountSecret::generate().unwrap();
    let composed = ChatPassword::choose("caf\u{e9} glac\u{e9} du lundi", &[]).unwrap();
    let decomposed = ChatPassword::typed("cafe\u{301} glace\u{301} du lundi");
    let sealed = secret.seal(&composed, 7).unwrap();
    assert!(AccountSecret::open(&sealed, &decomposed, 7).is_ok());
}

/// A sealed secret made once with this implementation: a change of layout or of parameters
/// would lock accounts out.
#[test]
fn sealed_secret_known_answer() {
    let sealed: Vec<u8> = (0..SEALED.len() / 2)
        .map(|i| u8::from_str_radix(&SEALED[2 * i..2 * i + 2], 16).unwrap())
        .collect();
    let opened = AccountSecret::open(&sealed, &ChatPassword::typed(PASSWORD), 7).unwrap();
    // The identity of the fixed phrase in tests/phrase.rs.
    let public: String = identity(&opened)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(
        public,
        "a1b5b70cc58f7c083ead0511cb54039d0e9429e9e9c5340bc622fabb9d9c0501"
    );
}

#[test]
fn passwords_and_secrets_do_not_print() {
    let printed = format!(
        "{:?} {:?}",
        ChatPassword::typed(PASSWORD),
        AccountSecret::generate().unwrap()
    );
    assert_eq!(printed, "ChatPassword(redacted) AccountSecret(redacted)");
}

const SEALED: &str = "01fb59f16072fed341b9799f1f99f399c306cea9f6c91aacecad6b6e6b1e1ee76ddbd0a495b2f3c95ed28bfb69e81f2eb08c1907f8e6ba68f2be3bd3809a2e0c80bc70e005ebcca03a9149c436";
