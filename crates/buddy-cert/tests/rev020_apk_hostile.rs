//! Review 0.2.0 security I1: buddy_cert::apk::verify against hostile and
//! mutated APKs (the signing block, the EOCD, the central directory) - in a
//! debug build too, where an unchecked sum would panic. Fails on a panic,
//! or on an Ok for an APK whose signed content changed.
use buddy_cert::apk;
use buddy_fake::zipw::{File, TestSigner};

/// [block: size u64][pair: len u64 = u64::MAX - 7][size u64][magic][EOCD]
fn hostile() -> Vec<u8> {
    // [block: size u64][pair: len u64 = u64::MAX - 7][size u64][magic][EOCD]
    let mut apk = Vec::new();
    let size: u64 = 40; // cd_start (48) - block_start (0) - 8
    // block_start = 0
    apk.extend_from_slice(&size.to_le_bytes()); // first size
    apk.extend_from_slice(&(u64::MAX - 7).to_le_bytes()); // pair length: wraps
    apk.extend_from_slice(&[0u8; 8]); // filler (id etc.)
    apk.extend_from_slice(&size.to_le_bytes()); // second size
    apk.extend_from_slice(b"APK Sig Block 42");
    let cd_start = apk.len() as u32; // empty central directory
    // EOCD
    apk.extend_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
    apk.extend_from_slice(&[0u8; 8]);
    apk.extend_from_slice(&0u32.to_le_bytes()); // cd size
    apk.extend_from_slice(&cd_start.to_le_bytes()); // cd offset
    apk.extend_from_slice(&[0u8; 2]);
    apk
}

/// The reviewer's repro: a pair length of u64::MAX - 7 wrapped `at + 8 +
/// len` (a debug panic; a wrap in release). Now an Err, no panic.
#[test]
fn a_hostile_signing_block_is_an_error_not_a_panic() {
    let apk = hostile();
    let r = std::panic::catch_unwind(|| apk::verify(&apk));
    let e = r.expect("no panic").unwrap_err();
    assert!(e.contains("broken signing block"), "{e}");
    // the block size itself at the extremes
    for size in [u64::MAX, u64::MAX - 7, u64::MAX - 8, 1 << 63] {
        let mut a = apk.clone();
        a[..8].copy_from_slice(&size.to_le_bytes());
        let at = a.len() - 22 - 24;
        a[at..at + 8].copy_from_slice(&size.to_le_bytes());
        let r = std::panic::catch_unwind(|| apk::verify(&a));
        assert!(r.expect("no panic").is_err());
    }
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

#[test]
fn mutations_never_panic_or_verify() {
    let s = TestSigner::new("Fuzz");
    let data: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    let files = [
        File {
            name: "AndroidManifest.xml",
            data: b"<manifest/>",
            deflate: false,
        },
        File {
            name: "classes.dex",
            data: &data,
            deflate: true,
        },
    ];
    let good = s.sign(&files);
    let base = apk::verify(&good).expect("the fixture verifies");
    // the signing block's place
    let eocd = (0..good.len() - 21)
        .rev()
        .find(|&i| good[i..i + 4] == [0x50, 0x4b, 5, 6])
        .unwrap();
    let cd = u32::from_le_bytes(good[eocd + 16..eocd + 20].try_into().unwrap()) as usize;
    let bsize = u64::from_le_bytes(good[cd - 24..cd - 16].try_into().unwrap()) as usize;
    let bstart = cd - bsize - 8;
    let mut rng = Rng(0x9e3779b97f4a7c15);
    let mut panics = 0;
    let mut forged = 0;
    let n = 3_000;
    let specials: [u64; 8] = [0, 1, 3, 4, 0xffff_ffff, u64::MAX, u64::MAX - 7, 1 << 63];
    for i in 0..n {
        let mut a = good.clone();
        let region = rng.below(4);
        let (lo, hi) = match region {
            0 => (bstart, cd),          // signing block
            1 => (cd, a.len()),         // CD + EOCD
            2 => (bstart, bstart + 64), // block head
            _ => (cd - 40, cd),         // block tail
        };
        let k = 1 + rng.below(4);
        for _ in 0..k {
            let at = lo + rng.below(hi - lo);
            if rng.below(3) == 0 && at + 8 <= a.len() {
                let v = specials[rng.below(specials.len())];
                let w = if rng.below(2) == 0 { 4 } else { 8 };
                a[at..at + w].copy_from_slice(&v.to_le_bytes()[..w]);
            } else {
                a[at] = rng.next() as u8;
            }
        }
        if rng.below(10) == 0 {
            let cut = lo + rng.below(hi - lo);
            a.truncate(cut);
        }
        match std::panic::catch_unwind(|| apk::verify(&a)) {
            Err(_) => {
                panics += 1;
                if panics < 4 {
                    eprintln!("panic at mutation {i}");
                }
            }
            Ok(Ok(sig)) => {
                // only a change outside what is signed may still verify
                // (the signing block's unsigned parts); content must be the same
                if a[..bstart] != good[..bstart] || sig.cert_sha256 != base.cert_sha256 {
                    forged += 1;
                }
            }
            Ok(Err(_)) => {}
        }
    }
    eprintln!("{n} mutations: {panics} panics, {forged} verified with changed content");
    assert_eq!(forged, 0);
    assert_eq!(panics, 0);
}
