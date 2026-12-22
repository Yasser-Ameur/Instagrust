//! Invite and recovery codes (DESIGN 4.4.3): Crockford base32 characters, shown in groups of four.
//! An invite code is stored as SHA-256 of the uppercased characters without separators. A
//! recovery code is stored as SHA-256 over a domain tag, its user's id and those characters, so
//! an offline guess tests one user's codes, not every user's at once.

use sha2::{Digest, Sha256};

/// 16 characters, 80 bits.
pub(crate) const INVITE_LEN: usize = 16;
/// 12 characters, 60 bits.
pub(crate) const RECOVERY_LEN: usize = 12;
/// Recovery codes handed out at sign up.
pub(crate) const RECOVERY_COUNT: usize = 10;

/// Crockford's alphabet: digits and capitals without I, L, O and U.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// `len` random characters. Each random byte gives 5 bits by its low bits; 256 is a multiple of
/// 32, so every character is equally likely.
pub(crate) fn generate(len: usize) -> Result<String, getrandom::Error> {
    let mut bytes = vec![0u8; len];
    getrandom::fill(&mut bytes)?;
    Ok(bytes
        .iter()
        .map(|b| char::from(ALPHABET.get(usize::from(b & 31)).copied().unwrap_or(b'0')))
        .collect())
}

/// Groups of four joined by hyphens, as the user sees the code.
pub(crate) fn display(code: &str) -> String {
    code.as_bytes()
        .chunks(4)
        .map(|chunk| String::from_utf8_lossy(chunk).into_owned())
        .collect::<Vec<_>>()
        .join("-")
}

/// The typed code with hyphens and spaces removed and letters uppercased, when that leaves
/// exactly `len` characters of the alphabet.
pub(crate) fn normalize(typed: &str, len: usize) -> Option<String> {
    let code: String = typed
        .chars()
        .filter(|c| *c != '-' && *c != ' ')
        .map(|c| c.to_ascii_uppercase())
        .collect();
    let valid = code.len() == len && code.bytes().all(|b| ALPHABET.contains(&b));
    valid.then_some(code)
}

/// What the database stores for a normalized invite code.
pub(crate) fn hash(code: &str) -> Vec<u8> {
    Sha256::digest(code.as_bytes()).to_vec()
}

/// The domain tag of stored recovery codes.
const RECOVERY_TAG: &[u8] = b"sn-recovery-code-v1";

/// What the database stores for a normalized recovery code of `user_id`:
/// SHA-256(tag || user id as 8 bytes big endian || code).
pub(crate) fn recovery_hash(user_id: sn_core::Id, code: &str) -> Vec<u8> {
    let mut hasher = Sha256::new();
    hasher.update(RECOVERY_TAG);
    hasher.update(user_id.as_i64().to_be_bytes());
    hasher.update(code.as_bytes());
    hasher.finalize().to_vec()
}
