//! The verifier against real APKs (the F-Droid, GitHub and apksigner-made
//! ones of a corpus kept outside the repository): each must verify, with
//! the signer's SHA-256 a 64-digit hex, and a flipped byte in the signed
//! part must not. The corpus folder is named by `BUDDY_APK_CORPUS`
//! (default `/work/tmp-apk-corpus`); without it the test does nothing.

use std::path::PathBuf;

fn corpus() -> Vec<PathBuf> {
    let root = PathBuf::from(
        std::env::var("BUDDY_APK_CORPUS").unwrap_or_else(|_| "/work/tmp-apk-corpus".into()),
    );
    let mut v = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&root) {
        for d in rd.flatten() {
            if let Ok(rd2) = std::fs::read_dir(d.path()) {
                for f in rd2.flatten() {
                    if f.path().extension().is_some_and(|e| e == "apk") {
                        v.push(f.path());
                    }
                }
            }
        }
    }
    v.sort();
    v
}

#[test]
fn real_apks_verify_and_a_flipped_byte_does_not() {
    let list = corpus();
    if list.is_empty() {
        eprintln!("no APK corpus here: nothing checked");
        return;
    }
    for p in &list {
        let name = p.display().to_string();
        let f = std::fs::File::open(p).unwrap();
        match buddy_cert::apk::verify_file(f) {
            Ok(s) => {
                eprintln!(
                    "ok   {name}: v{} {}",
                    s.scheme,
                    s.cert_sha256
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect::<String>()
                );
                // (a byte flipped in the first entry's data)
                let mut b = std::fs::read(p).unwrap();
                if b.len() > 200 {
                    b[100] ^= 0x01;
                    assert!(
                        buddy_cert::apk::verify(&b).is_err(),
                        "{name}: flipped byte accepted"
                    );
                }
            }
            // (k9mail's test APK is signed with an RSA-1024 key: refused as a
            // weak key, on purpose - the one APK of the corpus that is)
            Err(e) => {
                eprintln!("refused {name}: {e}");
                assert!(
                    name.contains("k9mail") && e.contains("shorter than 2048"),
                    "{name}: {e}"
                );
            }
        }
    }
}
