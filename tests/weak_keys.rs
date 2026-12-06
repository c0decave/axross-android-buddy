//! The weak Ed25519 keys (0.2.1, axross-shared release-spec SPEC.md R6):
//! every verifier of this program - the self-updater's and the companion
//! updates' (both through `update::verify_signature`) - skips a weak key
//! and refuses when none is left. With such a key anyone can forge a
//! signature without a private key (`R` a small-order point, `S` = 0), and
//! ring accepts it: only all-zero was skipped before.
//!
//! The vectors are release-spec's (tests/data/release-spec/vectors.json,
//! copied from axross-shared 99e14e8): the forged signature of each weak
//! key is refused - alone ("no usable key") and beside a real key (that
//! one does not verify the forgery). No pinned key is weak.

use axross_android_buddy::update::{self, base64_decode, verify_signature, weak_key};
use axross_android_buddy::{companion_update, update::parse_keys};
use serde_json::Value;

const VECTORS: &str = include_str!("data/release-spec/vectors.json");

fn hex(s: &str) -> [u8; 32] {
    let v: Vec<u8> = (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect();
    v.try_into().unwrap()
}

/// The reviewed list: the 8 small-order points (canonical encodings) and
/// the 6 non-canonical encodings of small-order points.
const FOURTEEN: [&str; 14] = [
    // small order, canonical
    "0100000000000000000000000000000000000000000000000000000000000000",
    "ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
    "0000000000000000000000000000000000000000000000000000000000000000",
    "0000000000000000000000000000000000000000000000000000000000000080",
    "26e8958fc2b227b045c3f489f2ef98f0d5dfac05d3c63339b13802886d53fc05",
    "26e8958fc2b227b045c3f489f2ef98f0d5dfac05d3c63339b13802886d53fc85",
    "c7176a703d4dd84fba3c0b760d10670f2a2053fa2c39ccc64ec7fd7792ac037a",
    "c7176a703d4dd84fba3c0b760d10670f2a2053fa2c39ccc64ec7fd7792ac03fa",
    // non-canonical
    "0100000000000000000000000000000000000000000000000000000000000080",
    "ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
    "edffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
    "edffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
    "eeffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
    "eeffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
];

fn vectors() -> Value {
    serde_json::from_str(VECTORS).unwrap()
}

fn key_named(v: &Value, name: &str) -> [u8; 32] {
    let b = base64_decode(v["keys"][name].as_str().unwrap()).unwrap();
    b.try_into().unwrap()
}

#[test]
fn the_fourteen_and_every_vector_weak_key_are_weak_and_real_keys_are_not() {
    for h in FOURTEEN {
        assert!(weak_key(&hex(h)), "{h} not weak");
    }
    let v = vectors();
    for (name, _) in v["keys"].as_object().unwrap() {
        let k = key_named(&v, name);
        let weak = name == "zero" || name.starts_with("weak-");
        assert_eq!(weak_key(&k), weak, "{name}");
    }
    // every y >= p, either sign
    for low in 0xedu8..=0xff {
        let mut k = [0xffu8; 32];
        k[0] = low;
        k[31] = 0x7f;
        assert!(weak_key(&k));
        k[31] = 0xff;
        assert!(weak_key(&k));
    }
    // y = p - 20 and its neighbours below p, not of small order: usable
    let mut k = [0xffu8; 32];
    k[0] = 0xd9;
    k[31] = 0x7f;
    assert!(!weak_key(&k));
    // a release key read from a pins file: a weak one is left out
    for h in FOURTEEN {
        let b64 = b64(&hex(h));
        assert!(parse_keys(&format!("{b64} weak\n")).is_empty(), "{h}");
    }
}

#[test]
fn no_pinned_key_is_weak_or_a_test_key() {
    let v = vectors();
    let test_keys: Vec<[u8; 32]> = ["test", "other"].iter().map(|n| key_named(&v, n)).collect();
    let raw = |text: &str| -> Vec<[u8; 32]> {
        text.lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .filter_map(|l| l.split_whitespace().next())
            .filter_map(base64_decode)
            .map(|k| <[u8; 32]>::try_from(k.as_slice()).expect("a 32-byte key"))
            .collect()
    };
    for (file, text) in [
        (
            "security/release-keys.txt",
            include_str!("../security/release-keys.txt"),
        ),
        (
            "security/companion-keys.txt",
            include_str!("../security/companion-keys.txt"),
        ),
    ] {
        let keys = raw(text);
        assert!(!keys.is_empty(), "{file}: no key");
        for k in &keys {
            assert!(!weak_key(k), "{file}: a weak key is pinned");
            assert!(!test_keys.contains(k), "{file}: a release-spec test key");
        }
        assert_eq!(parse_keys(text).len(), keys.len(), "{file}");
    }
    assert!(!update::trusted_keys().is_empty());
    assert!(!companion_update::trusted_keys().is_empty());
}

/// release-spec's forgeries: each weak key's alone is "no usable key",
/// beside a real key "sig-invalid"; the zero key beside a real key that
/// signed is skipped and the signature verifies.
#[test]
fn the_vectors_forged_signatures_are_refused() {
    let v = vectors();
    let mut seen = 0;
    for c in v["sums_cases"].as_array().unwrap() {
        let id = c["id"].as_str().unwrap();
        if !(id.starts_with("sig-weak-") || id.starts_with("sig-zero-")) {
            continue;
        }
        seen += 1;
        let keys: Vec<[u8; 32]> = c["keys"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| key_named(&v, n.as_str().unwrap()))
            .collect();
        let sums = base64_decode(c["sums"].as_str().unwrap()).unwrap();
        let sig = base64_decode(c["sig"].as_str().unwrap()).unwrap();
        let r = verify_signature(&sums, &sig, &keys);
        match c["expect"].as_str().unwrap() {
            "ok" => assert!(r.is_ok(), "{id}: {r:?}"),
            "no-usable-key" => {
                let e = r.expect_err(id);
                assert!(e.contains("no usable release key"), "{id}: {e}");
            }
            "sig-invalid" => {
                let e = r.expect_err(id);
                assert!(e.contains("is not signed"), "{id}: {e}");
            }
            other => panic!("{id}: unexpected class {other}"),
        }
        // the companion's verifier refuses it too
        if c["expect"] != "ok" {
            assert!(
                companion_update::verify_sums(&sums, &sig, &keys, update::Version(0, 3, 1))
                    .is_err(),
                "{id}: the companion's verifier"
            );
        }
    }
    assert!(seen >= 25, "only {seen} weak-key vectors");
}

/// Each of the 14: a forgery with `R` a small-order point and `S` = 0 is
/// refused, alone and beside a real key - and ring itself accepts such a
/// forgery for at least one of them (so the test refuses something real).
#[test]
fn a_forged_signature_for_each_of_the_fourteen_is_refused() {
    let data = b"0000000000000000000000000000000000000000000000000000000000000000  axross-android-buddy-9.9.9-linux-x86_64.tar.gz\n";
    let real: [u8; 32] = {
        let v = vectors();
        key_named(&v, "test")
    };
    let mut ring_fooled = 0;
    for h in FOURTEEN {
        let key = hex(h);
        for r in FOURTEEN {
            let mut sig = [0u8; 64];
            sig[..32].copy_from_slice(&hex(r));
            if ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, &key[..])
                .verify(data, &sig)
                .is_ok()
            {
                ring_fooled += 1;
            }
            let e = verify_signature(data, &sig, &[key]).expect_err(h);
            assert!(e.contains("no usable release key"), "{h}: {e}");
            assert!(verify_signature(data, &sig, &[key, real]).is_err(), "{h}");
            assert!(
                companion_update::verify_sums(data, &sig, &[key], update::Version(0, 3, 1))
                    .is_err()
            );
        }
    }
    assert!(
        ring_fooled > 0,
        "ring refused every forgery: the test forges nothing real"
    );
}

fn b64(b: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in b.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |acc, (i, &c)| acc | (u32::from(c) << (16 - 8 * i)));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(A[(n >> (18 - 6 * i)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}
