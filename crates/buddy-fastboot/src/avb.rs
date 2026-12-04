//! Android Verified Boot's vbmeta, as far as the relock check needs it:
//! the header's flags (verity or verification turned off) and the vbmeta
//! digest - SHA-256 over the top vbmeta and every partition it chains to,
//! in its order, exactly as `avbtool calculate_vbmeta_digest` computes it
//! and as the bootloader reports it to Android (`ro.boot.vbmeta.digest`).
//! Equal digests mean the phone started the vbmeta of that factory image.

use crate::{Error, Result};

pub const HEADER: usize = 256;
/// Header flag: dm-verity off (`--disable-verity`).
pub const FLAG_HASHTREE_DISABLED: u32 = 1;
/// Header flag: verification off (`--disable-verification`).
pub const FLAG_VERIFICATION_DISABLED: u32 = 2;
const TAG_CHAIN: u64 = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    pub auth_size: u64,
    pub aux_size: u64,
    pub descriptors_offset: u64,
    pub descriptors_size: u64,
    pub rollback_index: u64,
    pub flags: u32,
}

fn bad(m: &str) -> Error {
    Error::Refused(format!("not a vbmeta image: {m}"))
}

fn be32(b: &[u8], i: usize) -> u32 {
    u32::from_be_bytes(b[i..i + 4].try_into().unwrap())
}
fn be64(b: &[u8], i: usize) -> u64 {
    u64::from_be_bytes(b[i..i + 8].try_into().unwrap())
}

pub fn header(b: &[u8]) -> Result<Header> {
    if b.len() < HEADER || &b[..4] != b"AVB0" {
        return Err(bad("no AVB0 header"));
    }
    let h = Header {
        auth_size: be64(b, 12),
        aux_size: be64(b, 20),
        descriptors_offset: be64(b, 96),
        descriptors_size: be64(b, 104),
        rollback_index: be64(b, 112),
        flags: be32(b, 120),
    };
    if h.auth_size > 1 << 20 || h.aux_size > 1 << 20 {
        return Err(bad("blocks too large"));
    }
    Ok(h)
}

impl Header {
    /// The bytes of the vbmeta struct (header, authentication and
    /// auxiliary blocks).
    pub fn size(&self) -> usize {
        HEADER + self.auth_size as usize + self.aux_size as usize
    }
}

/// The vbmeta struct of an image: at its start (a vbmeta partition) or
/// where its footer (`AVBf`, the last 64 bytes) says.
pub fn blob(image: &[u8]) -> Result<&[u8]> {
    let start = if image.starts_with(b"AVB0") {
        0usize
    } else {
        if image.len() < 64 {
            return Err(bad("too short"));
        }
        let f = &image[image.len() - 64..];
        if &f[..4] != b"AVBf" {
            return Err(bad("no vbmeta header and no AVB footer"));
        }
        let off = be64(f, 20);
        usize::try_from(off).map_err(|_| bad("a footer offset out of range"))?
    };
    let rest = image
        .get(start..)
        .ok_or_else(|| bad("a footer past the end"))?;
    let h = header(rest)?;
    rest.get(..h.size()).ok_or_else(|| bad("cut short"))
}

/// The partitions a vbmeta struct chains to, in its order.
pub fn chains(vbmeta: &[u8]) -> Result<Vec<String>> {
    let h = header(vbmeta)?;
    let aux = vbmeta
        .get(HEADER + h.auth_size as usize..h.size())
        .ok_or_else(|| bad("cut short"))?;
    let mut d = aux
        .get(h.descriptors_offset as usize..)
        .and_then(|x| x.get(..h.descriptors_size as usize))
        .ok_or_else(|| bad("descriptors past the end"))?;
    let mut out = Vec::new();
    while d.len() >= 16 {
        let tag = be64(d, 0);
        let n = be64(d, 8) as usize;
        let body = d
            .get(16..16 + n)
            .ok_or_else(|| bad("a descriptor past the end"))?;
        if tag == TAG_CHAIN {
            if body.len() < 76 {
                return Err(bad("a short chain descriptor"));
            }
            let name_len = be32(body, 4) as usize;
            let name = body
                .get(76..76 + name_len)
                .ok_or_else(|| bad("a chain name past the end"))?;
            let name = String::from_utf8_lossy(name).into_owned();
            if !crate::valid_partition(&name) {
                return Err(bad("a chained partition with a strange name"));
            }
            out.push(name);
        }
        d = &d[16 + n..];
        if out.len() > 32 {
            return Err(bad("too many chained partitions"));
        }
    }
    Ok(out)
}

/// The vbmeta digest of a set of images: `load(name)` gives a partition's
/// image (`vbmeta` first, then each one it chains to).
pub fn digest(load: &mut dyn FnMut(&str) -> Result<Vec<u8>>) -> Result<[u8; 32]> {
    let top = load("vbmeta")?;
    let top = blob(&top)?.to_vec();
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    ctx.update(&top);
    for name in chains(&top)? {
        let img = load(&name)?;
        ctx.update(blob(&img)?);
    }
    Ok(ctx.finish().as_ref().try_into().unwrap())
}

/// A vbmeta image (for the tests and the fakes): no signature, the given
/// flags, chaining to `chained`.
pub fn build(flags: u32, chained: &[&str], release: &str) -> Vec<u8> {
    let mut desc = Vec::new();
    for (i, name) in chained.iter().enumerate() {
        let mut body = Vec::new();
        body.extend_from_slice(&(i as u32 + 1).to_be_bytes());
        body.extend_from_slice(&(name.len() as u32).to_be_bytes());
        body.extend_from_slice(&0u32.to_be_bytes());
        body.extend_from_slice(&[0u8; 64]);
        body.extend_from_slice(name.as_bytes());
        while body.len() % 8 != 0 {
            body.push(0);
        }
        desc.extend_from_slice(&TAG_CHAIN.to_be_bytes());
        desc.extend_from_slice(&(body.len() as u64).to_be_bytes());
        desc.extend_from_slice(&body);
    }
    let mut aux = desc.clone();
    while aux.len() % 64 != 0 {
        aux.push(0);
    }
    let mut h = vec![0u8; HEADER];
    h[..4].copy_from_slice(b"AVB0");
    h[4..8].copy_from_slice(&1u32.to_be_bytes());
    h[20..28].copy_from_slice(&(aux.len() as u64).to_be_bytes());
    h[104..112].copy_from_slice(&(desc.len() as u64).to_be_bytes());
    h[120..124].copy_from_slice(&flags.to_be_bytes());
    let r = release.as_bytes();
    h[128..128 + r.len().min(47)].copy_from_slice(&r[..r.len().min(47)]);
    h.extend_from_slice(&aux);
    // (a vbmeta partition is padded; the struct's own size is what counts)
    h.resize(h.len() + 4096, 0);
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digest_over_the_chain() {
        let top = build(0, &["vbmeta_system"], "avbtool 1.3.0");
        let sys = build(0, &[], "sys");
        let h = header(&top).unwrap();
        assert_eq!(h.flags, 0);
        assert_eq!(chains(&top).unwrap(), vec!["vbmeta_system"]);
        let d = digest(&mut |n| match n {
            "vbmeta" => Ok(top.clone()),
            "vbmeta_system" => Ok(sys.clone()),
            _ => Err(Error::Refused("none".into())),
        })
        .unwrap();
        let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
        ctx.update(blob(&top).unwrap());
        ctx.update(blob(&sys).unwrap());
        assert_eq!(&d[..], ctx.finish().as_ref());
        // padding does not count
        assert_eq!(blob(&top).unwrap().len(), h.size());
        // disabled flags read
        let off = build(
            FLAG_HASHTREE_DISABLED | FLAG_VERIFICATION_DISABLED,
            &[],
            "x",
        );
        assert_eq!(header(&off).unwrap().flags, 3);
        // a footer
        let mut img = vec![7u8; 1000];
        let at = img.len() as u64;
        img.extend_from_slice(blob(&sys).unwrap());
        let mut f = vec![0u8; 64];
        f[..4].copy_from_slice(b"AVBf");
        f[20..28].copy_from_slice(&at.to_be_bytes());
        img.extend_from_slice(&f);
        assert_eq!(blob(&img).unwrap(), blob(&sys).unwrap());
        assert!(blob(b"nothing here at all, not an image, sixty-four bytes or more....").is_err());
    }
}
