//! APK signatures (v2): an APK signed by the fakes' own signer verifies and
//! names its certificate; a changed byte, another signer's certificate
//! swapped in, a v1-only APK are refused.

use buddy_cert::apk;
use buddy_fake::zipw::{File, TestSigner, zip};

fn files() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("AndroidManifest.xml", b"<manifest/>".to_vec()),
        (
            "classes.dex",
            (0..2_500_000u32).map(|i| (i % 253) as u8).collect(),
        ),
        ("res/raw/x", b"x".to_vec()),
    ]
}

fn sign(s: &TestSigner) -> Vec<u8> {
    let f = files();
    let list: Vec<File> = f
        .iter()
        .map(|(n, d)| File {
            name: n,
            data: d,
            deflate: n.ends_with(".dex"),
        })
        .collect();
    s.sign(&list)
}

#[test]
fn a_signed_apk_verifies_and_names_its_certificate() {
    let s = TestSigner::new("Test Signer");
    let apk_bytes = sign(&s);
    let v = apk::verify(&apk_bytes).unwrap();
    assert_eq!(v.scheme, 2);
    assert_eq!(v.algorithms, vec![0x0201]);
    let hex: String = v.cert_sha256.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(hex, s.cert_sha256());
    assert_eq!(v.cert, s.cert);
}

#[test]
fn a_changed_apk_is_refused() {
    let s = TestSigner::new("Test Signer");
    let good = sign(&s);
    // a byte of an entry
    let mut bad = good.clone();
    bad[200] ^= 1;
    let e = apk::verify(&bad).unwrap_err();
    assert!(e.contains("does not match"), "{e}");
    // a byte of the central directory (after the signing block)
    let cd = good
        .windows(4)
        .rposition(|w| w == [0x50, 0x4b, 0x01, 0x02])
        .unwrap();
    let mut bad = good.clone();
    bad[cd + 30] ^= 1;
    assert!(apk::verify(&bad).is_err());
    // the signature itself
    let at = good
        .windows(16)
        .position(|w| w == b"APK Sig Block 42")
        .unwrap();
    let mut bad = good.clone();
    bad[at - 40] ^= 1;
    assert!(apk::verify(&bad).is_err());
}

#[test]
fn another_signers_certificate_is_not_taken() {
    let a = TestSigner::new("A");
    let b = TestSigner::new("B");
    let apk_a = sign(&a);
    // b's certificate put in place of a's (same length: the signer's key
    // is then not the certificate's)
    assert_eq!(a.cert.len(), b.cert.len());
    let mut swapped = apk_a.clone();
    let at = swapped
        .windows(a.cert.len())
        .position(|w| w == a.cert.as_slice())
        .unwrap();
    swapped[at..at + b.cert.len()].copy_from_slice(&b.cert);
    let e = apk::verify(&swapped).unwrap_err();
    assert!(
        e.contains("not its certificate") || e.contains("does not verify"),
        "{e}"
    );
    // a v1-only APK (no signing block)
    let plain = zip(&[File {
        name: "AndroidManifest.xml",
        data: b"<m/>",
        deflate: false,
    }]);
    assert!(
        apk::verify(&plain)
            .unwrap_err()
            .contains("no APK Signing Block")
    );
}

/// Review 0.2.2 release, L-8 (mutation M7): a signer that lists its
/// signature algorithm twice is refused - each listing would have the
/// whole APK read once more.
#[test]
fn a_signature_listed_twice_is_refused() {
    use buddy_fake::zipw::{File, TestSigner};
    let s = TestSigner::new("twice");
    let files = [File {
        name: "AndroidManifest.xml",
        data: b"a manifest",
        deflate: false,
    }];
    assert!(buddy_cert::apk::verify(&s.sign(&files)).is_ok());
    let e = buddy_cert::apk::verify(&s.sign_n(&files, 2)).unwrap_err();
    assert!(e.contains("listed twice"), "{e}");
}
