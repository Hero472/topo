// src/core/invite_code.rs

use rand::RngExt;
use serde::{Deserialize, Serialize};
use std::fmt;

/// A short, shareable code like "xk7m2p"
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct InviteCode(pub String);

// Ambiguous characters removed: 0/O, 1/l/I
const ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
const CODE_LENGTH: usize = 6; // 31^6 ≈ 887M possibilities
/// The invite link's secret: 31^22, about 109 bits, far too many to guess.
const KEY_LENGTH: usize = 22;

/// `len` characters from the code alphabet, which leaves out look-alikes (0/o, 1/l).
pub fn random_string(len: usize) -> String {
    let mut rng = rand::rng();
    (0..len).map(|_| ALPHABET[rng.random_range(0..ALPHABET.len())] as char).collect()
}

/// A new secret for an invite link.
pub fn invite_key() -> String {
    random_string(KEY_LENGTH)
}

impl InviteCode {
    pub fn generate() -> Self {
        Self(random_string(CODE_LENGTH))
    }

    /// A code as a person typed it: case, spaces and dashes don't matter.
    pub fn from_input(input: &str) -> Self {
        Self(input.chars().filter(|c| !c.is_whitespace() && *c != '-').flat_map(char::to_lowercase).collect())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for InviteCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        return write!(f, "{}", self.0)
    }
}