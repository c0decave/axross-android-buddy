//! ZIP archives for the tests, written here: factory images (Pixel
//! layout), OTA packages, GSI archives - and APKs signed with an APK
//! Signature Scheme v2 block (ECDSA P-256, a key made per run), written
//! independently of the buddy's verifier so the two check each other.

use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};

fn crc32(b: &[u8]) -> u32 {
    let mut c = 0xffff_ffffu32;
    for &x in b {
        c ^= x as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
    }
    c ^ 0xffff_ffff
}

/// One file of an archive to write.
pub struct File<'a> {
    pub name: &'a str,
    pub data: &'a [u8],
    pub deflate: bool,
}

/// (the entries' section, the central directory, the end record)
fn parts(files: &[File]) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let mut body = Vec::new();
    let mut cd = Vec::new();
    for f in files {
        let data = if f.deflate {
            miniz_oxide::deflate::compress_to_vec(f.data, 6)
        } else {
            f.data.to_vec()
        };
        let method: u16 = if f.deflate { 8 } else { 0 };
        let crc = crc32(f.data);
        let off = body.len() as u32;
        body.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        body.extend_from_slice(&20u16.to_le_bytes());
        body.extend_from_slice(&0u16.to_le_bytes());
        body.extend_from_slice(&method.to_le_bytes());
        body.extend_from_slice(&0u16.to_le_bytes());
        body.extend_from_slice(&0x21u16.to_le_bytes());
        body.extend_from_slice(&crc.to_le_bytes());
        body.extend_from_slice(&(data.len() as u32).to_le_bytes());
        body.extend_from_slice(&(f.data.len() as u32).to_le_bytes());
        body.extend_from_slice(&(f.name.len() as u16).to_le_bytes());
        body.extend_from_slice(&0u16.to_le_bytes());
        body.extend_from_slice(f.name.as_bytes());
        body.extend_from_slice(&data);
        cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&method.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0x21u16.to_le_bytes());
        cd.extend_from_slice(&crc.to_le_bytes());
        cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
        cd.extend_from_slice(&(f.data.len() as u32).to_le_bytes());
        cd.extend_from_slice(&(f.name.len() as u16).to_le_bytes());
        cd.extend_from_slice(&[0u8; 8]);
        cd.extend_from_slice(&0u32.to_le_bytes());
        cd.extend_from_slice(&off.to_le_bytes());
        cd.extend_from_slice(f.name.as_bytes());
    }
    let mut eocd = Vec::new();
    eocd.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    eocd.extend_from_slice(&[0u8; 4]);
    eocd.extend_from_slice(&(files.len() as u16).to_le_bytes());
    eocd.extend_from_slice(&(files.len() as u16).to_le_bytes());
    eocd.extend_from_slice(&(cd.len() as u32).to_le_bytes());
    eocd.extend_from_slice(&(body.len() as u32).to_le_bytes());
    eocd.extend_from_slice(&0u16.to_le_bytes());
    (body, cd, eocd)
}

/// A ZIP archive of `files`.
pub fn zip(files: &[File]) -> Vec<u8> {
    let (mut b, cd, e) = parts(files);
    b.extend_from_slice(&cd);
    b.extend_from_slice(&e);
    b
}

fn tlv(tag: u8, v: &[u8]) -> Vec<u8> {
    let mut o = vec![tag];
    let n = v.len();
    if n < 0x80 {
        o.push(n as u8);
    } else if n < 0x100 {
        o.extend_from_slice(&[0x81, n as u8]);
    } else {
        o.extend_from_slice(&[0x82, (n >> 8) as u8, n as u8]);
    }
    o.extend_from_slice(v);
    o
}

fn lp(v: &[u8]) -> Vec<u8> {
    let mut o = (v.len() as u32).to_le_bytes().to_vec();
    o.extend_from_slice(v);
    o
}

/// A signing key and its (self-made) certificate.
pub struct TestSigner {
    pkcs8: Vec<u8>,
    pub spki: Vec<u8>,
    pub cert: Vec<u8>,
}

impl TestSigner {
    pub fn new(name: &str) -> TestSigner {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)
            .unwrap()
            .as_ref()
            .to_vec();
        let kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &pkcs8, &rng).unwrap();
        let ec_oid = tlv(0x06, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01]);
        let p256 = tlv(0x06, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07]);
        let alg = tlv(0x30, &[ec_oid, p256].concat());
        let mut bits = vec![0u8];
        bits.extend_from_slice(kp.public_key().as_ref());
        let spki = tlv(0x30, &[alg, tlv(0x03, &bits)].concat());
        let sigalg = tlv(
            0x30,
            &tlv(0x06, &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02]),
        );
        let cn = tlv(
            0x30,
            &tlv(
                0x31,
                &tlv(
                    0x30,
                    &[tlv(0x06, &[0x55, 0x04, 0x03]), tlv(0x0c, name.as_bytes())].concat(),
                ),
            ),
        );
        let validity = tlv(
            0x30,
            &[tlv(0x17, b"250101000000Z"), tlv(0x17, b"491231000000Z")].concat(),
        );
        let tbs = tlv(
            0x30,
            &[
                tlv(0xa0, &tlv(0x02, &[2])),
                tlv(0x02, &[1]),
                sigalg.clone(),
                cn.clone(),
                validity,
                cn,
                spki.clone(),
            ]
            .concat(),
        );
        let cert = tlv(0x30, &[tbs, sigalg, tlv(0x03, &[0, 0])].concat());
        TestSigner { pkcs8, spki, cert }
    }

    /// The certificate's SHA-256 in hex (what a pin holds).
    pub fn cert_sha256(&self) -> String {
        crate::companion::sha256_hex(&self.cert)
    }

    /// An APK of `files`, signed with a v2 block.
    pub fn sign(&self, files: &[File]) -> Vec<u8> {
        self.sign_n(files, 1)
    }

    /// [`TestSigner::sign`] with its signature listed `n` times in the
    /// signer (a hostile block: each listing would read the APK again).
    pub fn sign_n(&self, files: &[File], n: usize) -> Vec<u8> {
        self.sign_with_attrs(files, n, &[])
    }

    /// [`TestSigner::sign`] with one additional attribute in the v2
    /// signer's signed data (`id`, `value`): what a v2 block of an APK
    /// that also has a v3 signature carries (`0xbeeff00d`: the schemes
    /// that must be there, as u32s).
    pub fn sign_with_attr(&self, files: &[File], id: u32, value: &[u8]) -> Vec<u8> {
        let attr = lp(&[&id.to_le_bytes()[..], value].concat());
        self.sign_with_attrs(files, 1, &attr)
    }

    fn sign_with_attrs(&self, files: &[File], n: usize, attrs: &[u8]) -> Vec<u8> {
        let copies = n;
        let (body, cd, eocd) = parts(files);
        // the content digest (chunked SHA-256; the end record names the
        // central directory where the signing block will start)
        let mut chunks = Vec::new();
        let mut n = 0u32;
        for s in [&body[..], &cd[..], &eocd[..]] {
            for c in s.chunks(1 << 20) {
                let mut x = vec![0xa5];
                x.extend_from_slice(&(c.len() as u32).to_le_bytes());
                x.extend_from_slice(c);
                chunks.extend_from_slice(ring::digest::digest(&ring::digest::SHA256, &x).as_ref());
                n += 1;
            }
        }
        let mut top = vec![0x5a];
        top.extend_from_slice(&n.to_le_bytes());
        top.extend_from_slice(&chunks);
        let digest = ring::digest::digest(&ring::digest::SHA256, &top);
        let block = self.sign_digest_attrs(digest.as_ref(), copies, attrs);
        let mut out = body.clone();
        out.extend_from_slice(&block);
        out.extend_from_slice(&cd);
        let mut e = eocd;
        e[16..20].copy_from_slice(&((body.len() + block.len()) as u32).to_le_bytes());
        out.extend_from_slice(&e);
        out
    }

    /// A v2 signing block (its sizes and magic included) for an APK whose
    /// content digest (the chunked SHA-256) is `digest` - for an APK too
    /// large to hold, its digest computed by the test.
    pub fn sign_digest(&self, digest: &[u8]) -> Vec<u8> {
        self.sign_digest_n(digest, 1)
    }

    /// [`TestSigner::sign_digest`] with the signature listed `n` times.
    pub fn sign_digest_n(&self, digest: &[u8], n: usize) -> Vec<u8> {
        self.sign_digest_attrs(digest, n, &[])
    }

    fn sign_digest_attrs(&self, digest: &[u8], n: usize, attrs: &[u8]) -> Vec<u8> {
        let alg = 0x0201u32.to_le_bytes();
        let digests = lp(&lp(&[&alg[..], &lp(digest)].concat()));
        let certs = lp(&lp(&self.cert));
        let signed = [digests, certs, lp(attrs)].concat();
        let rng = SystemRandom::new();
        let kp =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &self.pkcs8, &rng).unwrap();
        let sig = kp.sign(&rng, &signed).unwrap();
        let one = lp(&[&alg[..], &lp(sig.as_ref())].concat());
        let sigs = lp(&one.repeat(n.max(1)));
        let signer = [lp(&signed), sigs, lp(&self.spki)].concat();
        let v2 = lp(&lp(&signer));
        let mut pair = ((v2.len() + 4) as u64).to_le_bytes().to_vec();
        pair.extend_from_slice(&0x7109_871au32.to_le_bytes());
        pair.extend_from_slice(&v2);
        let size = (pair.len() + 8 + 16) as u64;
        let mut block = size.to_le_bytes().to_vec();
        block.extend_from_slice(&pair);
        block.extend_from_slice(&size.to_le_bytes());
        block.extend_from_slice(b"APK Sig Block 42");
        block
    }
}

/// A factory image as Google lays it out.
pub struct Factory<'a> {
    pub device: &'a str,
    pub build: &'a str,
    pub bootloader: Option<&'a str>,
    pub radio: Option<&'a str>,
    pub info: &'a str,
    /// The image archive's files (`boot.img`, ...).
    pub images: Vec<(&'a str, Vec<u8>)>,
    /// The image archive stored (read in place) or deflated.
    pub inner_deflated: bool,
}

/// An image the fake fastboot reads its version from.
pub fn versioned(version: &str) -> Vec<u8> {
    let mut v = format!("FAKE-VERSION {version}\n").into_bytes();
    v.resize(4096, 0);
    v
}

impl Factory<'_> {
    pub fn inner(&self) -> Vec<u8> {
        let mut files = vec![File {
            name: "android-info.txt",
            data: self.info.as_bytes(),
            deflate: true,
        }];
        for (n, d) in &self.images {
            files.push(File {
                name: n,
                data: d,
                deflate: true,
            });
        }
        zip(&files)
    }

    pub fn build(&self) -> Vec<u8> {
        let dir = format!("{}-{}", self.device, self.build.to_ascii_lowercase());
        let inner = self.inner();
        let bl = self.bootloader.map(versioned);
        let radio = self.radio.map(versioned);
        let names = (
            format!(
                "{dir}/bootloader-{}-{}.img",
                self.device,
                self.bootloader.unwrap_or("")
            ),
            format!(
                "{dir}/radio-{}-{}.img",
                self.device,
                self.radio.unwrap_or("")
            ),
            format!(
                "{dir}/image-{}-{}.zip",
                self.device,
                self.build.to_ascii_lowercase()
            ),
            format!("{dir}/flash-all.sh"),
        );
        let mut files = Vec::new();
        if let Some(b) = &bl {
            files.push(File {
                name: &names.0,
                data: b,
                deflate: true,
            });
        }
        if let Some(r) = &radio {
            files.push(File {
                name: &names.1,
                data: r,
                deflate: true,
            });
        }
        files.push(File {
            name: &names.2,
            data: &inner,
            deflate: self.inner_deflated,
        });
        files.push(File {
            name: &names.3,
            data: b"#!/bin/sh\nfastboot flash bootloader ...\n",
            deflate: false,
        });
        zip(&files)
    }
}
