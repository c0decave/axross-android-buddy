//! APK signatures, schemes v2 and v3 (the APK Signing Block before the ZIP
//! central directory): the signer's certificate found, its signature over
//! the signed data verified with the public key, the public key compared
//! with the certificate's, and the content digests (1 MiB chunks of the
//! entries, the central directory and the end record) recomputed and
//! compared. What comes out is the signing certificate's SHA-256 - the
//! value a pin compares (as `apksigner verify --print-certs` prints it).
//!
//! RSA (PKCS#1 v1.5 and PSS, SHA-256 and SHA-512, 2048 bits or more) and
//! ECDSA P-256 with SHA-256 are verified; an APK with only other
//! algorithms (DSA, ECDSA with SHA-512), with only the v1 (JAR) signature,
//! or with more than one signer is refused - never taken unchecked.

use crate::der::{self, expect, items};

pub type Result<T> = std::result::Result<T, String>;

const MAGIC: &[u8; 16] = b"APK Sig Block 42";
pub const V2: u32 = 0x7109_871a;
pub const V3: u32 = 0xf053_68c0;
const CHUNK: usize = 1 << 20;

/// The APK's signer, verified.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signer {
    /// 2 or 3.
    pub scheme: u8,
    /// The signing certificate (DER) and its SHA-256.
    pub cert: Vec<u8>,
    pub cert_sha256: [u8; 32],
    /// The signature algorithms verified (their APK ids).
    pub algorithms: Vec<u32>,
}

// (review 0.2.0 security I1: every offset and length comes from the file,
// so every sum here is checked - no overflow panic in a debug build, no
// wrap-around in a release one)
fn u32le(b: &[u8], i: usize) -> Result<u32> {
    b.get(i..i.checked_add(4).ok_or("cut short")?)
        .map(|x| u32::from_le_bytes(x.try_into().unwrap()))
        .ok_or_else(|| "cut short".to_owned())
}
fn u64le(b: &[u8], i: usize) -> Result<u64> {
    b.get(i..i.checked_add(8).ok_or("cut short")?)
        .map(|x| u64::from_le_bytes(x.try_into().unwrap()))
        .ok_or_else(|| "cut short".to_owned())
}

/// A length-prefixed (u32) piece at the start of `b`, and the rest.
fn lp(b: &[u8]) -> Result<(&[u8], &[u8])> {
    let n = usize::try_from(u32le(b, 0)?).map_err(|_| "a length past the end")?;
    let end = n.checked_add(4).ok_or("a length past the end")?;
    let v = b.get(4..end).ok_or("a length past the end")?;
    Ok((v, &b[end..]))
}

/// The pieces of a length-prefixed sequence.
fn seq(mut b: &[u8]) -> Result<Vec<&[u8]>> {
    let mut out = Vec::new();
    while !b.is_empty() {
        if out.len() >= 64 {
            return Err("too many elements".into());
        }
        let (v, rest) = lp(b)?;
        out.push(v);
        b = rest;
    }
    Ok(out)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hash {
    Sha256,
    Sha512,
}

fn hash_of(alg: u32) -> Option<Hash> {
    match alg {
        0x0101 | 0x0103 | 0x0201 => Some(Hash::Sha256),
        0x0102 | 0x0104 => Some(Hash::Sha512),
        _ => None,
    }
}

/// The SubjectPublicKeyInfo of a certificate (its raw DER).
pub fn cert_spki(cert: &[u8]) -> Result<&[u8]> {
    let (c, rest) = expect(cert, 0x30)?;
    if !rest.is_empty() {
        return Err("bytes after the certificate".into());
    }
    let (tbs, _) = expect(c.value, 0x30)?;
    let f = items(tbs.value, 16)?;
    let skip = usize::from(f.first().is_some_and(|t| t.tag == 0xa0));
    // serial, signature algorithm, issuer, validity, subject, key
    let spki = f.get(skip + 5).ok_or("no public key in the certificate")?;
    if spki.tag != 0x30 {
        return Err("a bad public key field".into());
    }
    Ok(spki.raw)
}

/// The key's algorithm OID, its parameter OID (a curve) if any, and the
/// key bits.
fn spki_parts(spki: &[u8]) -> Result<(String, Option<String>, &[u8])> {
    let (s, _) = expect(spki, 0x30)?;
    let f = items(s.value, 2)?;
    let [alg, bits] = f.as_slice() else {
        return Err("a bad public key".into());
    };
    let a = items(alg.value, 2)?;
    let oid = der::oid(a.first().ok_or("no algorithm")?.value)?;
    let param = a
        .get(1)
        .filter(|p| p.tag == 0x06)
        .map(|p| der::oid(p.value))
        .transpose()?;
    if bits.tag != 0x03 || bits.value.first() != Some(&0) {
        return Err("a bad public key bit string".into());
    }
    Ok((oid, param, &bits.value[1..]))
}

fn verify_sig(alg: u32, spki: &[u8], msg: &[u8], sig: &[u8]) -> Result<()> {
    use ring::signature as s;
    let (oid, param, key) = spki_parts(spki)?;
    let rsa = oid == "1.2.840.113549.1.1.1";
    let ec_p256 = oid == "1.2.840.10045.2.1" && param.as_deref() == Some("1.2.840.10045.3.1.7");
    // (an RSA modulus of 2048 bits makes a public key of about 270 bytes of
    // DER; 1024 bits about 140: said as what it is, never "does not verify")
    if rsa && key.len() < 256 {
        return Err("the signing key is an RSA key shorter than 2048 bits: refused".into());
    }
    let algo: &dyn s::VerificationAlgorithm = match (alg, rsa, ec_p256) {
        (0x0101, true, _) => &s::RSA_PSS_2048_8192_SHA256,
        (0x0102, true, _) => &s::RSA_PSS_2048_8192_SHA512,
        (0x0103, true, _) => &s::RSA_PKCS1_2048_8192_SHA256,
        (0x0104, true, _) => &s::RSA_PKCS1_2048_8192_SHA512,
        (0x0201, _, true) => &s::ECDSA_P256_SHA256_ASN1,
        _ => {
            return Err(format!(
                "signature algorithm {alg:#06x} with key {oid} is not verified here"
            ));
        }
    };
    s::UnparsedPublicKey::new(algo, key)
        .verify(msg, sig)
        .map_err(|_| {
            "the signature does not verify: the APK was changed or not signed by this key"
                .to_owned()
        })
}

/// The APK's signer, verified (v3 where it has one, else v2).
///
/// The v3.1 block (`0x1b93ad61`, Android 13+, used for a rotated signing
/// key) is not read (review 0.2.0 security I2): Android takes v3.1 over
/// v3 when both are there, so after a key rotation this reports the v3
/// (original) signer, not the one Android shows. The two pins this is
/// used for (the companion and Magisk) name their original certificate;
/// if a maker rotates its key, the pin no longer matches and the APK is
/// refused - never taken under another key.
pub fn verify(apk: &[u8]) -> Result<Signer> {
    verify_file(std::io::Cursor::new(apk))
}

/// The most a signing block may hold here (a real one is a few KiB, a
/// padded one to 4 KiB, with a source stamp some more).
pub const MAX_BLOCK: u64 = 16 << 20;

/// [`verify`] of an APK read in place (review 0.2.2 final, N-8): only the
/// end record (at most 64 KiB), the signing block (at most [`MAX_BLOCK`])
/// and one 1 MiB chunk at a time are held - however large the APK, the
/// content digest is computed as the file is read.
pub fn verify_file<R: std::io::Read + std::io::Seek>(mut r: R) -> Result<Signer> {
    use std::io::SeekFrom;
    let io = |e: std::io::Error| format!("the APK does not read: {e}");
    let len = r.seek(SeekFrom::End(0)).map_err(io)?;
    if len < 22 {
        return Err("not an APK (too short)".into());
    }
    // the end record: in the last 64 KiB and 22 bytes
    let tail_len = len.min(22 + 65_535);
    let tail_at = len - tail_len;
    let mut tail = vec![0u8; tail_len as usize];
    r.seek(SeekFrom::Start(tail_at)).map_err(io)?;
    r.read_exact(&mut tail).map_err(io)?;
    let e = (0..=tail.len() - 22)
        .rev()
        .find(|&i| tail[i..i + 4] == [0x50, 0x4b, 0x05, 0x06])
        .ok_or("not an APK (no ZIP end record)")?;
    let eocd_start = tail_at + e as u64;
    let eocd = tail[e..].to_vec();
    // (Android's rule: the comment the end record names reaches exactly to the
    // end of the file - bytes after it, or a second record inside a long
    // comment, are not an APK)
    let comment = usize::from(u16::from_le_bytes([eocd[20], eocd[21]]));
    if eocd.len() != 22 + comment {
        return Err("the ZIP end record's comment does not reach the end of the file".into());
    }
    let cd_size = u64::from(u32le(&eocd, 12)?);
    let cd_start = u64::from(u32le(&eocd, 16)?);
    if cd_start.checked_add(cd_size) != Some(eocd_start) {
        return Err("the central directory is not right before the end record".into());
    }
    if cd_start < 32 {
        return Err(
            "no APK Signing Block: the APK has no v2/v3 signature (a v1-only APK is not accepted)"
                .into(),
        );
    }
    let mut foot = [0u8; 24];
    r.seek(SeekFrom::Start(cd_start - 24)).map_err(io)?;
    r.read_exact(&mut foot).map_err(io)?;
    if &foot[8..] != MAGIC {
        return Err(
            "no APK Signing Block: the APK has no v2/v3 signature (a v1-only APK is not accepted)"
                .into(),
        );
    }
    let size = u64le(&foot, 0)?;
    let block_start = size
        .checked_add(8)
        .and_then(|n| cd_start.checked_sub(n))
        .ok_or("a signing block larger than the APK")?;
    if size + 8 > MAX_BLOCK {
        return Err("the signing block is too large".into());
    }
    let mut block = vec![0u8; (size + 8) as usize];
    r.seek(SeekFrom::Start(block_start)).map_err(io)?;
    r.read_exact(&mut block).map_err(io)?;
    let pairs = block_pairs(&block, size)?;
    let digest = |hash: Hash| -> Result<Vec<u8>> {
        let mut e = eocd.clone();
        e[16..20].copy_from_slice(
            &u32::try_from(block_start)
                .map_err(|_| "an APK over 4 GiB")?
                .to_le_bytes(),
        );
        content_digest_of(
            &mut r,
            &[(0, block_start), (cd_start, eocd_start)],
            &e,
            hash,
        )
    };
    verify_block(&block, &pairs, digest)
}

/// The signing block's (id, value) pairs, their ranges in `block` (its
/// first 8 bytes the size, its last 24 the size again and the magic).
fn block_pairs(block: &[u8], size: u64) -> Result<Vec<(u32, std::ops::Range<usize>)>> {
    if u64le(block, 0)? != size {
        return Err("the signing block's two sizes differ".into());
    }
    let mut pairs = Vec::new();
    let mut at = 8usize;
    let end = block
        .len()
        .checked_sub(24)
        .ok_or("a broken signing block")?;
    while at < end {
        let len = u64le(block, at)?;
        let next = usize::try_from(len)
            .ok()
            .and_then(|l| l.checked_add(8))
            .and_then(|l| l.checked_add(at))
            .filter(|&n| len >= 4 && n <= end)
            .ok_or("a broken signing block")?;
        let id = u32le(block, at + 8)?;
        pairs.push((id, at + 12..next));
        at = next;
        if pairs.len() > 64 {
            return Err("too many entries in the signing block".into());
        }
    }
    Ok(pairs)
}

/// The content digest (chunked, as v2/v3 define it) of the `sections` of
/// `r` (start, end) and the end record `eocd`, read one 1 MiB chunk at a
/// time.
fn content_digest_of<R: std::io::Read + std::io::Seek>(
    r: &mut R,
    sections: &[(u64, u64)],
    eocd: &[u8],
    hash: Hash,
) -> Result<Vec<u8>> {
    let alg = match hash {
        Hash::Sha256 => &ring::digest::SHA256,
        Hash::Sha512 => &ring::digest::SHA512,
    };
    let mut digests = Vec::new();
    let mut count = 0u32;
    let mut one = |chunk: &[u8]| {
        let mut c = ring::digest::Context::new(alg);
        c.update(&[0xa5]);
        c.update(&(chunk.len() as u32).to_le_bytes());
        c.update(chunk);
        digests.extend_from_slice(c.finish().as_ref());
        count += 1;
    };
    let mut buf = vec![0u8; CHUNK];
    for &(start, end) in sections {
        r.seek(std::io::SeekFrom::Start(start))
            .map_err(|e| format!("the APK does not read: {e}"))?;
        let mut at = start;
        while at < end {
            let n = (end - at).min(CHUNK as u64) as usize;
            r.read_exact(&mut buf[..n])
                .map_err(|e| format!("the APK does not read: {e}"))?;
            one(&buf[..n]);
            at += n as u64;
        }
    }
    for chunk in eocd.chunks(CHUNK) {
        one(chunk);
    }
    let mut top = ring::digest::Context::new(alg);
    top.update(&[0x5a]);
    top.update(&count.to_le_bytes());
    top.update(&digests);
    Ok(top.finish().as_ref().to_vec())
}

/// The signature in `block` verified (v3 before v2, one signer, its key
/// its certificate's) and its content digest compared with `digest`'s.
fn verify_block(
    block: &[u8],
    pairs: &[(u32, std::ops::Range<usize>)],
    mut digest: impl FnMut(Hash) -> Result<Vec<u8>>,
) -> Result<Signer> {
    // (a v3.1 block names a rotated key that Android goes by: not read here,
    // so not accepted - a pin on the old key would never notice the change)
    if pairs.iter().any(|(id, _)| *id == V31) {
        return Err(
            "the APK has a v3.1 signing block (a rotated signing key), which is not supported here"
                .into(),
        );
    }
    let (scheme, range) = pairs
        .iter()
        .find(|(id, _)| *id == V3)
        .map(|(_, r)| (3u8, r.clone()))
        .or_else(|| {
            pairs
                .iter()
                .find(|(id, _)| *id == V2)
                .map(|(_, r)| (2u8, r.clone()))
        })
        .ok_or("no v2 or v3 signature in the signing block")?;
    let block = &block[range];
    let (signers, _) = lp(block)?;
    let signers = seq(signers)?;
    let [signer] = signers.as_slice() else {
        return Err(format!(
            "{} signers: exactly one is accepted",
            signers.len()
        ));
    };
    let (signed, rest) = lp(signer)?;
    let rest = if scheme == 3 {
        rest.get(8..).ok_or("cut short")?
    } else {
        rest
    };
    let (sigs, rest) = lp(rest)?;
    let (pubkey, _) = lp(rest)?;
    // the signed data: digests, certificates, ...
    let (digests, srest) = lp(signed)?;
    let (certs, after_certs) = lp(srest)?;
    // (a v2 signature that says "there is a v3 signature too" while the block
    // has none: the v3 block was cut out, the APK is not taken as v2 only)
    if scheme == 2 && says_v3_follows(after_certs) {
        return Err(
            "the v2 signature says a v3 signature must be there, and none is: a stripped signature"
                .into(),
        );
    }
    let certs = seq(certs)?;
    let cert = *certs.first().ok_or("no certificate")?;
    if cert_spki(cert)? != pubkey {
        return Err("the signer's public key is not its certificate's".into());
    }
    let mut verified = Vec::new();
    for s in seq(sigs)? {
        let alg = u32le(s, 0)?;
        let (sig, _) = lp(s.get(4..).ok_or("cut short")?)?;
        if hash_of(alg).is_none() {
            continue;
        }
        // (an algorithm once: a block that lists one again would have the
        // whole file read once more for each - review 0.2.2 release, L-8)
        if verified.contains(&alg) {
            return Err("a signature algorithm listed twice".into());
        }
        verify_sig(alg, pubkey, signed, sig)?;
        verified.push(alg);
    }
    if verified.is_empty() {
        return Err("no signature with an algorithm verified here".into());
    }
    let mut checked = [false, false];
    let mut seen = Vec::new();
    // (each hash's content digest computed once: one pass over the file)
    let mut computed: [Option<Vec<u8>>; 2] = [None, None];
    for d in seq(digests)? {
        let alg = u32le(d, 0)?;
        let (want, _) = lp(d.get(4..).ok_or("cut short")?)?;
        if seen.contains(&alg) {
            return Err("a content digest listed twice".into());
        }
        seen.push(alg);
        if !verified.contains(&alg) {
            continue;
        }
        let Some(h) = hash_of(alg) else { continue };
        let idx = usize::from(h == Hash::Sha512);
        if computed[idx].is_none() {
            computed[idx] = Some(digest(h)?);
        }
        if computed[idx].as_deref() != Some(want) {
            return Err(
                "the APK's content does not match its signature (changed after signing)".into(),
            );
        }
        checked[idx] = true;
    }
    if !checked.iter().any(|c| *c) {
        return Err("no content digest for the verified signature".into());
    }
    let sha = ring::digest::digest(&ring::digest::SHA256, cert);
    Ok(Signer {
        scheme,
        cert: cert.to_vec(),
        cert_sha256: sha.as_ref().try_into().unwrap(),
        algorithms: verified,
    })
}

/// The v2 signer's stripping-protection attribute (`0xbeeff00d`): the
/// schemes (u32 ids) the APK was signed with beside v2.
const STRIPPING_PROTECTION: u32 = 0xbeef_f00d;

/// Whether the v2 signer's additional attributes (after the certificates,
/// a length-prefixed list of length-prefixed `id, value`) hold the
/// stripping-protection attribute naming scheme 3.
fn says_v3_follows(attrs: &[u8]) -> bool {
    let Ok((list, _)) = lp(attrs) else {
        return false;
    };
    let mut at = list;
    while let Ok((one, rest)) = lp(at) {
        if let (Ok(id), Some(v)) = (u32le(one, 0), one.get(4..))
            && id == STRIPPING_PROTECTION
            && v.as_chunks::<4>()
                .0
                .iter()
                .any(|c| *c == 3u32.to_le_bytes())
        {
            return true;
        }
        at = rest;
    }
    false
}

/// The v3.1 block (Android 13+, a rotated key's own signer).
pub const V31: u32 = 0x1b93_ad61;
/// A v3 signer's proof-of-rotation attribute (its lineage).
const PROOF_OF_ROTATION: u32 = 0x3ba0_6f8c;

/// The certificates an APK's signing block names (0.2.2: what an install
/// compares with the installed app's) - read, NOT verified: nothing here
/// decides trust (Android checks the signature when it installs; a forged
/// block only fools a comparison that the install itself then refuses).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BlockCerts {
    /// The SHA-256 of the signer Android goes by: v3.1's where there is
    /// one, else v3's, else v2's.
    pub current: Option<[u8; 32]>,
    /// Every certificate named: each scheme's signers and the keys a v3 or
    /// v3.1 lineage rotated from. Two APKs whose lists share one are of
    /// one signer line (an update in place can work); none shared, it
    /// can't.
    pub all: Vec<[u8; 32]>,
}

fn sha256(b: &[u8]) -> [u8; 32] {
    ring::digest::digest(&ring::digest::SHA256, b)
        .as_ref()
        .try_into()
        .unwrap()
}

/// A v3 lineage's certificates: `u32 version`, then length-prefixed nodes
/// of (length-prefixed signed data: the certificate, an algorithm), flags,
/// an algorithm, a signature. A lineage that does not parse adds nothing.
fn lineage(attr: &[u8], out: &mut Vec<[u8; 32]>) {
    let Some(rest) = attr.get(4..) else { return };
    let Ok(nodes) = seq(rest) else { return };
    for n in nodes {
        if let Ok((signed, _)) = lp(n)
            && let Ok((cert, _)) = lp(signed)
            && !cert.is_empty()
        {
            out.push(sha256(cert));
        }
    }
}

/// One scheme's value: its signers' certificates (and, `v3`, their
/// lineages); the first signer's first certificate first.
fn scheme_certs(value: &[u8], v3: bool) -> Result<Vec<[u8; 32]>> {
    let (signers, _) = lp(value)?;
    let mut out = Vec::new();
    for signer in seq(signers)? {
        let (signed, _) = lp(signer)?;
        let (_digests, rest) = lp(signed)?;
        let (certs, rest) = lp(rest)?;
        for c in seq(certs)? {
            out.push(sha256(c));
        }
        if v3 {
            // (min and max SDK, then the additional attributes)
            let attrs = rest.get(8..).ok_or("cut short")?;
            let (attrs, _) = lp(attrs)?;
            for a in seq(attrs)? {
                if u32le(a, 0)? == PROOF_OF_ROTATION {
                    lineage(&a[4..], &mut out);
                }
            }
        }
    }
    if out.is_empty() {
        return Err("no certificate".into());
    }
    Ok(out)
}

/// [`BlockCerts`] of a signing block: its bytes from the first size field
/// to the magic (the 16 bytes right before the central directory).
pub fn block_certs(block: &[u8]) -> Result<BlockCerts> {
    let len = block.len();
    if len < 32 || &block[len - 16..] != MAGIC {
        return Err("not an APK Signing Block".into());
    }
    let size = u64le(block, 0)?;
    if size != (len - 8) as u64 || u64le(block, len - 24)? != size {
        return Err("the signing block's sizes are not its length".into());
    }
    let mut pairs = Vec::new();
    let (mut at, end) = (8usize, len - 24);
    while at < end {
        let n = u64le(block, at)?;
        let next = usize::try_from(n)
            .ok()
            .and_then(|l| l.checked_add(8))
            .and_then(|l| l.checked_add(at))
            .filter(|&x| n >= 4 && x <= end)
            .ok_or("a broken signing block")?;
        pairs.push((u32le(block, at + 8)?, &block[at + 12..next]));
        at = next;
        if pairs.len() > 64 {
            return Err("too many entries in the signing block".into());
        }
    }
    let mut out = BlockCerts::default();
    for id in [V31, V3, V2] {
        for (_, v) in pairs.iter().filter(|(i, _)| *i == id) {
            let certs = scheme_certs(v, id != V2)?;
            if out.current.is_none() {
                out.current = certs.first().copied();
            }
            for c in certs {
                if !out.all.contains(&c) && out.all.len() < 64 {
                    out.all.push(c);
                }
            }
        }
    }
    if out.current.is_none() {
        return Err("no v2, v3 or v3.1 signer in the signing block".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A v3.1 block (a rotated signing key) is refused, not passed over: a
    /// pin on the old key would never notice the rotation (review 1, L6).
    #[test]
    fn a_v3_1_block_is_refused() {
        let pairs = vec![(V2, 0..0), (V3, 0..0), (V31, 0..0)];
        let e = verify_block(&[], &pairs, |_| Err("not reached".into())).unwrap_err();
        assert!(e.contains("v3.1"), "{e}");
    }

    fn lpv(b: &[u8]) -> Vec<u8> {
        [&(b.len() as u32).to_le_bytes()[..], b].concat()
    }

    /// A signing block of `pairs` (id, value).
    fn block(pairs: &[(u32, Vec<u8>)]) -> Vec<u8> {
        let mut body = Vec::new();
        for (id, v) in pairs {
            body.extend_from_slice(&((v.len() + 4) as u64).to_le_bytes());
            body.extend_from_slice(&id.to_le_bytes());
            body.extend_from_slice(v);
        }
        let size = (body.len() + 8 + 16) as u64;
        [&size.to_le_bytes()[..], &body, &size.to_le_bytes(), MAGIC].concat()
    }

    /// One v3 signer of `cert`, its lineage naming `old` (unverified: only
    /// the structure).
    fn v3(cert: &[u8], old: Option<&[u8]>) -> Vec<u8> {
        let mut attrs = Vec::new();
        if let Some(o) = old {
            let node = lpv(&[
                lpv(&[lpv(o), 0x0201u32.to_le_bytes().to_vec()].concat()),
                vec![0; 8],
                lpv(b"sig"),
            ]
            .concat());
            let lineage = [&1u32.to_le_bytes()[..], &node].concat();
            attrs = lpv(&[&PROOF_OF_ROTATION.to_le_bytes()[..], &lineage].concat());
        }
        let signed = [
            lpv(&[]),
            lpv(&lpv(cert)),
            vec![28, 0, 0, 0, 0xff, 0xff, 0xff, 0x7f],
            lpv(&attrs),
        ]
        .concat();
        let signer = [
            lpv(&signed),
            vec![28, 0, 0, 0, 0xff, 0xff, 0xff, 0x7f],
            lpv(&[]),
            lpv(b"key"),
        ]
        .concat();
        lpv(&lpv(&signer))
    }

    #[test]
    fn a_blocks_certificates_and_a_rotated_keys_lineage() {
        let b = block(&[(V3, v3(b"new cert", Some(b"old cert")))]);
        let c = block_certs(&b).unwrap();
        assert_eq!(c.current, Some(sha256(b"new cert")));
        assert_eq!(c.all, vec![sha256(b"new cert"), sha256(b"old cert")]);
        // v3.1 goes before v3
        let b = block(&[
            (V3, v3(b"orig", None)),
            (V31, v3(b"rotated", Some(b"orig"))),
        ]);
        let c = block_certs(&b).unwrap();
        assert_eq!(c.current, Some(sha256(b"rotated")));
        assert!(c.all.contains(&sha256(b"orig")));
        // broken: refused
        let mut cut = block(&[(V3, v3(b"x", None))]);
        cut.remove(30);
        assert!(block_certs(&cut).is_err());
        assert!(block_certs(&block(&[(0x1234, vec![1, 2, 3, 4])])).is_err());
    }

    #[test]
    fn not_signed() {
        assert!(verify(b"PK\x03\x04 nothing").is_err());
        // an empty ZIP: an end record only, no signing block
        let mut z = vec![0x50, 0x4b, 0x05, 0x06];
        z.extend_from_slice(&[0u8; 18]);
        let e = verify(&z).unwrap_err();
        assert!(
            e.contains("no APK Signing Block") || e.contains("central directory"),
            "{e}"
        );
    }
}
