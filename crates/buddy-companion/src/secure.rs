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
const SAS_LABEL: &str = "axross-companion-sas-2";

/// The fingerprint of a raw public key as the companion shows it: the first
/// 12 lowercase hex characters of SHA-256 over the raw key bytes (the 65-byte
/// point, not hex text, no wrapper), in three groups of four.
pub fn fingerprint_display(raw: &[u8]) -> String {
    let h = hex(&digest::digest(&digest::SHA256, raw).as_ref()[..6]);
    format!("{} {} {}", &h[..4], &h[4..8], &h[8..12])
}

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

    /// The same, as the phone's screen and the relay's notice write it
    /// (PROTOCOL.md section 13, "The fingerprint"): `3f2a 91bc 07de`. A label
    /// to tell computers apart, never something to compare as a check.
    pub fn fingerprint_display(&self) -> String {
        fingerprint_display(&self.bytes)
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

/// What a pairing's commitment is made of.
const COMMIT_LABEL: &str = "axross-companion-commit-1";

fn parts(label: &str, ps: &[&[u8]]) -> Vec<u8> {
    let mut m = Vec::new();
    for part in std::iter::once(label.as_bytes()).chain(ps.iter().copied()) {
        m.extend_from_slice(&(part.len() as u32).to_be_bytes());
        m.extend_from_slice(part);
    }
    m
}

/// What this program commits to before it reveals its nonce (review net-2
/// R1; Bluetooth numeric comparison, ZRTP): a hash of the nonce, its own
/// public key and the `context` - the session's two handshake nonces. The
/// phone checks the revealed nonce against it before it shows a number.
pub fn commitment(buddy: &PublicKey, nonce: &[u8], context: &[u8]) -> [u8; 32] {
    let m = parts(
        COMMIT_LABEL,
        &[buddy.alg.name().as_bytes(), buddy.bytes(), nonce, context],
    );
    let mut out = [0u8; 32];
    out.copy_from_slice(digest::digest(&digest::SHA256, &m).as_ref());
    out
}

/// The short number both screens show: six digits from a hash of the whole
/// pairing transcript - both public keys, both nonces, the session's
/// handshake nonces (`context`) and this program's commitment.
///
/// Why a relay cannot make the two numbers equal (review net-2 R1): the
/// number depends on both nonces, and each side's nonce is fixed before
/// the other's is known - this program commits to its nonce before the
/// phone sends its own, and reveals it only after; the phone checks the
/// reveal against the commitment. A relay that gives each side a key of
/// its own has to choose, for each side, everything it contributes before
/// it can know that side's number, so its chance is one in a million per
/// try - and a try that is not shown to the user ends in the phone's
/// lockout ([`PHONE_STRIKES`] tries).
pub fn sas(
    buddy: &PublicKey,
    companion: &PublicKey,
    buddy_nonce: &[u8],
    companion_nonce: &[u8],
    context: &[u8],
) -> String {
    let commit = commitment(buddy, buddy_nonce, context);
    let m = parts(
        SAS_LABEL,
        &[
            buddy.alg.name().as_bytes(),
            buddy.bytes(),
            companion.alg.name().as_bytes(),
            companion.bytes(),
            buddy_nonce,
            companion_nonce,
            context,
            &commit,
        ],
    );
    let d = digest::digest(&digest::SHA256, &m);
    let n = u32::from_be_bytes(d.as_ref()[..4].try_into().unwrap()) % 1_000_000;
    format!("{:03} {:03}", n / 1000, n % 1000)
}

/// How many pairings that did not end in two yes the phone allows before
/// it stops listening for [`PHONE_LOCKOUT`]: a pairing that is begun and
/// walked away from (or cancelled before the number is shown) counts - a
/// relay that tries again and again unseen is stopped by the third.
pub const PHONE_STRIKES: u32 = 3;
pub const PHONE_LOCKOUT: std::time::Duration = std::time::Duration::from_secs(600);

/// The phone's half of one pairing (what the companion does; the fake
/// companion and the tests run the same code as the Java does).
#[derive(Debug)]
pub struct PhonePairing {
    buddy: PublicKey,
    commit: [u8; 32],
    nonce: [u8; 32],
    context: Vec<u8>,
    shown: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PairError {
    /// The revealed nonce is not the one committed to (or a second reveal).
    BadCommit,
    BadRequest,
}

impl PhonePairing {
    /// `pair.begin`: the computer's key and commitment in; the phone's
    /// nonce is chosen now and revealed at once - after the commitment,
    /// before the computer's nonce. Nothing is shown yet.
    pub fn begin(
        buddy_alg: &str,
        buddy_pub: &[u8],
        commit: &[u8],
        context: &[u8],
    ) -> Result<PhonePairing, PairError> {
        let buddy =
            PublicKey::from_parts(buddy_alg, &hex(buddy_pub)).ok_or(PairError::BadRequest)?;
        let commit: [u8; 32] = commit.try_into().map_err(|_| PairError::BadRequest)?;
        Ok(PhonePairing {
            buddy,
            commit,
            nonce: random32(),
            context: context.to_vec(),
            shown: None,
        })
    }

    pub fn nonce(&self) -> &[u8; 32] {
        &self.nonce
    }

    pub fn buddy(&self) -> &PublicKey {
        &self.buddy
    }

    /// `pair.reveal`: the computer's nonce. Checked against the commitment;
    /// on a match the number to show.
    pub fn reveal(
        &mut self,
        buddy_nonce: &[u8],
        companion: &PublicKey,
    ) -> Result<String, PairError> {
        if self.shown.is_some() || buddy_nonce.len() != 32 {
            return Err(PairError::BadCommit);
        }
        let want = commitment(&self.buddy, buddy_nonce, &self.context);
        // (public values: no constant time needed, and none is secret)
        if want != self.commit {
            return Err(PairError::BadCommit);
        }
        let s = sas(
            &self.buddy,
            companion,
            buddy_nonce,
            &self.nonce,
            &self.context,
        );
        self.shown = Some(s.clone());
        Ok(s)
    }

    pub fn shown(&self) -> Option<&str> {
        self.shown.as_deref()
    }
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
    /// SHA-256 of the companion's `hello` answer as it came over the wire
    /// (review net-2 R3): a relay that edits what the phone says it is or
    /// offers - the key it names, the capabilities - changes this, and the
    /// signatures no longer match.
    pub hello: Vec<u8>,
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
            &self.hello,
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
        let mut out = Vec::with_capacity(5 + inner.len() + 16);
        self.seal_into(&mut out, &[inner])?;
        Some(out)
    }

    /// [`Half::seal_frame`] of the parts of one inner frame, appended to
    /// `out` (one copy of the bytes, sealed where they land).
    pub fn seal_into(&mut self, out: &mut Vec<u8>, parts: &[&[u8]]) -> Option<()> {
        let n = self.nonce()?;
        let at = out.len();
        out.extend_from_slice(&[0, 0, 0, 0, KIND_SEALED]);
        for p in parts {
            out.extend_from_slice(p);
        }
        let tag = self
            .key
            .seal_in_place_separate_tag(n, Aad::from([KIND_SEALED]), &mut out[at + 5..])
            .ok()?;
        out.extend_from_slice(tag.as_ref());
        let len = (out.len() - at - 4) as u32;
        out[at..at + 4].copy_from_slice(&len.to_be_bytes());
        Some(())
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

/// How long this program waits for the phone's user to confirm (the phone
/// itself gives a pairing two minutes): a minute is time to pick the phone
/// up, and trying again is one click (review net-3 N8).
pub const PAIR_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

/// Starts a pairing on an open session: this program's key and a
/// commitment to its nonce go to the companion, which answers with its
/// key and its own nonce; only then is this program's nonce revealed, the
/// phone checks it against the commitment and shows the number on its
/// screen. Nothing is kept by either side until both users confirmed.
pub fn pair_begin(s: &crate::Session, key: &BuddyKey) -> Result<PairOffer, crate::Error> {
    pair_begin_over(
        &|m, p, t| s.call(m, p, t),
        s.hello.identity.as_ref(),
        s.binding(),
        key,
    )
}

/// [`pair_begin`] over any way of calling the phone (the tests put a relay
/// between).
pub fn pair_begin_over(
    call: &dyn Fn(
        &str,
        serde_json::Value,
        std::time::Duration,
    ) -> Result<serde_json::Value, crate::Error>,
    hello_identity: Option<&PublicKey>,
    context: &[u8],
    key: &BuddyKey,
) -> Result<PairOffer, crate::Error> {
    let nonce = random32();
    let me = key.public();
    let commit = commitment(&me, &nonce, context);
    let r = call(
        "pair.begin",
        serde_json::json!({
            "buddy_alg": me.alg().name(),
            "buddy_pub": hex(me.bytes()),
            "commit": hex(&commit),
        }),
        std::time::Duration::from_secs(20),
    )?;
    let text = |k: &str| r.get(k).and_then(serde_json::Value::as_str).unwrap_or("");
    let comp = PublicKey::from_parts(text("alg"), text("pub"))
        .ok_or_else(|| crate::Error::Protocol("pair.begin: no key".into()))?;
    let their = unhex(text("nonce"))
        .filter(|n| n.len() == 32)
        .ok_or_else(|| crate::Error::Protocol("pair.begin: no nonce".into()))?;
    // (a key that is not the one hello named: not this companion; and a
    // companion whose hello named none cannot be paired - there would be
    // nothing to hold the pairing to)
    match hello_identity {
        Some(h) if h == &comp => {}
        Some(_) => return Err(crate::Error::Impostor),
        None => return Err(crate::Error::Protocol("the companion names no key".into())),
    }
    // the reveal: now, and not before the phone's nonce is known
    call(
        "pair.reveal",
        serde_json::json!({"nonce": hex(&nonce)}),
        std::time::Duration::from_secs(20),
    )?;
    Ok(PairOffer {
        sas: sas(&me, &comp, &nonce, &their, context),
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
    /// This program's key. None when it could not be read or made (review
    /// net-2 R3.1): a phone this transport is, or whose key it names, that
    /// has a pin is then refused - never talked to in the clear because the
    /// proof was not at hand.
    pub key: Option<Arc<BuddyKey>>,
    pub pins: Vec<Pin>,
    /// The phone this transport is believed to be - by its remembered
    /// address or GUID, or by the serial it claims (a claim a relay can
    /// edit, so the address counts too): when it has a pin, the companion
    /// must prove that key, whatever its hello says - never offering the
    /// exchange is a refusal, not a downgrade.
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

static ENFORCING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// This program holds pins: a wireless transport with no policy yet is not
/// talked to until it has one (review net-2 R3.4 - the first frames after
/// a phone appears must not slip in before the policy does).
pub fn set_enforcing(on: bool) {
    ENFORCING.store(on, std::sync::atomic::Ordering::SeqCst);
}

pub fn enforcing() -> bool {
    ENFORCING.load(std::sync::atomic::Ordering::SeqCst)
}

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
            hello: random32().to_vec(),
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
        let (n1, n2, ctx) = (random32(), random32(), random32());
        let s = sas(&a, &c, &n1, &n2, &ctx);
        assert_eq!(s.len(), 7);
        assert_eq!(s, sas(&a, &c, &n1, &n2, &ctx));
        // a relay gives each side a key of its own: the numbers differ
        let m = BuddyKey::generate().public();
        assert_ne!(s, sas(&a, &m, &n1, &n2, &ctx));
        assert_ne!(s, sas(&m, &c, &n1, &n2, &ctx));
        assert_ne!(s, sas(&a, &c, &n2, &n1, &ctx));
        // and so does another session's context
        assert_ne!(s, sas(&a, &c, &n1, &n2, &random32()));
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
        for tweak in 0..6 {
            let mut u = Transcript {
                client_nonce: t.client_nonce.clone(),
                companion_nonce: t.companion_nonce.clone(),
                client_eph: t.client_eph.clone(),
                companion_eph: t.companion_eph.clone(),
                challenge: t.challenge.clone(),
                buddy: t.buddy.clone(),
                companion: t.companion.clone(),
                hello: t.hello.clone(),
            };
            match tweak {
                0 => u.client_nonce[0] ^= 1,
                1 => u.companion_nonce[0] ^= 1,
                2 => u.client_eph[0] ^= 1,
                3 => u.companion_eph[0] ^= 1,
                4 => u.hello[0] ^= 1,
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

    /// The shared vector, read from protocol/fixtures/secure.json (the
    /// companion's repository holds the same file, byte for byte; its
    /// SecureTest reads it too): fixed bytes, no keys of anyone's.
    fn fixture() -> serde_json::Value {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../protocol/fixtures/secure.json");
        let text = std::fs::read_to_string(&p)
            .unwrap_or_else(|e| panic!("the shared vector {} is missing: {e}", p.display()));
        serde_json::from_str(&text).expect("the shared vector is JSON")
    }

    fn seq(start: u8, n: usize) -> Vec<u8> {
        (0..n).map(|i| start.wrapping_add(i as u8)).collect()
    }

    fn point(start: u8) -> Vec<u8> {
        let mut p = vec![4u8];
        p.extend(seq(start, 64));
        p
    }

    fn vector_transcript() -> Transcript {
        Transcript {
            client_nonce: "0a".repeat(32).into_bytes(),
            companion_nonce: "0b".repeat(32).into_bytes(),
            client_eph: point(0x90),
            companion_eph: point(0xd0),
            challenge: seq(0x30, 32),
            buddy: PublicKey::new(Alg::P256, point(0x10)).unwrap(),
            companion: PublicKey::new(Alg::P256, point(0x50)).unwrap(),
            hello: seq(0x70, 32),
        }
    }

    /// The shared vector: the companion's side (its SecureTest) computes
    /// the same from the same inputs, from the same file.
    #[test]
    fn the_shared_vector() {
        let doc = fixture();
        let want = |k: &str| {
            doc.get(k)
                .and_then(serde_json::Value::as_str)
                .unwrap_or_else(|| panic!("the vector has no {k}"))
                .to_owned()
        };
        let frames = |k: &str| -> Vec<String> {
            doc.get(k)
                .and_then(serde_json::Value::as_array)
                .unwrap_or_else(|| panic!("the vector has no {k}"))
                .iter()
                .map(|v| v.as_str().unwrap().to_owned())
                .collect()
        };
        let t = vector_transcript();
        let sha = |b: &[u8]| hex(digest::digest(&digest::SHA256, b).as_ref());
        // the pairing: commit, then reveal, one number
        let context = [t.client_nonce.clone(), t.companion_nonce.clone()].concat();
        assert_eq!(
            hex(&commitment(&t.buddy, &[1u8; 32], &context)),
            want("pair_commitment")
        );
        assert_eq!(
            sas(&t.buddy, &t.companion, &[1u8; 32], &[2u8; 32], &context),
            want("sas")
        );
        assert_eq!(sha(&t.buddy_message()), want("buddy_message_sha256"));
        assert_eq!(
            sha(&t.companion_message()),
            want("companion_message_sha256")
        );
        let shared: Vec<u8> = (0..32).map(|i| 0xa0u8.wrapping_add(i)).collect();
        let (c2s, s2c) = derive(&shared, &t);
        assert_eq!(hex(&c2s), want("client_to_companion_key"));
        assert_eq!(hex(&s2c), want("companion_to_client_key"));
        let plain = [1, b'{', b'}'];
        let mut h = Half::new(&c2s);
        let got: Vec<String> = (0..2)
            .map(|_| hex(&h.seal_frame(&plain).unwrap()))
            .collect();
        assert_eq!(got, frames("sealed_frames_client_to_companion"));
        let mut h = Half::new(&s2c);
        let got: Vec<String> = (0..2)
            .map(|_| hex(&h.seal_frame(&plain).unwrap()))
            .collect();
        assert_eq!(got, frames("sealed_frames_companion_to_client"));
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
