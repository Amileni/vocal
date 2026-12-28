/// Errors of the encryption layer. They never carry secret material.
#[derive(Debug, thiserror::Error)]
pub enum E2eError {
    #[error("not a valid 24-word recovery phrase")]
    BadPhrase,
    #[error("the chat password must have 10 to 128 characters")]
    PasswordLength,
    #[error("this chat password is too easy to guess")]
    WeakPassword,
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
    #[error("the image is past the decoding limits")]
    ImageTooLarge,
    #[error("this part is outside the picture")]
    BadCrop,
    #[error("the operating system's random generator failed")]
    Random,
    #[error("key derivation failed")]
    Derivation,
    #[error("the local store cannot be read or written")]
    Storage,
    #[error("MLS: {0}")]
    Mls(String),
    #[error("no MLS group for this channel")]
    UnknownGroup,
    #[error("a member's device is not certified by its account's identity key")]
    UncertifiedMember,
    #[error("an identity change in this channel has not been accepted yet")]
    IdentityChangePending,
}
