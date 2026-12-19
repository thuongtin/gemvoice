//! Pairing codes and phone tokens.
//!
//! A pairing code is ten Crockford base-32 characters shown as `ABCDE-FGHJK`
//! (50 bits, one use, five minutes). Reading one forgives case, dashes,
//! spaces and the look-alike letters Crockford maps (`I`/`L` to `1`, `O` to
//! `0`). A token is 32 random bytes, base64url, behind the `gvp_` prefix;
//! only its SHA-256 is kept.

use aws_lc_rs::constant_time::verify_slices_are_equal;
use aws_lc_rs::digest::{SHA256, digest};
use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

/// Crockford's base-32 alphabet (no I, L, O, U).
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Characters in a pairing code.
pub const CODE_LEN: usize = 10;

/// Prefix of every phone token.
pub const TOKEN_PREFIX: &str = "gvp_";

/// Fills `out` from the system's CSPRNG.
pub fn random_bytes(out: &mut [u8]) -> Result<(), String> {
    SystemRandom::new().fill(out).map_err(|_| "the system random source failed".to_string())
}

/// A new pairing code, `CODE_LEN` characters without the dash.
pub fn new_code() -> Result<String, String> {
    let mut bytes = [0u8; CODE_LEN];
    random_bytes(&mut bytes)?;
    // 256 is a multiple of 32, so taking the low 5 bits is unbiased.
    Ok(bytes.iter().map(|b| ALPHABET[usize::from(b & 31)] as char).collect())
}

/// `ABCDEFGHJK` as `ABCDE-FGHJK`, the way it is shown.
pub fn display_code(code: &str) -> String {
    let (head, tail) = code.split_at(code.len().min(5));
    if tail.is_empty() { head.to_owned() } else { format!("{head}-{tail}") }
}

/// The code a person typed, in its canonical form, or `None` when it cannot
/// be one: wrong length or a character outside Crockford's set.
pub fn normalize_code(input: &str) -> Option<String> {
    let mut out = String::with_capacity(CODE_LEN);
    for c in input.chars() {
        let c = match c.to_ascii_uppercase() {
            '-' | ' ' => continue,
            'I' | 'L' => '1',
            'O' => '0',
            c if c.is_ascii() && ALPHABET.contains(&(c as u8)) => c,
            _ => return None,
        };
        out.push(c);
        if out.len() > CODE_LEN {
            return None;
        }
    }
    (out.len() == CODE_LEN).then_some(out)
}

/// A new token and the SHA-256 (hex) the registry keeps of it.
pub fn new_token() -> Result<(String, String), String> {
    let mut bytes = [0u8; 32];
    random_bytes(&mut bytes)?;
    let token = format!("{TOKEN_PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes));
    let hash = token_hash(&token);
    Ok((token, hash))
}

/// SHA-256 of `token` as lowercase hex.
pub fn token_hash(token: &str) -> String {
    hex(digest(&SHA256, token.as_bytes()).as_ref())
}

/// SHA-256 of `bytes` as lowercase hex (the certificate fingerprint).
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(digest(&SHA256, bytes).as_ref())
}

/// Compares two hashes in constant time.
pub fn same_hash(a: &str, b: &str) -> bool {
    verify_slices_are_equal(a.as_bytes(), b.as_bytes()).is_ok()
}

/// A short random id (8 hex characters) for a paired phone.
pub fn new_id() -> Result<String, String> {
    let mut bytes = [0u8; 4];
    random_bytes(&mut bytes)?;
    Ok(hex(&bytes))
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn codes_are_ten_crockford_characters() {
        for _ in 0..200 {
            let code = new_code().unwrap();
            assert_eq!(code.len(), CODE_LEN);
            assert!(code.bytes().all(|b| ALPHABET.contains(&b)));
            assert_eq!(normalize_code(&code).as_deref(), Some(code.as_str()));
        }
    }

    #[test]
    fn typing_forgives_case_dashes_and_look_alikes() {
        assert_eq!(normalize_code("abcde-fghjk").as_deref(), Some("ABCDEFGHJK"));
        assert_eq!(normalize_code("o1ILo 23456").as_deref(), Some("0111023456"));
        assert_eq!(normalize_code("ABCDE-FGHJ"), None);
        assert_eq!(normalize_code("ABCDE-FGHJKM"), None);
        assert_eq!(normalize_code("ABCDE-FGHJU"), None);
        assert_eq!(normalize_code("ABCDE-FGHJ\u{0130}"), None);
    }

    #[test]
    fn tokens_hash_and_compare() {
        let (token, hash) = new_token().unwrap();
        assert!(token.starts_with(TOKEN_PREFIX));
        assert_eq!(hash.len(), 64);
        assert!(same_hash(&token_hash(&token), &hash));
        let (other, _) = new_token().unwrap();
        assert!(!same_hash(&token_hash(&other), &hash));
        assert!(!same_hash("", &hash));
    }

    proptest! {
        #[test]
        fn a_shown_code_reads_back(bytes in proptest::collection::vec(0u8..32, CODE_LEN)) {
            let code: String = bytes.iter().map(|b| ALPHABET[usize::from(*b)] as char).collect();
            prop_assert_eq!(normalize_code(&display_code(&code)), Some(code.clone()));
            prop_assert_eq!(normalize_code(&display_code(&code).to_lowercase()), Some(code));
        }

        #[test]
        fn normalized_codes_are_always_canonical(input in "\\PC{0,24}") {
            if let Some(code) = normalize_code(&input) {
                prop_assert_eq!(code.len(), CODE_LEN);
                prop_assert!(code.bytes().all(|b| ALPHABET.contains(&b)));
            }
        }
    }
}
