//! 0.2.2 (review M-3, SECURITY.md: readers of hostile files are bounded
//! and fuzzed): the APK readers the install's check uses - the binary
//! manifest (`apkinfo::parse_manifest`), a whole APK (`apkinfo::inspect`)
//! and the signing block's certificates (`buddy_cert::apk::block_certs`) -
//! fed seeded mutations of real test APKs: no panic, and no input slow.
//! And the review's slow manifest (65,535 attributes, each named by a
//! 4,096-unit string) read within its budget.

use std::io::Cursor;
use std::time::{Duration, Instant};

use axross_android_buddy::apkinfo;
use buddy_fake::apk::{FakeManifest, apk, manifest_axml};
use buddy_fake::zipw::TestSigner;

/// The most one input may take (a debug build on a busy runner).
const ONE_INPUT: Duration = Duration::from_millis(500);

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// `b` with 1-8 mutations: a random byte, 0xff, 0, a random u32.
    fn mutate(&mut self, src: &[u8]) -> Vec<u8> {
        let mut b = src.to_vec();
        for _ in 0..1 + self.next() % 8 {
            let at = (self.next() as usize) % b.len();
            match self.next() % 5 {
                0 => b[at] = self.next() as u8,
                1 => b[at] = 0xff,
                2 if at + 4 <= b.len() => {
                    b[at..at + 4].copy_from_slice(&(self.next() as u32).to_le_bytes())
                }
                3 => b.truncate(at.max(1)),
                _ => b[at] = 0,
            }
        }
        b
    }
}

fn manifest() -> FakeManifest {
    FakeManifest {
        package: "org.example.notes".into(),
        version_code: (3 << 32) | 7,
        version_name: "3.0".into(),
        split: Some("config.de".into()),
        min_sdk: Some(24),
        abis: vec!["arm64-v8a".into()],
        target_sdk: Some(34),
        test_only: true,
    }
}

/// The signing block of a test APK: from its first size field to the
/// magic.
fn signing_block(apk: &[u8]) -> Vec<u8> {
    let magic = apk
        .windows(16)
        .rposition(|w| w == b"APK Sig Block 42")
        .unwrap();
    let end = magic + 16;
    let size = u64::from_le_bytes(apk[magic - 8..magic].try_into().unwrap()) as usize;
    apk[end - size - 8..end].to_vec()
}

fn timed(worst: &mut Duration, f: impl FnOnce()) {
    let t = Instant::now();
    f();
    let took = t.elapsed();
    assert!(took < ONE_INPUT, "one input took {took:?}");
    *worst = (*worst).max(took);
}

#[test]
fn mutated_manifests_apks_and_signing_blocks() {
    let m = manifest();
    let axml = manifest_axml(&m);
    let a = apk(&m, &TestSigner::new("fuzz"), 200);
    let block = signing_block(&a);
    // (the seeds read whole)
    let read = apkinfo::parse_manifest(&axml).unwrap();
    assert_eq!(read.min_sdk, Some(24));
    assert_eq!(read.target_sdk, Some(34));
    assert!(read.test_only, "android:testOnly read");
    assert_eq!(
        apkinfo::inspect(Cursor::new(&a)).unwrap().abis,
        vec!["arm64-v8a".to_owned()]
    );
    assert!(buddy_cert::apk::block_certs(&block).is_ok());
    let mut r = Rng(0x1234_5678_9abc_def1);
    let mut worst = Duration::ZERO;
    for i in 0..6_000u32 {
        match i % 3 {
            0 => {
                let b = r.mutate(&axml);
                timed(&mut worst, || {
                    let _ = apkinfo::parse_manifest(&b);
                });
            }
            1 => {
                let b = r.mutate(&a);
                timed(&mut worst, || {
                    let _ = apkinfo::inspect(Cursor::new(&b));
                });
            }
            _ => {
                let b = r.mutate(&block);
                timed(&mut worst, || {
                    let _ = buddy_cert::apk::block_certs(&b);
                });
            }
        }
    }
    eprintln!("worst single input: {worst:?}");
}

/// The review's slow input: 65,535 attributes of `<manifest>`, each named
/// by a 4,096-unit UTF-16 string (43 s in a debug build before) - refused
/// at once now (an element has at most 256 attributes, a name is compared
/// by its length first).
#[test]
fn a_manifest_built_to_be_slow_is_not() {
    let long: Vec<u16> = vec![b'a' as u16; 4096];
    let strings: Vec<Vec<u16>> = vec![long, "manifest".encode_utf16().collect()];
    let mut data = Vec::new();
    let mut offs = Vec::new();
    for s in &strings {
        offs.push(data.len() as u32);
        data.extend_from_slice(&(s.len() as u16).to_le_bytes());
        for u in s {
            data.extend_from_slice(&u.to_le_bytes());
        }
        data.extend_from_slice(&[0, 0]);
    }
    while data.len() % 4 != 0 {
        data.push(0);
    }
    let start = 28 + 4 * strings.len() as u32;
    let mut pool = vec![1, 0, 28, 0];
    pool.extend_from_slice(&(start + data.len() as u32).to_le_bytes());
    pool.extend_from_slice(&(strings.len() as u32).to_le_bytes());
    pool.extend_from_slice(&0u32.to_le_bytes());
    pool.extend_from_slice(&0u32.to_le_bytes());
    pool.extend_from_slice(&start.to_le_bytes());
    pool.extend_from_slice(&0u32.to_le_bytes());
    for o in offs {
        pool.extend_from_slice(&o.to_le_bytes());
    }
    pool.extend_from_slice(&data);
    let count: u16 = 65535;
    let mut attrs = Vec::new();
    for _ in 0..count {
        for v in [0u32, 0, 0] {
            attrs.extend_from_slice(&v.to_le_bytes());
        }
        attrs.extend_from_slice(&[8, 0, 0, 3]);
        attrs.extend_from_slice(&0u32.to_le_bytes());
    }
    let mut el = vec![0x02, 0x01, 16, 0];
    el.extend_from_slice(&(36 + attrs.len() as u32).to_le_bytes());
    for v in [1u32, u32::MAX, u32::MAX, 1] {
        el.extend_from_slice(&v.to_le_bytes());
    }
    el.extend_from_slice(&[20, 0, 20, 0]);
    el.extend_from_slice(&count.to_le_bytes());
    el.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
    el.extend_from_slice(&attrs);
    let inner = [pool, el].concat();
    let mut x = vec![3, 0, 8, 0];
    x.extend_from_slice(&(8 + inner.len() as u32).to_le_bytes());
    x.extend_from_slice(&inner);
    let t = Instant::now();
    let r = apkinfo::parse_manifest(&x);
    assert!(t.elapsed() < ONE_INPUT, "took {:?}", t.elapsed());
    assert!(r.is_err());
    // the same with 256 attributes (the most taken): read, and fast
    let few = 256u16;
    let cut = x.len() - (count as usize - few as usize) * 20;
    let mut y = x[..cut].to_vec();
    let el_at = y.len() - few as usize * 20 - 36;
    y[el_at + 4..el_at + 8].copy_from_slice(&(36 + few as u32 * 20).to_le_bytes());
    y[el_at + 28..el_at + 30].copy_from_slice(&few.to_le_bytes());
    let total = y.len() as u32;
    y[4..8].copy_from_slice(&total.to_le_bytes());
    let t = Instant::now();
    let r = apkinfo::parse_manifest(&y);
    assert!(t.elapsed() < ONE_INPUT, "took {:?}", t.elapsed());
    // (no package: refused - but read through)
    assert!(r.is_err());
}
