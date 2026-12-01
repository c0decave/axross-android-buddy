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
    // pushed with the time of now, not 1970 (L4)
    let Some(buddy_fake::Node::File { mtime, .. }) =
        phone.files.get(&b"/sdcard/Download/BuddyTestCA.crt"[..])
    else {
        panic!("not pushed")
    };
    let now = buddy_adb::sync::now_mtime() as i64;
    assert!((now - *mtime as i64).abs() < 600, "dated {mtime}");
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
    // (the fake's su answers "0", not the script's start mark: the script
    // never ran, so the store is untouched - and said so)
    let e = buddy_cert::android::system_overlay(&d, &c).unwrap_err();
    assert!(
        e.to_string().contains("not changed") && e.to_string().contains("did not run"),
        "{e}"
    );
    let phone = f.phone(id);
    let phone = phone.lock().unwrap();
    let su = phone
        .commands
        .iter()
        .find(|c| c.starts_with("su -c sh /data/local/tmp/buddy-ca-"))
        .unwrap();
    assert!(su.contains("/02639f60.0 "), "{su}");
    // the work folder is removed again: the shell's own two files, never
    // `rm -r` (the root script cleans up after itself when it runs)
    assert!(
        phone
            .commands
            .iter()
            .any(|c| c.starts_with("rm -f -- /data/local/tmp/buddy-ca-"))
    );
    assert!(phone.commands.iter().all(|c| !c.contains("rm -rf")));
}

/// Review 1, L12: names escaped as RFC 4514 (and OpenSSL) do, strict
/// dates, the exact key size, self-signed by bytes, no trailing bytes.
#[test]
fn names_dates_keys_and_bytes_are_shown_as_they_are() {
    let first = |n: &str| pem::certificates(&fixture(n)).into_iter().next().unwrap();
    // a comma inside a value can't pass for another attribute
    let c = parse(&first("commaspoof.pem")).unwrap();
    assert_eq!(
        c.subject_text(),
        r"CN=Fake\,O=Google Trust Services LLC\,C=US,O=Evil"
    );
    let c = parse(&first("raw_specialchars.der")).unwrap();
    assert_eq!(c.subject_text(), r"CN=a\,O=Bank\+CN=x");
    assert_eq!(buddy_cert::x509::escape_value(" #x "), r"\ #x\ ");
    assert_eq!(
        buddy_cert::x509::escape_value("#a;b<c>\"d\\"),
        r#"\#a\;b\<c\>\"d\\"#
    );
    // RSA 2047 is 2047 bits
    assert_eq!(parse(&first("rsa2047.pem")).unwrap().key, "RSA 2047");
    // 30 February and a 60th second are not dates
    assert!(parse(&fixture("raw_feb30.der")).is_err());
    assert!(parse(&fixture("raw_leapsec.der")).is_err());
    // issuer "Same" as PrintableString, subject "Same" as UTF8String: the
    // same text, not the same name bytes
    let c = parse(&fixture("raw_selfsigned_fake.der")).unwrap();
    assert_eq!(c.subject_text(), c.issuer_text());
    assert!(!c.self_signed());
    assert!(parse(&fixture("utc.der")).unwrap().self_signed());
    // bytes after a DER certificate: not part of it, never pushed
    let t = fixture("raw_trailing.der");
    assert!(parse(&t).is_err(), "parse takes one certificate exactly");
    let got = pem::certificates(&t);
    assert_eq!(got.len(), 1);
    assert!(!got[0].ends_with(b"GARBAGE"));
    let c = parse(&got[0]).unwrap();
    assert_eq!(c.raw, got[0]);
    // a PEM text that starts with "0" (ASCII 0x30) is read as text
    let mut text = b"0 s:CN=example\n".to_vec();
    text.extend_from_slice(&fixture("utc.pem"));
    assert_eq!(pem::certificates(&text), vec![fixture("utc.der")]);
}

/// Review 1, L12: a system store that can't be listed is an error, not
/// "no CAs".
#[test]
fn an_unreadable_store_is_an_error() {
    use buddy_adb::{Adb, Cancel, Ctl, Server, Transport};
    let f = buddy_fake::FakeServer::start();
    // no cacerts folder at all
    let id = f.add_phone("CA3", buddy_fake::Phone::default());
    let adb = Adb::new(Server::new(f.addr).unwrap());
    let d = buddy_device::Device::open(
        &adb,
        &Transport {
            serial: "CA3".into(),
            transport_id: Some(id),
        },
        &Ctl::timeout(std::time::Duration::from_secs(5)),
    )
    .unwrap();
    let r = buddy_cert::android::system(&d, &Cancel::new());
    assert!(r.is_err(), "{r:?}");
}

/// Review 1, L17: root is `su -c id -u`; a rooted phone without any user
/// CA (no cacerts-added folder yet) has root and an empty user store.
#[test]
fn root_without_a_user_store_folder_is_still_root() {
    use buddy_adb::{Adb, Ctl, Server, Transport};
    let f = buddy_fake::FakeServer::start();
    let p = buddy_fake::Phone {
        su: true,
        ..buddy_fake::Phone::default()
    };
    let id = f.add_phone("CA4", p);
    let adb = Adb::new(Server::new(f.addr).unwrap());
    let d = buddy_device::Device::open(
        &adb,
        &Transport {
            serial: "CA4".into(),
            transport_id: Some(id),
        },
        &Ctl::timeout(std::time::Duration::from_secs(5)),
    )
    .unwrap();
    assert!(buddy_cert::android::has_root(&d).unwrap());
    assert_eq!(buddy_cert::android::user(&d).unwrap(), Vec::new());
}

/// Chaos BUG-04: after a lost answer the phone-side lock and result file
/// decide. A script holding the lock is never tidied away and its outcome
/// is "not known" until its result file says; "not changed" only when the
/// program took the lock itself (the script never ran and never will).
#[test]
fn the_overlay_check_reads_the_lock_and_the_result_file() {
    use buddy_adb::{Adb, AdbError, Ctl, Server, Transport};
    use buddy_cert::android::{Pending, overlay_check};
    use buddy_fake::Node;
    use std::time::Duration;
    let f = buddy_fake::FakeServer::start();
    let work = "/data/local/tmp/buddy-ca-0123456789ab";
    let mut p = buddy_fake::Phone::default();
    for d in ["/data", "/data/local", "/data/local/tmp", work] {
        p.files.insert(d.as_bytes().to_vec(), Node::dir());
    }
    p.files
        .insert(format!("{work}/lock").into_bytes(), Node::dir());
    p.files.insert(
        format!("{work}/overlay.sh").into_bytes(),
        Node::file(b"script"),
    );
    p.files
        .insert(format!("{work}/02639f60.0").into_bytes(), Node::file(b"CA"));
    let id = f.add_phone("CA3", p);
    let adb = Adb::new(Server::new(f.addr).unwrap());
    let d = buddy_device::Device::open(
        &adb,
        &Transport {
            serial: "CA3".into(),
            transport_id: Some(id),
        },
        &Ctl::timeout(Duration::from_secs(5)),
    )
    .unwrap();
    let pending = Pending {
        work: work.into(),
        ca_file: "02639f60.0".into(),
    };
    let has = |path: &str| {
        f.phone(id)
            .lock()
            .unwrap()
            .files
            .contains_key(path.as_bytes())
    };
    // 1. the script holds the lock, no result yet: not known, nothing removed
    let e = overlay_check(&d, &pending, Duration::from_millis(600)).unwrap_err();
    assert!(matches!(e, AdbError::Lost(_)), "{e:?}");
    assert!(!e.to_string().contains("not changed"), "{e}");
    assert!(has(&format!("{work}/02639f60.0")) && has(&format!("{work}/overlay.sh")));
    // 2. its result file says it is done: that outcome, the file read away
    f.phone(id).lock().unwrap().files.insert(
        format!("{work}.result").into_bytes(),
        Node::file(
            b"BUDDY-CA-START\nBUDDY-CA-ACTIVE /system/etc/security/cacerts 4\nBUDDY-CA-NEW 02639f60.0\nBUDDY-CA-DONE\nBUDDY-CA-END\n",
        ),
    );
    let o = overlay_check(&d, &pending, Duration::from_millis(600)).unwrap();
    assert_eq!(o.file, "02639f60.0");
    assert!(!has(&format!("{work}.result")));
    // 3. no script ever took the lock: ours, so "not changed" and tidied
    f.phone(id)
        .lock()
        .unwrap()
        .files
        .remove(format!("{work}/lock").as_bytes());
    let e = overlay_check(&d, &pending, Duration::from_millis(600)).unwrap_err();
    assert!(matches!(e, AdbError::Fail(_)), "{e:?}");
    assert!(e.to_string().contains("not changed"), "{e}");
    assert!(!has(&format!("{work}/02639f60.0")) && !has(&format!("{work}/overlay.sh")));
    assert!(!has(work), "the work folder is removed");
}
