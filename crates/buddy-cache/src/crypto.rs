//! The row seal: ChaCha20-Poly1305 with a random nonce per row, the
//! associated data binding the row to its format, its phone, its table,
//! its row key and its group (the conversation it is in); row keys and
//! group keys are HMAC-SHA256 of the row's own key, so no id, number or
//! name of the phone is in the file. Both keys come from the phone's one
//! master key (the keyring's) by HKDF-SHA256 with different labels.
//!
//! Format 1 (0.3.0's first files) bound no group: [`Keys::open_v1`] reads
//! it once, for the migration to format 2 (crate::store).

use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey};
use ring::hkdf;
use ring::hmac;
use ring::rand::{SecureRandom, SystemRandom};

/// The blob's format byte (a later format gets another); it is in the
/// associated data too.
pub const FORMAT: u8 = 2;
const FORMAT_V1: u8 = 1;
const NONCE: usize = 12;
const TAG: usize = 16;
/// Plaintexts are padded to a multiple of this.
pub const PAD: usize = 64;
/// Row and group keys: HMAC-SHA256 cut to this many bytes.
pub const KEY_LEN: usize = 16;
/// HKDF's salt (the keys stay those of format 1: its files migrate).
const SALT: &[u8] = b"axross-buddy-cache v1";
const DOMAIN_V1: &[u8] = b"axross-buddy-cache v1";
const DOMAIN: &[u8] = b"axross-buddy-cache v2";

/// A master key (32 bytes), overwritten when dropped.
pub struct Master([u8; 32]);

impl Master {
    pub fn random() -> Result<Master, String> {
        let mut k = [0u8; 32];
        SystemRandom::new()
            .fill(&mut k)
            .map_err(|_| "the system's random source failed".to_owned())?;
        Ok(Master(k))
    }

    pub fn from_bytes(b: &[u8]) -> Option<Master> {
        <[u8; 32]>::try_from(b).ok().map(Master)
    }

    /// As the keyrings keep it: 64 lower-case hex digits (text, for the
    /// Secret Service's text/plain).
    pub fn to_hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }

    pub fn from_hex(s: &[u8]) -> Option<Master> {
        let s = std::str::from_utf8(s).ok()?.trim();
        if s.len() != 64 || !s.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let mut k = [0u8; 32];
        for (i, b) in k.iter_mut().enumerate() {
            *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?;
        }
        Some(Master(k))
    }
}

impl Drop for Master {
    fn drop(&mut self) {
        self.0.iter_mut().for_each(|b| *b = 0);
        std::hint::black_box(&self.0);
    }
}

impl std::fmt::Debug for Master {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Master(<hidden>)")
    }
}

struct Len(usize);

impl hkdf::KeyType for Len {
    fn len(&self) -> usize {
        self.0
    }
}

/// The keys of one phone's file.
pub struct Keys {
    seal: LessSafeKey,
    index: hmac::Key,
    device: String,
    rng: SystemRandom,
}

/// A row that does not open: another key, another place, damaged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unauthentic;

/// The seal key and the index key of a master key (two HKDF labels).
fn derive(master: &Master) -> ([u8; 32], [u8; 32]) {
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, SALT).extract(&master.0);
    let mut enc = [0u8; 32];
    let mut idx = [0u8; 32];
    prk.expand(&[b"enc"], Len(32))
        .and_then(|o| o.fill(&mut enc))
        .expect("HKDF of 32 bytes");
    prk.expand(&[b"idx"], Len(32))
        .and_then(|o| o.fill(&mut idx))
        .expect("HKDF of 32 bytes");
    (enc, idx)
}

/// A SHA-256 (the manifests of crate::store).
pub fn digest(b: &[u8]) -> [u8; 32] {
    let d = ring::digest::digest(&ring::digest::SHA256, b);
    let mut out = [0u8; 32];
    out.copy_from_slice(d.as_ref());
    out
}

impl Keys {
    pub fn new(master: &Master, device: &str) -> Keys {
        let (mut enc, mut idx) = derive(master);
        let seal = LessSafeKey::new(UnboundKey::new(&CHACHA20_POLY1305, &enc).expect("32 bytes"));
        let index = hmac::Key::new(hmac::HMAC_SHA256, &idx);
        enc.iter_mut().chain(idx.iter_mut()).for_each(|b| *b = 0);
        std::hint::black_box((&enc, &idx));
        Keys {
            seal,
            index,
            device: device.to_owned(),
            rng: SystemRandom::new(),
        }
    }

    /// The keyed hash of a row's own key (`what`: "rk" or "grp").
    pub fn hash(&self, what: &str, tbl: u8, natural: &str) -> [u8; KEY_LEN] {
        let mut ctx = hmac::Context::with_key(&self.index);
        for part in [
            what.as_bytes(),
            self.device.as_bytes(),
            &[tbl],
            natural.as_bytes(),
        ] {
            ctx.update(&(part.len() as u32).to_be_bytes());
            ctx.update(part);
        }
        let tag = ctx.sign();
        let mut out = [0u8; KEY_LEN];
        out.copy_from_slice(&tag.as_ref()[..KEY_LEN]);
        out
    }

    fn aad(&self, tbl: u8, rk: &[u8], grp: &[u8]) -> Vec<u8> {
        let mut a =
            Vec::with_capacity(DOMAIN.len() + self.device.len() + rk.len() + grp.len() + 24);
        for part in [DOMAIN, &[FORMAT], self.device.as_bytes(), &[tbl], rk, grp] {
            a.extend_from_slice(&(part.len() as u32).to_be_bytes());
            a.extend_from_slice(part);
        }
        a
    }

    fn aad_v1(&self, tbl: u8, rk: &[u8]) -> Vec<u8> {
        let mut a = Vec::new();
        for part in [DOMAIN_V1, self.device.as_bytes(), &[tbl], rk] {
            a.extend_from_slice(&(part.len() as u32).to_be_bytes());
            a.extend_from_slice(part);
        }
        a
    }

    /// `plain` padded and sealed for the row `rk` of table `tbl` in group
    /// `grp` (empty: none).
    pub fn seal(&self, tbl: u8, rk: &[u8], grp: &[u8], plain: &[u8]) -> Result<Vec<u8>, String> {
        let mut nonce = [0u8; NONCE];
        self.rng
            .fill(&mut nonce)
            .map_err(|_| "the system's random source failed".to_owned())?;
        let padded = plain.len().div_ceil(PAD).max(1) * PAD;
        let mut buf = Vec::with_capacity(1 + NONCE + padded + TAG);
        buf.push(FORMAT);
        buf.extend_from_slice(&nonce);
        let start = buf.len();
        buf.extend_from_slice(plain);
        // (spaces: JSON reads past trailing whitespace)
        buf.resize(start + padded, b' ');
        let mut body = buf.split_off(start);
        self.seal
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(self.aad(tbl, rk, grp)),
                &mut body,
            )
            .map_err(|_| "sealing failed".to_owned())?;
        buf.extend_from_slice(&body);
        Ok(buf)
    }

    /// A blob of row `rk` of table `tbl` in group `grp` opened (its
    /// padding kept).
    pub fn open(
        &self,
        tbl: u8,
        rk: &[u8],
        grp: &[u8],
        blob: &[u8],
    ) -> Result<Vec<u8>, Unauthentic> {
        self.open_with(FORMAT, self.aad(tbl, rk, grp), blob)
    }

    /// A blob of format 1 (no group bound) opened: the migration only.
    pub fn open_v1(&self, tbl: u8, rk: &[u8], blob: &[u8]) -> Result<Vec<u8>, Unauthentic> {
        self.open_with(FORMAT_V1, self.aad_v1(tbl, rk), blob)
    }

    fn open_with(&self, format: u8, aad: Vec<u8>, blob: &[u8]) -> Result<Vec<u8>, Unauthentic> {
        if blob.len() < 1 + NONCE + TAG || blob[0] != format {
            return Err(Unauthentic);
        }
        let nonce =
            Nonce::try_assume_unique_for_key(&blob[1..1 + NONCE]).map_err(|_| Unauthentic)?;
        let mut body = blob[1 + NONCE..].to_vec();
        let plain = self
            .seal
            .open_in_place(nonce, Aad::from(aad), &mut body)
            .map_err(|_| Unauthentic)?;
        Ok(plain.to_vec())
    }

    /// A format-1 blob made (the migration's tests).
    #[doc(hidden)]
    pub fn seal_v1(&self, tbl: u8, rk: &[u8], plain: &[u8]) -> Vec<u8> {
        let nonce = [9u8; NONCE];
        let mut body = plain.to_vec();
        body.resize(plain.len().div_ceil(PAD).max(1) * PAD, b' ');
        self.seal
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(self.aad_v1(tbl, rk)),
                &mut body,
            )
            .expect("seal");
        let mut out = vec![FORMAT_V1];
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&body);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(dev: &str) -> Keys {
        Keys::new(&Master::from_bytes(&[7u8; 32]).unwrap(), dev)
    }

    #[test]
    fn a_row_opens_only_where_it_was_sealed() {
        let k = keys("d1");
        let rk = k.hash("rk", 2, "sms:1");
        let g = k.hash("grp", 2, "t:5");
        let b = k.seal(2, &rk, &g, b"{\"body\":\"hello\"}").unwrap();
        assert_eq!(b.len(), 1 + 12 + 64 + 16, "padded to 64");
        let p = k.open(2, &rk, &g, &b).unwrap();
        assert!(p.starts_with(b"{\"body\":\"hello\"}"));
        assert!(p[16..].iter().all(|c| *c == b' '));
        // another row, another table, another phone, another key: refused
        let rk2 = k.hash("rk", 2, "sms:2");
        assert_eq!(k.open(2, &rk2, &g, &b), Err(Unauthentic));
        assert_eq!(k.open(3, &rk, &g, &b), Err(Unauthentic));
        // another conversation
        let g6 = k.hash("grp", 2, "t:6");
        assert_eq!(k.open(2, &rk, &g6, &b), Err(Unauthentic));
        assert_eq!(k.open(2, &rk, &[], &b), Err(Unauthentic));
        assert_eq!(keys("d2").open(2, &rk, &g, &b), Err(Unauthentic));
        let other = Keys::new(&Master::from_bytes(&[8u8; 32]).unwrap(), "d1");
        assert_eq!(other.open(2, &rk, &g, &b), Err(Unauthentic));
        // a flipped bit; the format byte changed
        let mut bad = b.clone();
        bad[20] ^= 1;
        assert_eq!(k.open(2, &rk, &g, &bad), Err(Unauthentic));
        assert_eq!(k.open(2, &rk, &g, &b[..20]), Err(Unauthentic));
        let mut v1 = b.clone();
        v1[0] = FORMAT_V1;
        assert_eq!(k.open(2, &rk, &g, &v1), Err(Unauthentic));
        // format 1 reads only as format 1
        let old = k.seal_v1(2, &rk, b"old");
        assert!(k.open_v1(2, &rk, &old).unwrap().starts_with(b"old"));
        assert_eq!(k.open(2, &rk, &[], &old), Err(Unauthentic));
    }

    #[test]
    fn nonces_differ_and_hashes_are_keyed() {
        let k = keys("d1");
        let rk = k.hash("rk", 1, "x");
        assert_ne!(
            k.seal(1, &rk, &[], b"same").unwrap(),
            k.seal(1, &rk, &[], b"same").unwrap()
        );
        assert_ne!(k.hash("rk", 1, "x"), k.hash("grp", 1, "x"));
        assert_ne!(k.hash("rk", 1, "x"), k.hash("rk", 2, "x"));
        assert_ne!(k.hash("rk", 1, "x"), keys("d2").hash("rk", 1, "x"));
        // (length-prefixed: no two splits of one string collide - here
        // "rk"+"ab"+[1]+"X" and "rk"+"a"+[b'b']+"\x01X" are the same bytes)
        let ab = Keys::new(&Master::from_bytes(&[7u8; 32]).unwrap(), "ab");
        let a = Keys::new(&Master::from_bytes(&[7u8; 32]).unwrap(), "a");
        assert_ne!(ab.hash("rk", 1, "X"), a.hash("rk", b'b', "\u{1}X"));
    }

    /// The seal key and the index key differ (two HKDF labels).
    #[test]
    fn the_two_keys_differ() {
        let (e, i) = derive(&Master::from_bytes(&[3u8; 32]).unwrap());
        assert_ne!(e, i);
        assert_ne!(e, [3u8; 32]);
    }

    #[test]
    fn the_tag_length_is_rings() {
        assert_eq!(TAG, ring::aead::CHACHA20_POLY1305.tag_len());
        assert_eq!(NONCE, ring::aead::NONCE_LEN);
    }

    #[test]
    fn hex_round_trip() {
        let m = Master::random().unwrap();
        let h = m.to_hex();
        assert_eq!(h.len(), 64);
        assert_eq!(Master::from_hex(h.as_bytes()).unwrap().0, m.0);
        assert!(Master::from_hex(b"xyz").is_none());
        assert!(Master::from_hex(&[b'g'; 64]).is_none());
        assert_eq!(format!("{m:?}"), "Master(<hidden>)");
    }
}
