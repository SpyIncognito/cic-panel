//! Random secrets: session tokens, setup, sign-up and event codes; and comparing secrets in
//! constant time.

use std::io;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};

/// Letters and digits people read without confusing them: no I, O, 0 or 1. 32 symbols, so each
/// random byte gives one symbol without bias.
const CODE_ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

pub fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(bytes)
}

/// 256 random bits as base64url: session tokens and invite links.
pub fn token() -> io::Result<String> {
    Ok(URL_SAFE_NO_PAD.encode(random::<32>()?))
}

/// A code people type: `groups` groups of four symbols, such as `K7QM-2HXP-9DRT` (60 bits for
/// three groups).
pub fn code(groups: usize) -> io::Result<String> {
    let bytes = random::<16>()?;
    let symbols: Vec<char> = bytes
        .iter()
        .take(groups.min(4) * 4)
        .map(|b| char::from(CODE_ALPHABET[usize::from(b & 31)]))
        .collect();
    Ok(symbols
        .chunks(4)
        .map(|c| c.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join("-"))
}

/// A typed code as stored: upper case, without spaces or dashes.
pub fn normalize_code(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .flat_map(char::to_uppercase)
        .collect()
}

pub fn same_code(a: &str, b: &str) -> bool {
    ct_eq(normalize_code(a).as_bytes(), normalize_code(b).as_bytes())
}

/// Equal bytes, in a time that does not depend on where they differ.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// What is stored in place of a secret that only has to be recognised again.
pub fn digest(secret: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(secret.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_read_well_and_compare_loosely() {
        let c = code(3).unwrap();
        assert_eq!(c.len(), 14);
        assert!(
            c.chars()
                .all(|ch| ch == '-' || CODE_ALPHABET.contains(&(ch as u8)))
        );
        assert_ne!(c, code(3).unwrap());
        assert!(same_code(&c, &c.to_lowercase().replace('-', " ")));
        assert!(!same_code(&c, "AAAA-AAAA-AAAA"));
        assert_eq!(normalize_code(" ab-cd "), "ABCD");
    }

    #[test]
    fn tokens_and_digests() {
        let t = token().unwrap();
        assert_eq!(t.len(), 43);
        assert_ne!(t, token().unwrap());
        assert_eq!(digest("a"), digest("a"));
        assert_ne!(digest("a"), digest("b"));
        assert!(ct_eq(b"abc", b"abc"));
        assert!(!ct_eq(b"abc", b"abd"));
        assert!(!ct_eq(b"abc", b"ab"));
    }
}
