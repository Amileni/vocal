//! Safety codes: 12 groups of 5 digits from an identity public key, compared by two people.

/// Each group is 5 bytes of a BLAKE3 derivation of the key, as a big-endian number modulo
/// 100000.
pub fn safety_code(identity_public: &[u8; 32]) -> String {
    let mut hasher = blake3::Hasher::new_derive_key("vocal safety code v1");
    hasher.update(identity_public);
    let mut bytes = [0u8; 60];
    hasher.finalize_xof().fill(&mut bytes);
    bytes
        .as_chunks::<5>()
        .0
        .iter()
        .map(|c| {
            let n = c.iter().fold(0u64, |acc, b| (acc << 8) | u64::from(*b));
            format!("{:05}", n % 100_000)
        })
        .collect::<Vec<_>>()
        .join(" ")
}
