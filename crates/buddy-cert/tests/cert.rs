//! The reader against OpenSSL's own answers, fuzzed, and the phone's
//! stores through the fake.

use buddy_cert::{parse, pem};

fn fixture(n: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/{n}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

#[test]
fn as_openssl_says() {
    let c = parse(&fixture("utc.der")).unwrap();
    assert_eq!(
        c.subject_text(),
        "emailAddress=ca@example.test,CN=Buddy Test CA,OU=Unit,O=Test Org,ST=Berlin,C=DE"
    );
    assert_eq!(c.issuer_text(), c.subject_text());
    assert!(c.self_signed());
    assert_eq!(
        c.fingerprint(),
        "09:DB:66:14:1E:3B:CE:51:5F:9F:13:C0:C2:01:74:75:43:CD:58:B5:8B:45:3A:08:D4:6B:82:98:62:48:98:B0"
    );
    assert_eq!(c.android_name(), "02639f60.0");
    assert_eq!(
        buddy_cert::x509::show_time(c.not_after),
        "2036-11-28 00:35:50 UTC"
    );
    assert_eq!(c.key, "RSA 2048");
    assert_eq!(c.title(), "Buddy Test CA");

    let g = parse(&fixture("gen.der")).unwrap();
    assert_eq!(g.subject_text(), "CN=Long Lived,O=Ümlaut Ltd");
    assert_eq!(
        buddy_cert::x509::show_time(g.not_after),
        "2081-09-03 00:35:50 UTC",
        "GeneralizedTime"
    );
    assert_eq!(g.android_name(), "006d16b8.0");
    assert_eq!(g.key, "EC P-256");
    assert_eq!(
        g.fingerprint(),
        "28:12:18:8F:A1:B7:DF:85:7E:7E:42:82:1F:54:01:01:EB:B7:3A:3C:8C:81:40:17:E1:4B:0B:05:6D:46:C0:FF"
    );

    let i = parse(&pem::certificates(&fixture("isrg.pem"))[0]).unwrap();
    assert_eq!(
        i.subject_text(),
        "CN=ISRG Root X1,O=Internet Security Research Group,C=US"
    );
    assert_eq!(
        buddy_cert::x509::show_time(i.not_before),
        "2015-06-04 11:04:38 UTC"
    );
    assert_eq!(i.android_name(), "6187b673.0");
    assert_eq!(i.key, "RSA 4096");
    // PEM and DER give the same
    assert_eq!(
        pem::certificates(&fixture("utc.pem"))[0],
        fixture("utc.der")
    );
    assert_eq!(
        pem::certificates(pem::encode(&fixture("gen.der")).as_bytes())[0],
        fixture("gen.der")
    );
}

/// Mutated and random input: an error or a certificate, never a panic,
/// never slow (a seeded loop: no fuzzer crate offline).
#[test]
fn fuzzed() {
    let seeds = [fixture("utc.der"), fixture("gen.der"), fixture("isrg.der")];
    let mut x = 0x2545_F491_4F6C_DD1Du64;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let t = std::time::Instant::now();
    let mut ok = 0;
    for round in 0..60_000 {
        let mut b = seeds[round % 3].clone();
        match next() % 5 {
            0 => {
                for _ in 0..(next() % 8 + 1) {
                    let i = (next() as usize) % b.len();
                    b[i] = next() as u8;
                }
            }
            1 => b.truncate((next() as usize) % b.len()),
            2 => {
                let i = (next() as usize) % b.len();
                b.insert(i, next() as u8);
            }
            3 => {
                // a length byte made huge
                let i = (next() as usize) % b.len();
                b[i] = 0x84;
            }
            _ => {
                b = (0..(next() % 300)).map(|_| next() as u8).collect();
            }
        }
        if let Ok(c) = parse(&b) {
            ok += 1;
            let _ = (
                c.subject_text(),
                c.android_name(),
                buddy_cert::x509::show_time(c.not_after),
            );
        }
        let _ = pem::certificates(&b);
    }
    assert!(ok > 0, "some mutations still parse");
    assert!(
        t.elapsed() < std::time::Duration::from_secs(30),
        "{:?}",
        t.elapsed()
    );
}

#[test]
fn the_phone_stores_through_the_fake() {
    use buddy_adb::{Adb, Cancel, Ctl, Server, Transport};
    let f = buddy_fake::FakeServer::start();
    let mut p = buddy_fake::Phone::default();
    p.files.insert(
        b"/system/etc/security/cacerts".to_vec(),
        buddy_fake::Node::dir(),
    );
    p.files.insert(
        b"/system/etc/security/cacerts/6187b673.0".to_vec(),
        buddy_fake::Node::file(&fixture("isrg.pem")),
    );
    p.files.insert(
        b"/system/etc/security/cacerts/bad.0".to_vec(),
        buddy_fake::Node::file(b"not a cert"),
    );
    let id = f.add_phone("CA1", p);
    let adb = Adb::new(Server::new(f.addr).unwrap());
    let d = buddy_device::Device::open(
        &adb,
        &Transport {
            serial: "CA1".into(),
            transport_id: Some(id),
        },
        &Ctl::timeout(std::time::Duration::from_secs(5)),
    )
    .unwrap();
    let (store, list) = buddy_cert::android::system(&d, &Cancel::new()).unwrap();
    assert_eq!(store, "/system/etc/security/cacerts");
    assert_eq!(list.len(), 2);
    let isrg = list.iter().find(|e| e.file == "6187b673.0").unwrap();
    assert_eq!(isrg.cert.as_ref().unwrap().android_name(), "6187b673.0");
    assert!(
        list.iter()
            .find(|e| e.file == "bad.0")
            .unwrap()
            .cert
            .is_err()
    );
    // without root: the user store is refused
    assert!(buddy_cert::android::user(&d).is_err());
    // the guided install: the file in Download, Settings opened
    let path =
        buddy_cert::android::offer_user_install(&d, &fixture("utc.der"), "Buddy Test CA").unwrap();
    assert_eq!(path, "/sdcard/Download/BuddyTestCA.crt");
    let phone = f.phone(id);
    let phone = phone.lock().unwrap();
    assert!(
        phone
            .files
            .contains_key(&b"/sdcard/Download/BuddyTestCA.crt"[..])
    );
    assert!(
        phone
            .commands
            .iter()
            .any(|c| c.contains("android.settings.SECURITY_SETTINGS"))
    );
}

#[test]
fn the_overlay_runs_its_fixed_script_through_su() {
    use buddy_adb::{Adb, Ctl, Server, Transport};
    let f = buddy_fake::FakeServer::start();
    let p = buddy_fake::Phone {
        su: true,
        ..buddy_fake::Phone::default()
    };
    let id = f.add_phone("CA2", p);
    let adb = Adb::new(Server::new(f.addr).unwrap());
    let d = buddy_device::Device::open(
        &adb,
        &Transport {
            serial: "CA2".into(),
            transport_id: Some(id),
        },
        &Ctl::timeout(std::time::Duration::from_secs(5)),
    )
    .unwrap();
    let der = fixture("utc.der");
    let c = parse(&der).unwrap();
    // (the fake's su answers "0", not the script's end mark: refused)
    let e = buddy_cert::android::system_overlay(&d, &der, &c).unwrap_err();
    assert!(e.to_string().contains("not changed"), "{e}");
    let phone = f.phone(id);
    let phone = phone.lock().unwrap();
    let su = phone
        .commands
        .iter()
        .find(|c| c.starts_with("su -c sh /data/local/tmp/buddy-ca-"))
        .unwrap();
    assert!(su.contains("/02639f60.0 "), "{su}");
    // the work folder is removed again
    assert!(
        phone
            .commands
            .iter()
            .any(|c| c.starts_with("rm -rf -- /data/local/tmp/buddy-ca-"))
    );
}
