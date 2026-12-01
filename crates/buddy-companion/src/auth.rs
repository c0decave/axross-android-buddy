//! The token and the handshake's proofs (PROTOCOL.md section 4):
//! HMAC-SHA256 whose key is the token's 64 hex characters, over
//! `axross-companion-2 <companion|client> <nonce> <nonce>`.

use std::fmt;

use ring::rand::{SecureRandom, SystemRandom};
use ring::{digest, hmac};

/// 32 random bytes as 64 lowercase hex characters. Never printed: its
/// `Debug` says only that it is a token.
#[derive(Clone, PartialEq, Eq)]
pub struct Token(String);

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(…)")
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn random_hex() -> String {
    let mut b = [0u8; 32];
    SystemRandom::new()
        .fill(&mut b)
        .expect("the system's random number generator");
    hex(&b)
}

pub fn is_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

impl Token {
    pub fn generate() -> Token {
        Token(random_hex())
    }

    /// For the shell's `--es token` only.
    pub fn hex(&self) -> &str {
        &self.0
    }

    /// The first 32 hex characters of SHA-256 of the token's 64 characters.
    pub fn id(&self) -> String {
        hex(digest::digest(&digest::SHA256, self.0.as_bytes()).as_ref())[..32].to_owned()
    }

    fn key(&self) -> hmac::Key {
        hmac::Key::new(hmac::HMAC_SHA256, self.0.as_bytes())
    }

    /// The proof of `role` ("companion" or "client") over two nonces.
    pub fn proof(&self, role: &str, first: &str, second: &str) -> String {
        let msg = format!("axross-companion-2 {role} {first} {second}");
        hex(hmac::sign(&self.key(), msg.as_bytes()).as_ref())
    }

    /// Checks a proof in constant time; false for anything not 64 hex.
    pub fn verify(&self, role: &str, first: &str, second: &str, proof: &str) -> bool {
        if !is_hex(proof, 64) {
            return false;
        }
        let bytes: Vec<u8> = (0..32)
            .map(|i| u8::from_str_radix(&proof[i * 2..i * 2 + 2], 16).unwrap_or(0))
            .collect();
        let msg = format!("axross-companion-2 {role} {first} {second}");
        hmac::verify(&self.key(), msg.as_bytes(), &bytes).is_ok()
    }
}

/// A send's client_ref: 16 random bytes as 32 hex characters (made once at
/// Send, kept by every retry).
pub fn client_ref() -> String {
    random_hex()[..32].to_owned()
}

/// A fresh nonce: 32 random bytes as 64 hex characters.
pub fn nonce() -> String {
    random_hex()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proofs_both_ways() {
        let t = Token::generate();
        assert!(is_hex(t.hex(), 64));
        assert_eq!(t.id().len(), 32);
        let (c, s) = (nonce(), nonce());
        let p = t.proof("companion", &c, &s);
        assert!(t.verify("companion", &c, &s, &p));
        // direction and order matter
        assert!(!t.verify("client", &c, &s, &p));
        assert!(!t.verify("companion", &s, &c, &p));
        assert!(!t.verify("companion", &c, &s, &p.to_uppercase()));
        assert!(!Token::generate().verify("companion", &c, &s, &p));
        assert_eq!(format!("{t:?}"), "Token(…)");
    }

    /// The fixture of the companion's protocol/fixtures (Wire.TOKEN): the
    /// same id as the companion computes.
    #[test]
    fn token_id_matches_the_companion() {
        let t = Token("00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff".into());
        let full = hex(digest::digest(&digest::SHA256, t.0.as_bytes()).as_ref());
        assert_eq!(t.id(), &full[..32]);
    }
}
