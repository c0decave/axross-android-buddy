//! The fake companion's side of the authenticated, sealed channel (review
//! net-1 N4): its own key pair (Ed25519, or ECDSA P-256 as the Android
//! Keystore gives on phones before Android 13), the pairing number, the key
//! exchange and the sealed frames - written again here from the protocol's
//! text, not shared with the program's crate, so the two meet only on the
//! wire.

use ring::aead::{self, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::agreement::{self, ECDH_P256, EphemeralPrivateKey, UnparsedPublicKey};
use ring::rand::SystemRandom;
use ring::signature::{self, EcdsaKeyPair, Ed25519KeyPair, KeyPair};
use ring::{digest, hkdf};

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    (0..s.len() / 2)
        .map(|i| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok())
        .collect()
}

/// The phone's key (a Keystore key that never leaves it).
#[derive(Clone)]
pub struct FakeIdentity {
    alg: &'static str,
    pkcs8: Vec<u8>,
}

impl std::fmt::Debug for FakeIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "FakeIdentity({})", self.alg)
    }
}

impl FakeIdentity {
    pub fn ed25519() -> FakeIdentity {
        FakeIdentity {
            alg: "ed25519",
            pkcs8: Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
                .unwrap()
                .as_ref()
                .to_vec(),
        }
    }

    pub fn p256() -> FakeIdentity {
        FakeIdentity {
            alg: "p256",
            pkcs8: EcdsaKeyPair::generate_pkcs8(
                &signature::ECDSA_P256_SHA256_ASN1_SIGNING,
                &SystemRandom::new(),
            )
            .unwrap()
            .as_ref()
            .to_vec(),
        }
    }

    pub fn alg(&self) -> &'static str {
        self.alg
    }

    pub fn public(&self) -> Vec<u8> {
        if self.alg == "ed25519" {
            Ed25519KeyPair::from_pkcs8(&self.pkcs8)
                .unwrap()
                .public_key()
                .as_ref()
                .to_vec()
        } else {
            EcdsaKeyPair::from_pkcs8(
                &signature::ECDSA_P256_SHA256_ASN1_SIGNING,
                &self.pkcs8,
                &SystemRandom::new(),
            )
            .unwrap()
            .public_key()
            .as_ref()
            .to_vec()
        }
    }

    pub fn sign(&self, msg: &[u8]) -> Vec<u8> {
        if self.alg == "ed25519" {
            Ed25519KeyPair::from_pkcs8(&self.pkcs8)
                .unwrap()
                .sign(msg)
                .as_ref()
                .to_vec()
        } else {
            let rng = SystemRandom::new();
            EcdsaKeyPair::from_pkcs8(
                &signature::ECDSA_P256_SHA256_ASN1_SIGNING,
                &self.pkcs8,
                &rng,
            )
            .unwrap()
            .sign(&rng, msg)
            .unwrap()
            .as_ref()
            .to_vec()
        }
    }
}

/// Checks the buddy's signature (ECDSA P-256, DER: its key's kind).
pub fn verify_buddy(alg: &str, public: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    alg == "p256"
        && public.len() == 65
        && signature::UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_ASN1, public)
            .verify(msg, sig)
            .is_ok()
}

/// SHA-256.
pub fn sha256(b: &[u8]) -> Vec<u8> {
    digest::digest(&digest::SHA256, b).as_ref().to_vec()
}

fn part(m: &mut Vec<u8>, p: &[u8]) {
    m.extend_from_slice(&(p.len() as u32).to_be_bytes());
    m.extend_from_slice(p);
}

/// What the buddy commits to before it reveals its nonce.
pub fn commitment(buddy_alg: &str, buddy: &[u8], nonce: &[u8], context: &[u8]) -> Vec<u8> {
    let mut m = Vec::new();
    for p in [
        b"axross-companion-commit-1".as_slice(),
        buddy_alg.as_bytes(),
        buddy,
        nonce,
        context,
    ] {
        part(&mut m, p);
    }
    digest::digest(&digest::SHA256, &m).as_ref().to_vec()
}

/// The six digits both screens show.
pub fn sas(
    buddy_alg: &str,
    buddy: &[u8],
    comp_alg: &str,
    comp: &[u8],
    bn: &[u8],
    cn: &[u8],
    context: &[u8],
) -> String {
    let commit = commitment(buddy_alg, buddy, bn, context);
    let mut m = Vec::new();
    for p in [
        b"axross-companion-sas-2".as_slice(),
        buddy_alg.as_bytes(),
        buddy,
        comp_alg.as_bytes(),
        comp,
        bn,
        cn,
        context,
        &commit,
    ] {
        part(&mut m, p);
    }
    let d = digest::digest(&digest::SHA256, &m);
    let n = u32::from_be_bytes(d.as_ref()[..4].try_into().unwrap()) % 1_000_000;
    format!("{:03} {:03}", n / 1000, n % 1000)
}

/// The transcript, `role` "buddy" (no companion ephemeral key) or
/// "companion".
#[allow(clippy::too_many_arguments)]
pub fn transcript(
    role: &str,
    client_nonce: &str,
    companion_nonce: &str,
    client_eph: &[u8],
    companion_eph: &[u8],
    challenge: &[u8],
    buddy: (&str, &[u8]),
    comp: (&str, &[u8]),
    hello: &[u8],
) -> Vec<u8> {
    let mut m = Vec::new();
    for p in [
        b"axross-companion-ake-1".as_slice(),
        role.as_bytes(),
        client_nonce.as_bytes(),
        companion_nonce.as_bytes(),
        client_eph,
        companion_eph,
        challenge,
        buddy.0.as_bytes(),
        buddy.1,
        comp.0.as_bytes(),
        comp.1,
        hello,
    ] {
        part(&mut m, p);
    }
    m
}

pub struct Ephemeral {
    sk: EphemeralPrivateKey,
    pub public: Vec<u8>,
}

impl Ephemeral {
    pub fn generate() -> Ephemeral {
        let sk = EphemeralPrivateKey::generate(&ECDH_P256, &SystemRandom::new()).unwrap();
        let public = sk.compute_public_key().unwrap().as_ref().to_vec();
        Ephemeral { sk, public }
    }

    pub fn agree(self, peer: &[u8]) -> Option<Vec<u8>> {
        agreement::agree_ephemeral(self.sk, &UnparsedPublicKey::new(&ECDH_P256, peer), |s| {
            s.to_vec()
        })
        .ok()
    }
}

struct Len(usize);
impl hkdf::KeyType for Len {
    fn len(&self) -> usize {
        self.0
    }
}

/// (client to companion, companion to client).
pub fn derive(shared: &[u8], companion_message: &[u8]) -> ([u8; 32], [u8; 32]) {
    let salt = digest::digest(&digest::SHA256, companion_message);
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, salt.as_ref()).extract(shared);
    let mut out = [[0u8; 32]; 2];
    for (i, info) in [b"axross c2s".as_slice(), b"axross s2c".as_slice()]
        .into_iter()
        .enumerate()
    {
        prk.expand(&[info], Len(32))
            .unwrap()
            .fill(&mut out[i])
            .unwrap();
    }
    (out[0], out[1])
}

pub struct Half {
    key: LessSafeKey,
    counter: u64,
}

impl Half {
    pub fn new(k: &[u8; 32]) -> Half {
        Half {
            key: LessSafeKey::new(UnboundKey::new(&aead::AES_256_GCM, k).unwrap()),
            counter: 0,
        }
    }

    fn nonce(&mut self) -> Nonce {
        let mut n = [0u8; 12];
        n[4..].copy_from_slice(&self.counter.to_be_bytes());
        self.counter += 1;
        Nonce::assume_unique_for_key(n)
    }

    /// `frame` is a whole frame (`length | kind | payload`).
    pub fn seal(&mut self, frame: &[u8]) -> Vec<u8> {
        let mut buf = frame[4..].to_vec();
        let n = self.nonce();
        self.key
            .seal_in_place_append_tag(n, Aad::from([4u8]), &mut buf)
            .unwrap();
        let mut out = ((buf.len() + 1) as u32).to_be_bytes().to_vec();
        out.push(4);
        out.extend_from_slice(&buf);
        out
    }

    pub fn open(&mut self, mut sealed: Vec<u8>) -> Option<Vec<u8>> {
        let n = self.nonce();
        let len = self
            .key
            .open_in_place(n, Aad::from([4u8]), &mut sealed)
            .ok()?
            .len();
        sealed.truncate(len);
        Some(sealed)
    }
}
