/// Errors of the encryption layer. They never carry secret material.
#[derive(Debug, thiserror::Error)]
pub enum E2eError {
    #[error("not a valid 24-word recovery phrase")]
    BadPhrase,
    #[error("the device certificate is not valid for this account")]
    BadCertificate,
    #[error("a key has the wrong length")]
    BadKey,
    #[error("cannot decrypt: wrong key, or the data was changed")]
    Decrypt,
    #[error("the decrypted content is not readable")]
    Malformed,
    #[error("the message is too large")]
    TooLarge,
    #[error("the operating system's random generator failed")]
    Random,
    #[error("key derivation failed")]
    Derivation,
}
