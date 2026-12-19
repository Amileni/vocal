//! Passwords and session tokens (`docs/spec/06-security.md`, "Accounts").

use std::sync::OnceLock;

use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use argon2::{Algorithm, Argon2, Params, Version};

/// Argon2id memory cost in KiB (19 MiB).
const ARGON2_MEMORY_KIB: u32 = 19 * 1024;
const ARGON2_ITERATIONS: u32 = 2;
const ARGON2_PARALLELISM: u32 = 1;

/// Length of a session token, in bytes.
pub const TOKEN_LEN: usize = 32;

/// Authentication errors. The messages never contain the password or the token.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AuthError {
    #[error("usernames have 3 to 32 characters among a-z, 0-9, '_', '.' and '-'")]
    InvalidUsername,
    #[error("passwords have 10 to 128 characters")]
    InvalidPassword,
    #[error("password hashing failed")]
    Hash,
    #[error("the system random generator failed")]
    Random,
}

/// Rules for new usernames and passwords.
pub struct PasswordPolicy;

impl PasswordPolicy {
    pub const USERNAME_MIN: usize = 3;
    pub const USERNAME_MAX: usize = 32;
    pub const PASSWORD_MIN: usize = 10;
    pub const PASSWORD_MAX: usize = 128;

    /// 3 to 32 characters among `[a-z0-9_.-]`.
    pub fn check_username(username: &str) -> Result<(), AuthError> {
        let valid_len = (Self::USERNAME_MIN..=Self::USERNAME_MAX).contains(&username.len());
        let valid_chars = username
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-".contains(&b));
        if valid_len && valid_chars {
            Ok(())
        } else {
            Err(AuthError::InvalidUsername)
        }
    }

    /// 10 to 128 characters (Unicode scalar values).
    pub fn check_password(password: &str) -> Result<(), AuthError> {
        if (Self::PASSWORD_MIN..=Self::PASSWORD_MAX).contains(&password.chars().count()) {
            Ok(())
        } else {
            Err(AuthError::InvalidPassword)
        }
    }
}

fn argon2() -> Argon2<'static> {
    // The parameters are constants inside Argon2's limits.
    let params = Params::new(
        ARGON2_MEMORY_KIB,
        ARGON2_ITERATIONS,
        ARGON2_PARALLELISM,
        None,
    )
    .unwrap_or_default();
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
}

/// Argon2id hash in PHC format, with a random salt. Slow on purpose: call it from
/// `spawn_blocking`.
pub fn hash_password(password: &str) -> Result<String, AuthError> {
    argon2()
        .hash_password(password.as_bytes())
        .map(|hash| hash.to_string())
        .map_err(|_| AuthError::Hash)
}

/// Whether `password` matches `hash`. A malformed hash never matches.
pub fn verify_password(hash: &str, password: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(hash) else {
        return false;
    };
    argon2()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

static DUMMY_HASH: OnceLock<String> = OnceLock::new();

/// A hash of a random password, verified for unknown usernames so that they take as long as
/// known ones. Computed once (slow: call it from `spawn_blocking`); the server computes it at
/// startup and refuses to start if it fails, so a login never answers faster for lack of it.
pub fn dummy_hash() -> Result<&'static str, AuthError> {
    if let Some(hash) = DUMMY_HASH.get() {
        return Ok(hash);
    }
    let mut password = [0u8; 16];
    aws_lc_rs::rand::fill(&mut password).map_err(|_| AuthError::Random)?;
    let password: String = password.iter().map(|b| format!("{b:02x}")).collect();
    let hash = hash_password(&password)?;
    Ok(DUMMY_HASH.get_or_init(|| hash))
}

/// A new session token: 32 random bytes.
pub fn new_token() -> Result<[u8; TOKEN_LEN], AuthError> {
    let mut token = [0u8; TOKEN_LEN];
    aws_lc_rs::rand::fill(&mut token).map_err(|_| AuthError::Random)?;
    Ok(token)
}

/// What the database keeps of a token: its SHA-256.
pub fn token_hash(token: &[u8]) -> [u8; 32] {
    let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, token);
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_ref());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_then_verify() {
        let hash = hash_password("correct horse battery").unwrap();
        assert!(
            hash.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"),
            "{hash}"
        );
        assert!(verify_password(&hash, "correct horse battery"));
        assert!(!verify_password(&hash, "correct horse battery!"));
        assert!(!verify_password("not a hash", "correct horse battery"));
        // A new salt each time.
        assert_ne!(hash, hash_password("correct horse battery").unwrap());
    }

    #[test]
    fn dummy_hash_is_valid_and_matches_nothing_usual() {
        let hash = dummy_hash().unwrap();
        assert!(hash.starts_with("$argon2id$"));
        assert!(!verify_password(hash, "password123"));
        assert_eq!(dummy_hash().unwrap(), hash, "computed once");
    }

    #[test]
    fn username_policy() {
        for ok in ["abc", "alice", "a.b-c_d", "user123", &"x".repeat(32)] {
            assert_eq!(PasswordPolicy::check_username(ok), Ok(()), "{ok}");
        }
        for bad in ["ab", "Alice", "al ice", "élise", "a/b", "", &"x".repeat(33)] {
            assert_eq!(
                PasswordPolicy::check_username(bad),
                Err(AuthError::InvalidUsername),
                "{bad}"
            );
        }
    }

    #[test]
    fn password_policy() {
        assert!(PasswordPolicy::check_password("0123456789").is_ok());
        assert!(PasswordPolicy::check_password("éééééééééé").is_ok());
        assert!(PasswordPolicy::check_password(&"p".repeat(128)).is_ok());
        assert!(PasswordPolicy::check_password("012345678").is_err());
        assert!(PasswordPolicy::check_password(&"p".repeat(129)).is_err());
    }

    #[test]
    fn tokens_are_random_and_hashed() {
        let a = new_token().unwrap();
        let b = new_token().unwrap();
        assert_ne!(a, b);
        assert_eq!(token_hash(&a), token_hash(&a));
        assert_ne!(token_hash(&a), token_hash(&b));
        assert_ne!(token_hash(&a).as_slice(), a.as_slice());
    }
}
