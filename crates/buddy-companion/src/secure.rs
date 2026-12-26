//! The companion's own authentication and an encrypted, authenticated
//! channel (review net-1 N4; docs/COMPANION.md "Authenticated channel").
//!
//! Why: on `adb tcpip` (and on any `ip:port` nothing proves to be TLS) the
//! adb connection is plaintext. The companion's token is handed over by
//! `am startservice --es token` through that connection, so a relay or a
//! fake adbd sees it, and the HMAC handshake of [`crate::auth`] then
//! proves nothing about who holds the token. Two long-term keys do:
//!
//! - the companion has a key pair in the Android Keystore (ECDSA P-256 on
//!   every phone since Android 6, Ed25519 where the phone has it) that
//!   never leaves the phone;
//! - this program has an ECDSA P-256 key per installation ([`BuddyKey`]):
//!   the one kind every phone's Java can check, from API 26 on.
//!
//! **Pairing** ([`pair_begin`], [`pair_confirm`]) happens once, over a cable
//! or a TLS transport, with a short number ([`sas`]) shown on both screens:
//! the user compares them and confirms on both. The phone keeps this
//! program's public key; this program keeps the phone's ([`Pin`]).
//!
//! **Every session** that has a pin then runs an authenticated key
//! exchange after the HMAC handshake (`secure.begin`): ECDH P-256 ephemeral
//! keys, both sides sign the whole transcript (both nonces of the
//! handshake, both ephemeral keys, a fresh challenge, both public keys)
//! with their long-term keys, and the shared secret goes through HKDF into
//! two AES-256-GCM keys, one per direction. Every later frame is
//! sealed (frame kind 4) under a counter nonce: a listener sees lengths,
//! a relay cannot sign, a replayed frame does not open.
//!
//! No downgrade: a phone this program holds a pin for that does not offer
//! the exchange, or cannot sign, is refused - never talked to in the clear.
//! Without a pin the session is as it always was, and the plaintext
//! warnings of the program's windows apply.
//!
//! Not done here (pending, docs/COMPANION.md): the ADB fast-mode helper and
//! the views' helper jars run on their own sockets and are not yet routed
//! through the channel.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};

use ring::aead::{self, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::agreement::{self, ECDH_P256, EphemeralPrivateKey, UnparsedPublicKey};
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{self, EcdsaKeyPair, KeyPair};
use ring::{digest, hkdf};

pub const CAPABILITY: &str = "auth.key";
/// Frame kind of a sealed frame.
pub const KIND_SEALED: u8 = 4;
/// What `secure.begin` and the pairing sign: bump with the format.
const LABEL: &str = "axross-companion-ake-1";
const SAS_LABEL: &str = "axross-companion-sas-1";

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

pub fn random32() -> [u8; 32] {
    let mut b = [0u8; 32];
    SystemRandom::new()
        .fill(&mut b)
        .expect("the system's random number generator");
    b
}

// --- keys ---------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alg {
    Ed25519,
    /// ECDSA over P-256 with SHA-256, DER signatures (what the Android
    /// Keystore gives on phones before Android 13).
    P256,
}

impl Alg {
    pub fn name(self) -> &'static str {
        match self {
            Alg::Ed25519 => "ed25519",
            Alg::P256 => "p256",
        }
    }

    fn key_len(self) -> usize {
        match self {
            Alg::Ed25519 => 32,
            Alg::P256 => 65,
        }
    }

    pub fn parse(s: &str) -> Option<Alg> {
        match s {
            "ed25519" => Some(Alg::Ed25519),
            "p256" => Some(Alg::P256),
            _ => None,
        }
    }
}

/// A public key to check signatures with (the raw key: 32 bytes Ed25519, or
/// the 65-byte uncompressed point of P-256).
#[derive(Clone, PartialEq, Eq)]
pub struct PublicKey {
    alg: Alg,
    bytes: Vec<u8>,
}

impl fmt::Debug for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PublicKey({})", self.fingerprint())
    }
}

impl PublicKey {
    pub fn new(alg: Alg, bytes: Vec<u8>) -> Option<PublicKey> {
        (bytes.len() == alg.key_len() && (alg != Alg::P256 || bytes[0] == 4))
            .then_some(PublicKey { alg, bytes })
    }

    pub fn from_parts(alg: &str, pub_hex: &str) -> Option<PublicKey> {
        PublicKey::new(Alg::parse(alg)?, unhex(pub_hex)?)
    }

    /// `ed25519:<hex>` - what the settings keep.
    pub fn to_pin_string(&self) -> String {
        format!("{}:{}", self.alg.name(), hex(&self.bytes))
    }

    pub fn from_pin_string(s: &str) -> Option<PublicKey> {
        let (a, h) = s.split_once(':')?;
        PublicKey::from_parts(a, h)
    }

    pub fn alg(&self) -> Alg {
        self.alg
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The first 12 hex characters of SHA-256 of the key: what a window
    /// shows to tell keys apart.
    pub fn fingerprint(&self) -> String {
        hex(&digest::digest(&digest::SHA256, &self.bytes).as_ref()[..6])
    }

    pub fn verify(&self, msg: &[u8], sig: &[u8]) -> bool {
        let alg: &dyn signature::VerificationAlgorithm = match self.alg {
            Alg::Ed25519 => &signature::ED25519,
            Alg::P256 => &signature::ECDSA_P256_SHA256_ASN1,
        };
        signature::UnparsedPublicKey::new(alg, &self.bytes)
            .verify(msg, sig)
            .is_ok()
    }
}

/// This program's key (one per installation): ECDSA P-256 (SHA-256, DER
/// signatures - what every Android since 6 verifies with `Signature`).
pub struct BuddyKey {
    pair: EcdsaKeyPair,
    pkcs8: Vec<u8>,
}

impl fmt::Debug for BuddyKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "BuddyKey({})", self.public().fingerprint())
    }
}

impl BuddyKey {
    pub fn generate() -> BuddyKey {
        let doc = EcdsaKeyPair::generate_pkcs8(
            &signature::ECDSA_P256_SHA256_ASN1_SIGNING,
            &SystemRandom::new(),
        )
        .expect("the system's random number generator");
        BuddyKey::from_pkcs8(doc.as_ref()).expect("a key just generated")
    }

    pub fn from_pkcs8(b: &[u8]) -> Option<BuddyKey> {
        Some(BuddyKey {
            pair: EcdsaKeyPair::from_pkcs8(
                &signature::ECDSA_P256_SHA256_ASN1_SIGNING,
                b,
                &SystemRandom::new(),
            )
            .ok()?,
            pkcs8: b.to_vec(),
        })
    }

    /// For the key file (kept private, 0600) - never logged.
    pub fn to_pkcs8(&self) -> &[u8] {
        &self.pkcs8
    }

    pub fn public(&self) -> PublicKey {
        PublicKey {
            alg: Alg::P256,
            bytes: self.pair.public_key().as_ref().to_vec(),
        }
    }

    pub fn sign(&self, msg: &[u8]) -> Vec<u8> {
        self.pair
            .sign(&SystemRandom::new(), msg)
            .expect("the system's random number generator")
            .as_ref()
            .to_vec()
    }
}

// --- pairing ------------------------------------------------------------------------------------

/// The short number both screens show: six digits from a hash of both
/// public keys and both nonces. A relay that sits between the two has to
/// give each side a key of its own, so the two numbers differ - except
/// once in a million tries, which the phone's single-use pairing window
/// (it accepts one, for two minutes) allows one of.
pub fn sas(
    buddy: &PublicKey,
    companion: &PublicKey,
    buddy_nonce: &[u8],
    companion_nonce: &[u8],
) -> String {
    let mut m = Vec::new();
    for part in [
        SAS_LABEL.as_bytes(),
        buddy.alg.name().as_bytes(),
        buddy.bytes(),
        companion.alg.name().as_bytes(),
        companion.bytes(),
        buddy_nonce,
        companion_nonce,
    ] {
        m.extend_from_slice(&(part.len() as u32).to_be_bytes());
        m.extend_from_slice(part);
    }
    let d = digest::digest(&digest::SHA256, &m);
    let n = u32::from_be_bytes(d.as_ref()[..4].try_into().unwrap()) % 1_000_000;
    format!("{:03} {:03}", n / 1000, n % 1000)
}

// --- the key exchange ---------------------------------------------------------------------------

/// What both sides sign: everything that decides the session.
pub struct Transcript {
    pub client_nonce: Vec<u8>,
    pub companion_nonce: Vec<u8>,
    pub client_eph: Vec<u8>,
    pub companion_eph: Vec<u8>,
    pub challenge: Vec<u8>,
    pub buddy: PublicKey,
    pub companion: PublicKey,
}

impl Transcript {
    fn bytes(&self, role: &str, with_companion_eph: bool) -> Vec<u8> {
        let mut m = Vec::new();
        let empty: &[u8] = &[];
        for part in [
            LABEL.as_bytes(),
            role.as_bytes(),
            &self.client_nonce,
            &self.companion_nonce,
            &self.client_eph,
            if with_companion_eph {
                &self.companion_eph
            } else {
                empty
            },
            &self.challenge,
            self.buddy.alg.name().as_bytes(),
            self.buddy.bytes(),
            self.companion.alg.name().as_bytes(),
            self.companion.bytes(),
        ] {
            m.extend_from_slice(&(part.len() as u32).to_be_bytes());
            m.extend_from_slice(part);
        }
        m
    }

    /// What this program signs (it does not know the companion's ephemeral
    /// key yet).
    pub fn buddy_message(&self) -> Vec<u8> {
        self.bytes("buddy", false)
    }

    /// What the companion signs.
    pub fn companion_message(&self) -> Vec<u8> {
        self.bytes("companion", true)
    }

    fn salt(&self) -> Vec<u8> {
        digest::digest(&digest::SHA256, &self.companion_message())
            .as_ref()
            .to_vec()
    }
}

/// An ephemeral ECDH P-256 key.
pub struct Ephemeral {
    sk: EphemeralPrivateKey,
    /// The uncompressed point (65 bytes).
    pub public: Vec<u8>,
}

impl Ephemeral {
    pub fn generate() -> Ephemeral {
        let sk = EphemeralPrivateKey::generate(&ECDH_P256, &SystemRandom::new())
            .expect("the system's random number generator");
        let public = sk.compute_public_key().expect("ECDH").as_ref().to_vec();
        Ephemeral { sk, public }
    }

    /// The shared secret with the peer's public key (None: not a point on
    /// the curve).
    pub fn agree(self, peer: &[u8]) -> Option<Vec<u8>> {
        if peer.len() != 65 || peer[0] != 4 {
            return None;
        }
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

/// The two directions' keys from the shared secret and the transcript:
/// `(client to companion, companion to client)`.
pub fn derive(shared: &[u8], t: &Transcript) -> ([u8; 32], [u8; 32]) {
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, &t.salt()).extract(shared);
    let mut out = [[0u8; 32]; 2];
    for (i, info) in [b"axross c2s".as_slice(), b"axross s2c".as_slice()]
        .into_iter()
        .enumerate()
    {
        prk.expand(&[info], Len(32))
            .and_then(|o| o.fill(&mut out[i]))
            .expect("32 bytes of HKDF output");
    }
    (out[0], out[1])
}

/// One direction of the sealed channel: a key and a counter.
pub struct Half {
    key: LessSafeKey,
    counter: u64,
}

impl Half {
    pub fn new(key: &[u8; 32]) -> Half {
        Half {
            key: LessSafeKey::new(UnboundKey::new(&aead::AES_256_GCM, key).unwrap()),
            counter: 0,
        }
    }

    fn nonce(&mut self) -> Option<Nonce> {
        let c = self.counter;
        self.counter = c.checked_add(1)?;
        let mut n = [0u8; 12];
        n[4..].copy_from_slice(&c.to_be_bytes());
        Some(Nonce::assume_unique_for_key(n))
    }

    /// A whole frame (`kind` and payload) sealed, as the bytes that go on
    /// the wire: `length | 4 | ciphertext+tag`.
    pub fn seal_frame(&mut self, inner: &[u8]) -> Option<Vec<u8>> {
        let mut buf = inner.to_vec();
        let n = self.nonce()?;
        self.key
            .seal_in_place_append_tag(n, Aad::from([KIND_SEALED]), &mut buf)
            .ok()?;
        let mut out = Vec::with_capacity(5 + buf.len());
        out.extend_from_slice(&((buf.len() + 1) as u32).to_be_bytes());
        out.push(KIND_SEALED);
        out.extend_from_slice(&buf);
        Some(out)
    }

    /// The inner frame (`kind` and payload) of a sealed payload; None for
    /// anything that does not authenticate (a changed, replayed, reordered
    /// or foreign frame).
    pub fn open(&mut self, sealed: Vec<u8>) -> Option<Vec<u8>> {
        let mut buf = sealed;
        let n = self.nonce()?;
        let plain = self
            .key
            .open_in_place(n, Aad::from([KIND_SEALED]), &mut buf)
            .ok()?
            .len();
        buf.truncate(plain);
        Some(buf)
    }
}

/// A frame's bytes (`length | kind | payload`) as the inner of a sealed one.
pub fn inner_of(frame: &[u8]) -> &[u8] {
    &frame[4..]
}

// --- pairing, over a session ---------------------------------------------------------------------

/// What the companion answered to `pair.begin`: its key, and the number
/// both screens show (the phone shows the same one).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairOffer {
    pub sas: String,
    pub companion: PublicKey,
}

/// How long the phone waits for its user to confirm.
pub const PAIR_WAIT: std::time::Duration = std::time::Duration::from_secs(130);

/// Starts a pairing on an open session: this program's public key goes to
/// the companion, which shows the number on the phone and answers with its
/// own key. Nothing is kept by either side until both users confirmed.
pub fn pair_begin(s: &crate::Session, key: &BuddyKey) -> Result<PairOffer, crate::Error> {
    let nonce = random32();
    let me = key.public();
    let r = s.call(
        "pair.begin",
        serde_json::json!({
            "buddy_alg": me.alg().name(),
            "buddy_pub": hex(me.bytes()),
            "nonce": hex(&nonce),
        }),
        std::time::Duration::from_secs(20),
    )?;
    let text = |k: &str| r.get(k).and_then(serde_json::Value::as_str).unwrap_or("");
    let comp = PublicKey::from_parts(text("alg"), text("pub"))
        .ok_or_else(|| crate::Error::Protocol("pair.begin: no key".into()))?;
    let their = unhex(text("nonce"))
        .filter(|n| n.len() == 32)
        .ok_or_else(|| crate::Error::Protocol("pair.begin: no nonce".into()))?;
    // (a key that is not the one hello named: not this companion)
    if s.hello.identity.as_ref().is_some_and(|h| h != &comp) {
        return Err(crate::Error::Impostor);
    }
    Ok(PairOffer {
        sas: sas(&me, &comp, &nonce, &their),
        companion: comp,
    })
}

/// The user here says the numbers match; the phone's user confirms there
/// (this waits for them, [`PAIR_WAIT`]). The phone's key comes back to be
/// pinned.
pub fn pair_confirm(s: &crate::Session, offer: &PairOffer) -> Result<PublicKey, crate::Error> {
    s.call("pair.confirm", serde_json::json!({}), PAIR_WAIT)?;
    Ok(offer.companion.clone())
}

/// The numbers did not match, or the user said no: the phone forgets the
/// offer.
pub fn pair_cancel(s: &crate::Session) {
    let _ = s.call(
        "pair.cancel",
        serde_json::json!({}),
        std::time::Duration::from_secs(5),
    );
}

// --- policy: what a transport is held to --------------------------------------------------------

/// A phone's pinned companion key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pin {
    /// The phone's own serial (`ro.serialno`): who it is.
    pub phone: String,
    pub key: PublicKey,
}

/// What a transport's companion sessions are held to.
#[derive(Clone)]
pub struct Policy {
    pub key: Arc<BuddyKey>,
    pub pins: Vec<Pin>,
    /// The phone this transport is believed to be (a verified known phone):
    /// when it has a pin, the companion must prove that key - never
    /// offering the exchange is a refusal, not a downgrade.
    pub expect: Option<String>,
}

/// Who a transport's companion proved to be.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Authenticated {
    pub phone: String,
    pub key: PublicKey,
}

#[derive(Default)]
struct Registry {
    policy: HashMap<String, Policy>,
    /// Who a transport's companion proved to be, and by how many sessions
    /// that stands now (it goes with the last of them).
    proven: HashMap<String, (Authenticated, usize)>,
}

static REGISTRY: Mutex<Option<Registry>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut Registry) -> R) -> R {
    let mut g = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(Registry::default))
}

/// The policy for a transport's sessions (None: as they always were).
pub fn set_policy(transport: &str, p: Option<Policy>) {
    with(|r| match p {
        Some(p) => {
            if r.policy.len() < 256 || r.policy.contains_key(transport) {
                r.policy.insert(transport.to_owned(), p);
            }
        }
        None => {
            r.policy.remove(transport);
        }
    });
}

pub fn policy_for(transport: &str) -> Option<Policy> {
    with(|r| r.policy.get(transport).cloned())
}

/// Alive as long as a session that proved its companion's key: the
/// transport's "authenticated" stands only while one does.
pub struct AuthGuard {
    transport: String,
}

impl Drop for AuthGuard {
    fn drop(&mut self) {
        with(|r| {
            if let Some(e) = r.proven.get_mut(&self.transport) {
                e.1 = e.1.saturating_sub(1);
                if e.1 == 0 {
                    r.proven.remove(&self.transport);
                }
            }
        });
    }
}

/// Noted by a session that proved its companion's key.
pub fn note_authenticated(transport: &str, a: Authenticated) -> AuthGuard {
    with(|r| {
        let e = r
            .proven
            .entry(transport.to_owned())
            .or_insert_with(|| (a.clone(), 0));
        // (another phone at that transport now: the old proof is void)
        if e.0 != a {
            *e = (a, 0);
        }
        e.1 += 1;
    });
    AuthGuard {
        transport: transport.to_owned(),
    }
}

/// Who the companion on this transport has proven to be: while a session
/// that did is open.
pub fn authenticated(transport: &str) -> Option<Authenticated> {
    with(|r| r.proven.get(transport).map(|e| e.0.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn transcript(buddy: &BuddyKey, comp: &PublicKey) -> Transcript {
        Transcript {
            client_nonce: random32().to_vec(),
            companion_nonce: random32().to_vec(),
            client_eph: random32().to_vec(),
            companion_eph: random32().to_vec(),
            challenge: random32().to_vec(),
            buddy: buddy.public(),
            companion: comp.clone(),
        }
    }

    #[test]
    fn keys_round_trip_and_sign() {
        let k = BuddyKey::generate();
        let again = BuddyKey::from_pkcs8(k.to_pkcs8()).unwrap();
        assert_eq!(k.public(), again.public());
        let p = k.public();
        assert_eq!(p.alg(), Alg::P256);
        let s = k.sign(b"hello");
        assert!(p.verify(b"hello", &s));
        assert!(!p.verify(b"hellp", &s));
        assert!(!BuddyKey::generate().public().verify(b"hello", &s));
        let pin = p.to_pin_string();
        assert_eq!(PublicKey::from_pin_string(&pin).unwrap(), p);
        assert!(PublicKey::from_pin_string("ed25519:zz").is_none());
        assert!(PublicKey::from_pin_string("rsa:00").is_none());
        assert!(
            PublicKey::from_pin_string("ed25519:00").is_none(),
            "wrong length"
        );
        assert_eq!(format!("{k:?}"), format!("BuddyKey({})", p.fingerprint()));
        assert!(!format!("{k:?}").contains(&hex(k.to_pkcs8())));
    }

    #[test]
    fn p256_signatures_verify() {
        let rng = SystemRandom::new();
        let doc = signature::EcdsaKeyPair::generate_pkcs8(
            &signature::ECDSA_P256_SHA256_ASN1_SIGNING,
            &rng,
        )
        .unwrap();
        let kp = signature::EcdsaKeyPair::from_pkcs8(
            &signature::ECDSA_P256_SHA256_ASN1_SIGNING,
            doc.as_ref(),
            &rng,
        )
        .unwrap();
        let pk = PublicKey::new(Alg::P256, kp.public_key().as_ref().to_vec()).unwrap();
        let sig = kp.sign(&rng, b"m").unwrap();
        assert!(pk.verify(b"m", sig.as_ref()));
        assert!(!pk.verify(b"n", sig.as_ref()));
    }

    #[test]
    fn the_number_depends_on_everything_it_says() {
        let (a, c) = (BuddyKey::generate().public(), BuddyKey::generate().public());
        let (n1, n2) = (random32(), random32());
        let s = sas(&a, &c, &n1, &n2);
        assert_eq!(s.len(), 7);
        assert_eq!(s, sas(&a, &c, &n1, &n2));
        // a relay gives each side a key of its own: the numbers differ
        let m = BuddyKey::generate().public();
        assert_ne!(s, sas(&a, &m, &n1, &n2));
        assert_ne!(s, sas(&m, &c, &n1, &n2));
        assert_ne!(s, sas(&a, &c, &n2, &n1));
    }

    #[test]
    fn both_sides_derive_the_same_keys_and_seal_both_ways() {
        let buddy = BuddyKey::generate();
        let comp = BuddyKey::generate().public();
        let mut t = transcript(&buddy, &comp);
        let (a, b) = (Ephemeral::generate(), Ephemeral::generate());
        t.client_eph = a.public.clone();
        t.companion_eph = b.public.clone();
        let (pa, pb) = (a.public.clone(), b.public.clone());
        let s1 = a.agree(&pb).unwrap();
        let s2 = b.agree(&pa).unwrap();
        assert_eq!(s1, s2);
        let (c2s, s2c) = derive(&s1, &t);
        assert_ne!(c2s, s2c);
        assert_eq!((c2s, s2c), derive(&s2, &t));
        let (mut tx, mut rx) = (Half::new(&c2s), Half::new(&c2s));
        let sealed = tx.seal_frame(&[1, b'h', b'i']).unwrap();
        assert_eq!(&sealed[4..5], &[KIND_SEALED]);
        assert!(
            !sealed.windows(2).any(|w| w == b"hi"),
            "the text is not on the wire"
        );
        assert_eq!(rx.open(sealed[5..].to_vec()).unwrap(), vec![1, b'h', b'i']);
        // a replay, a reorder and a changed byte do not open
        let (mut tx, mut rx) = (Half::new(&c2s), Half::new(&c2s));
        let f1 = tx.seal_frame(&[1, 1]).unwrap();
        let f2 = tx.seal_frame(&[1, 2]).unwrap();
        assert!(rx.open(f2[5..].to_vec()).is_none(), "out of order");
        let mut rx = Half::new(&c2s);
        assert!(rx.open(f1[5..].to_vec()).is_some());
        assert!(rx.open(f1[5..].to_vec()).is_none(), "replayed");
        let mut bad = f2[5..].to_vec();
        bad[0] ^= 1;
        let mut rx = Half::new(&c2s);
        let _ = rx.open(f1[5..].to_vec());
        assert!(rx.open(bad).is_none(), "changed");
        // the other direction's key does not open it
        let mut other = Half::new(&s2c);
        assert!(other.open(f1[5..].to_vec()).is_none());
    }

    #[test]
    fn the_transcript_binds_every_part() {
        let buddy = BuddyKey::generate();
        let comp = BuddyKey::generate();
        let t = transcript(&buddy, &comp.public());
        let m = t.companion_message();
        let sig = comp.sign(&m);
        assert!(comp.public().verify(&t.companion_message(), &sig));
        // the same signature over another session's transcript fails: it
        // cannot be replayed into a new session
        for tweak in 0..5 {
            let mut u = Transcript {
                client_nonce: t.client_nonce.clone(),
                companion_nonce: t.companion_nonce.clone(),
                client_eph: t.client_eph.clone(),
                companion_eph: t.companion_eph.clone(),
                challenge: t.challenge.clone(),
                buddy: t.buddy.clone(),
                companion: t.companion.clone(),
            };
            match tweak {
                0 => u.client_nonce[0] ^= 1,
                1 => u.companion_nonce[0] ^= 1,
                2 => u.client_eph[0] ^= 1,
                3 => u.companion_eph[0] ^= 1,
                _ => u.challenge[0] ^= 1,
            }
            assert!(
                !comp.public().verify(&u.companion_message(), &sig),
                "{tweak}"
            );
        }
        // the roles are apart: a buddy signature is not a companion's
        assert_ne!(t.buddy_message(), t.companion_message());
    }

    /// The inputs of the shared test vector (the companion's
    /// protocol/fixtures/secure.json): fixed bytes, no keys of anyone's.
    fn vector_transcript() -> Transcript {
        let seq = |start: u8, n: usize| {
            (0..n)
                .map(|i| start.wrapping_add(i as u8))
                .collect::<Vec<u8>>()
        };
        let mut buddy = vec![4u8];
        buddy.extend(seq(0x10, 64));
        let mut comp = vec![4u8];
        comp.extend(seq(0x50, 64));
        let mut ceph = vec![4u8];
        ceph.extend(seq(0x90, 64));
        let mut keph = vec![4u8];
        keph.extend(seq(0xd0, 64));
        Transcript {
            client_nonce: "0a".repeat(32).into_bytes(),
            companion_nonce: "0b".repeat(32).into_bytes(),
            client_eph: ceph,
            companion_eph: keph,
            challenge: seq(0x30, 32),
            buddy: PublicKey::new(Alg::P256, buddy).unwrap(),
            companion: PublicKey::new(Alg::P256, comp).unwrap(),
        }
    }

    /// The shared vector: the companion's side (protocol/fixtures/
    /// secure.json, its SecureTest) computes the same from the same inputs.
    #[test]
    fn the_shared_vector() {
        let t = vector_transcript();
        let sha = |b: &[u8]| hex(digest::digest(&digest::SHA256, b).as_ref());
        assert_eq!(
            sas(&t.buddy, &t.companion, &[1u8; 32], &[2u8; 32]),
            "470 288"
        );
        assert_eq!(
            sha(&t.buddy_message()),
            "300350e8410d68030b01d005bd90fb13fbe3a2a4ebf1164ff5637a2500239b86"
        );
        assert_eq!(
            sha(&t.companion_message()),
            "2e36ff733c1e1acc4e2d8eeb72a7d748532cc91fa2f03c30170b270529534918"
        );
        let shared: Vec<u8> = (0..32).map(|i| 0xa0u8.wrapping_add(i)).collect();
        let (c2s, s2c) = derive(&shared, &t);
        assert_eq!(
            hex(&c2s),
            "cf7bbecaf902b5268a80f62a57d5d33a46276c548477775a47e63e1b2b661e92"
        );
        assert_eq!(
            hex(&s2c),
            "e50d97487189850e8fda09a731381c0c724ca130c9b016a8419b069dc7d9de7a"
        );
        let mut h = Half::new(&c2s);
        assert_eq!(
            hex(&h.seal_frame(&[1, b'{', b'}']).unwrap()),
            "0000001404b7f9bfd59ec2caa4f373785da8ecd056846c71"
        );
        assert_eq!(
            hex(&h.seal_frame(&[1, b'{', b'}']).unwrap()),
            "0000001404f7c2dfb2eadb308d54161b64734ca615e4e557"
        );
    }

    #[test]
    fn a_point_off_the_curve_is_no_key() {
        let mut off = vec![4u8];
        off.extend_from_slice(&[1u8; 64]);
        assert!(Ephemeral::generate().agree(&off).is_none());
        assert!(Ephemeral::generate().agree(&[0u8; 65]).is_none());
        assert!(Ephemeral::generate().agree(&[1u8; 32]).is_none());
    }
}
