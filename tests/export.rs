//! The export of messages and contacts (src/export) against the fake
//! companion: every page read (more conversations, messages and contacts
//! than one page holds), the "SMS Backup & Restore" XML well-formed and
//! as that app's schema has it, the MMS attachments in their folder and in
//! the XML, vCards that read back to the contacts, CSV and HTML that keep
//! the texts and run nothing; what is not included, from the stats; the
//! SMS restore through the companion (approved, refused, not the default
//! SMS app) and the contacts handed to the phone's Contacts app.
#![cfg(unix)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use axross_android_buddy::export::{self, MsgKind, Options, formats, xml};
use buddy_adb::{Adb, Cancel, Ctl, Server, Transport};
use buddy_companion::setup::Trust;
use buddy_device::Device;
use buddy_fake::{FakeCompanion, FakeServer, Node, Phone};
use serde_json::{Value, json};

const TRUST: Trust = Trust {
    allow_unpinned: true,
    allow_debug: false,
    accept: None,
};

fn device(f: &FakeServer, serial: &str, id: u64) -> Device {
    let adb = Adb::new(Server::new(f.addr).unwrap());
    Device::open(
        &adb,
        &Transport {
            serial: serial.into(),
            transport_id: Some(id),
        },
        &Ctl::timeout(Duration::from_secs(5)),
    )
    .unwrap()
}

fn tmpdir(name: &str) -> PathBuf {
    let d = buddy_fake::scratch::shared(format!("buddy-export-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nnot really a picture \x00\xff";
const ODD: &str =
    "Quotes \" ' <tags> & ampersands, commas; semicolons\nand a second line 😀 \u{202e}rtl";

/// A companion with 3 conversations - one of 1203 messages (three pages
/// of 500 and a rest), an MMS with a picture among them - and 1500
/// contacts (two pages of 1000).
fn companion() -> FakeCompanion {
    let mut c = FakeCompanion::new();
    c.threads = (1..=3u64)
        .map(|t| {
            json!({"id": t, "date": 1_764_150_000_000u64 - t, "message_count": 1, "unread_count": 0,
                "snippet": "x", "read": true, "has_attachment": false, "error": false, "archived": false,
                "recipients": [{"address": format!("+1555000000{t}"), "contact_id": t, "name": format!("Person {t}")}]})
        })
        .collect();
    let mut msgs: BTreeMap<u64, Vec<Value>> = BTreeMap::new();
    // thread 1: 1203 SMS and one MMS, newest first (as the companion pages)
    let mut t1 = Vec::new();
    for k in (0..1203u64).rev() {
        t1.push(
            json!({"kind": "sms", "id": 10_000 + k, "thread_id": 1, "address": "+15550000001",
            "date": 1_700_000_000_000u64 + k * 60_000, "date_sent": 0,
            "box": if k % 3 == 0 { "sent" } else { "inbox" }, "read": true, "seen": true,
            "status": "none", "body": if k == 7 { ODD.to_owned() } else { format!("message {k}") },
            "sub_id": 1, "locked": false, "error_code": 0}),
        );
    }
    t1.insert(
        0,
        json!({"kind": "mms", "id": 77, "thread_id": 1, "date": 1_800_000_000_000u64, "date_sent": 0,
            "box": "inbox", "read": false, "seen": true, "subject": null,
            "addresses": [{"address": "+15550000001", "role": "from"}, {"address": "+15559999999", "role": "to"}],
            "text": "Look at this", "attachments": [{"part_id": 301, "mime": "image/png", "name": "../../evil name.png"}],
            "sub_id": 1, "locked": false}),
    );
    msgs.insert(1, t1);
    msgs.insert(
        2,
        vec![json!({"kind": "sms", "id": 5, "thread_id": 2, "address": "+15550000002",
            "date": 1_600_000_000_000u64, "date_sent": 0, "box": "inbox", "read": true, "seen": true,
            "status": "none", "body": "=HYPERLINK(\"http://x\")", "sub_id": 1, "locked": false, "error_code": 0})],
    );
    msgs.insert(3, Vec::new());
    c.messages = msgs;
    c.part_data.insert(301, ("image/png".into(), PNG.to_vec()));
    c.contacts = (0..1500u64)
        .map(|k| {
            let name = if k == 3 {
                format!("Ödön; \"the\", {}\\ long name {}", "x".repeat(80), k)
            } else {
                format!("Contact {k:04}")
            };
            json!({"id": k + 1, "lookup_key": format!("k{k}"), "name": name, "starred": k % 10 == 0,
                "has_photo": false, "numbers": [
                    {"number": format!("+1 555 {k:07}"), "normalized": format!("+1555{k:07}"), "type": "mobile", "label": null},
                    {"number": "+49 30 1234", "normalized": null, "type": "custom", "label": "Büro 2"}]})
        })
        .collect();
    c
}

fn sms_count(c: &FakeCompanion) -> usize {
    c.messages
        .values()
        .flatten()
        .filter(|m| m["kind"] == "sms")
        .count()
}

/// The "SMS Backup & Restore" schema (its XSD, as that app publishes it):
/// the root, the required attributes of `sms` and `mms`, an MMS's parts
/// and addresses.
fn check_schema(text: &str) -> (usize, usize) {
    let els = xml::elements(text, false).expect("well-formed XML");
    assert_eq!(els[0].name, "smses");
    let count: usize = els[0].get("count").unwrap().parse().unwrap();
    let mut sms = 0;
    let mut mms = 0;
    for e in &els[1..] {
        let need: &[&str] = match (e.name.as_str(), e.parent.as_deref()) {
            ("sms", Some("smses")) => {
                sms += 1;
                let t: u8 = e.get("type").unwrap().parse().unwrap();
                assert!((1..=6).contains(&t));
                assert!(matches!(e.get("read"), Some("0" | "1")));
                e.get("date").unwrap().parse::<u64>().unwrap();
                &[
                    "protocol",
                    "address",
                    "date",
                    "type",
                    "subject",
                    "body",
                    "toa",
                    "sc_toa",
                    "service_center",
                    "read",
                    "status",
                    "locked",
                ]
            }
            ("mms", Some("smses")) => {
                mms += 1;
                &[
                    "date",
                    "ct_t",
                    "msg_box",
                    "rr",
                    "sub",
                    "read_status",
                    "seen",
                    "m_id",
                    "sub_cs",
                    "resp_st",
                    "retr_st",
                    "d_tm",
                    "text_only",
                    "exp",
                    "locked",
                    "st",
                    "retr_txt_cs",
                    "ct_cls",
                    "read",
                    "m_type",
                    "ct_l",
                    "tr_id",
                    "m_size",
                    "v",
                    "address",
                ]
            }
            ("parts", Some("mms")) | ("addrs", Some("mms")) => &[],
            ("part", Some("parts")) => &[
                "seq", "ct", "name", "chset", "cd", "fn", "cid", "cl", "ctt_s", "ctt_t", "text",
            ],
            ("addr", Some("addrs")) => &["address", "type", "charset"],
            (n, p) => panic!("<{n}> in <{p:?}> is not in the schema"),
        };
        for a in need {
            assert!(e.get(a).is_some(), "<{}> lacks {a}", e.name);
        }
    }
    assert_eq!(count, sms + mms);
    (sms, mms)
}

/// RFC 4180 rows (quoted cells may hold line breaks).
fn csv_rows(t: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut cell = String::new();
    let mut q = false;
    let mut chars = t.chars().peekable();
    while let Some(c) = chars.next() {
        match (q, c) {
            (true, '"') if chars.peek() == Some(&'"') => {
                cell.push('"');
                chars.next();
            }
            (true, '"') => q = false,
            (true, c) => cell.push(c),
            (false, '"') => q = true,
            (false, ',') => row.push(std::mem::take(&mut cell)),
            (false, '\r') => {}
            (false, '\n') => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
            }
            (false, c) => cell.push(c),
        }
    }
    rows
}

fn mode(p: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

#[test]
fn every_page_exported_in_every_format_and_read_back() {
    let f = FakeServer::start();
    let mut c = companion();
    c.stats = Some(
        json!({"android": {"sdk_int": 35, "release": "15"}, "default_sms_app": false,
        "restricted": true, "sub_filter": false, "read_sms_op": "allow",
        "threads": {"total": 3, "empty": 1, "none_readable": 0, "partly_readable": 0},
        "sms": {"total": 1300}, "mms": {"total": 1}, "hidden": 0}),
    );
    let want_sms = sms_count(&c);
    let tid = f.add_phone("EX1", Phone::new("Pixel_8").with_companion(c.clone()));
    let dev = device(&f, "EX1", tid);
    let base = tmpdir("all");
    let mut seen_progress = 0;
    let w = export::export(
        &dev,
        TRUST,
        &base,
        "Pixel 8 abcd",
        &Options::default(),
        &Cancel::new(),
        &mut |_| seen_progress += 1,
    )
    .unwrap();
    assert!(seen_progress > 3);
    assert_eq!(w.sms as usize, want_sms);
    assert_eq!(w.mms, 1);
    assert_eq!(w.contacts, 1500, "both pages of contacts");
    assert_eq!(w.attachments, 1);
    assert_eq!(w.verified.len(), 2, "{:?}", w.verified);
    // the folder and its files: the user's alone
    assert_eq!(mode(&w.dir), 0o700);
    for name in &w.files {
        assert_eq!(mode(&w.dir.join(name)), 0o600, "{name}");
    }
    assert!(w.dir.starts_with(base.join("Pixel 8 abcd")));
    // what is missing, from the stats
    let missing = w.missing.join("\n");
    assert!(
        missing.contains(&format!("{} of the phone's 1300 SMS", 1300 - want_sms)),
        "{missing}"
    );
    assert!(missing.contains("Drafts"), "{missing}");
    assert!(missing.contains("RCS"), "{missing}");
    let readme = std::fs::read_to_string(w.dir.join("README.txt")).unwrap();
    assert!(readme.contains("personal data"));
    assert!(readme.contains("Drafts"));

    // the XML: well-formed, the app's schema, every message, the odd text
    // whole, the MMS with its picture
    let text = std::fs::read_to_string(w.dir.join("sms-backup.xml")).unwrap();
    assert_eq!(check_schema(&text), (want_sms, 1));
    let els = xml::elements(&text, false).unwrap();
    assert!(els.iter().any(|e| e.get("body") == Some(ODD)));
    let pic = els
        .iter()
        .find(|e| e.name == "part" && e.get("ct") == Some("image/png"))
        .unwrap();
    assert_eq!(
        axross_android_buddy::update::base64_decode(pic.get("data").unwrap()).unwrap(),
        PNG
    );
    let mms = els.iter().find(|e| e.name == "mms").unwrap();
    assert_eq!(mms.get("address"), Some("+15550000001~+15559999999"));
    assert!(
        els.iter()
            .any(|e| e.name == "addr" && e.get("type") == Some("137"))
    );
    // (and the restore reads it back)
    let rf = export::read_restore_file(&text).unwrap();
    assert_eq!((rf.sms.len(), rf.mms), (want_sms, 1));
    assert!(rf.sms.iter().any(|s| s.body == ODD));

    // the attachment: in its folder, its name never a path
    let att = std::fs::read_dir(w.dir.join("attachments"))
        .unwrap()
        .flatten()
        .collect::<Vec<_>>();
    assert_eq!(att.len(), 1);
    let name = att[0].file_name().to_string_lossy().into_owned();
    assert!(name.starts_with("77-301-") && !name.contains('/'), "{name}");
    assert_eq!(std::fs::read(att[0].path()).unwrap(), PNG);

    // CSV: a header and one row per message, the odd text whole, a formula
    // defused
    let rows = csv_rows(&std::fs::read_to_string(w.dir.join("messages.csv")).unwrap());
    assert_eq!(rows.len(), want_sms + 2);
    assert!(rows.iter().all(|r| r.len() == rows[0].len()));
    assert!(rows.iter().any(|r| r[8] == ODD));
    assert!(rows.iter().any(|r| r[8] == "'=HYPERLINK(\"http://x\")"));
    // HTML: escaped, no script, the picture by its relative path
    let html = std::fs::read_to_string(w.dir.join("messages.html")).unwrap();
    assert!(!html.contains("<tags>"));
    assert!(html.contains("&lt;tags&gt;"));
    assert!(!html.to_lowercase().contains("<script"));
    assert!(!html.contains('\u{202e}'));
    assert!(html.contains("Content-Security-Policy"));
    assert!(html.contains(&format!("src=\"attachments/{}\"", name.replace(' ', "%20"))));

    // vCards: read back to the contacts, names and numbers whole
    let vcf = std::fs::read_to_string(w.dir.join("contacts.vcf")).unwrap();
    assert!(vcf.split("\r\n").all(|l| l.len() <= 75));
    let cards = formats::read_vcards(&vcf).unwrap();
    assert_eq!(cards.len(), 1500);
    assert!(cards.iter().all(|c| c.version == "3.0"));
    assert_eq!(
        cards[3].name,
        format!("Ödön; \"the\", {}\\ long name 3", "x".repeat(80))
    );
    assert_eq!(cards[3].tels[0], ("+1 555 0000003".into(), "CELL".into()));
    assert_eq!(cards[3].tels[1].1, "X-BRO2", "a custom label as X-");
    assert!(cards[0].starred && !cards[1].starred);
    let rows = csv_rows(&std::fs::read_to_string(w.dir.join("contacts.csv")).unwrap());
    assert_eq!(rows.len(), 1501);
    // (BUDDY_KEEP_EXPORT: kept, for a look with other tools)
    if std::env::var_os("BUDDY_KEEP_EXPORT").is_none() {
        let _ = std::fs::remove_dir_all(&base);
    }
}

#[test]
fn vcard_4_and_a_companion_without_stats() {
    let f = FakeServer::start();
    let tid = f.add_phone("EX2", Phone::new("Pixel_8").with_companion(companion()));
    let dev = device(&f, "EX2", tid);
    let base = tmpdir("v4");
    let opts = Options {
        xml: false,
        csv: false,
        html: true,
        attachments: false,
        vcard4: true,
        contacts_csv: false,
        ..Options::default()
    };
    let w = export::export(&dev, TRUST, &base, "p", &opts, &Cancel::new(), &mut |_| {}).unwrap();
    assert_eq!(w.files, ["README.txt", "messages.html", "contacts.vcf"]);
    let cards = formats::read_vcards(&std::fs::read_to_string(w.dir.join("contacts.vcf")).unwrap())
        .unwrap();
    assert!(cards.iter().all(|c| c.version == "4.0"));
    assert_eq!(cards[0].tels[0].1, "CELL");
    assert!(w.missing.iter().any(|m| m.contains("can't count")));
    assert!(!w.dir.join("attachments").exists());
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn a_missing_permission_is_named() {
    let f = FakeServer::start();
    let c = FakeCompanion {
        denied: vec!["READ_SMS".into()],
        ..companion()
    };
    let tid = f.add_phone("EX3", Phone::new("Pixel_8").with_companion(c));
    let dev = device(&f, "EX3", tid);
    let base = tmpdir("perm");
    let e = export::export(
        &dev,
        TRUST,
        &base,
        "p",
        &Options::default(),
        &Cancel::new(),
        &mut |_| {},
    )
    .unwrap_err();
    assert!(e.contains("READ_SMS"), "{e}");
    // nothing half-written
    assert!(!base.join("p").exists());
    let _ = std::fs::remove_dir_all(&base);
}

fn restore_file() -> String {
    let mut s = String::from(
        "<?xml version='1.0' encoding='UTF-8' standalone='yes' ?>\n<smses count=\"4\">\n",
    );
    s.push_str("<sms protocol=\"0\" address=\"+15550001\" date=\"1600000000000\" type=\"1\" subject=\"null\" body=\"Hi &#55357;&#56832; there\" read=\"1\" />\n");
    s.push_str("<sms protocol=\"0\" address=\"+15550001\" date=\"1600000001000\" type=\"2\" subject=\"null\" body=\"Back\" read=\"1\" />\n");
    s.push_str(
        "<sms protocol=\"0\" address=\"x\" date=\"1600000002000\" type=\"9\" body=\"odd\" />\n",
    );
    s.push_str("<mms date=\"1600000003000\" msg_box=\"1\"><parts/><addrs/></mms>\n</smses>\n");
    s
}

#[test]
fn sms_restore_through_the_companion() {
    let f = FakeServer::start();
    let tid = f.add_phone("EX4", Phone::new("Pixel_8").with_companion(companion()));
    let dev = device(&f, "EX4", tid);
    let rf = export::read_restore_file(&restore_file()).unwrap();
    assert_eq!((rf.sms.len(), rf.mms, rf.odd), (2, 1, 1));
    assert_eq!(rf.sms[0].body, "Hi 😀 there");
    let mut states = Vec::new();
    let r = export::restore(&dev, TRUST, &rf.sms, &Cancel::new(), &mut |s| {
        states.push(s)
    })
    .unwrap();
    assert_eq!((r.inserted, r.skipped), (2, 0));
    assert_eq!(
        r.previous_default.as_deref(),
        Some("com.google.android.apps.messaging")
    );
    assert_eq!(states[0], export::RestoreState::Asking);
    let written = f
        .phone(tid)
        .lock()
        .unwrap()
        .companion
        .as_ref()
        .unwrap()
        .restored
        .clone();
    assert_eq!(written[0]["box"], "inbox");
    assert_eq!(written[1]["box"], "sent");
    assert_eq!(written[0]["sub_id"], -1);
    // again: already there
    let r = export::restore(&dev, TRUST, &rf.sms, &Cancel::new(), &mut |_| {}).unwrap();
    assert_eq!(r.skipped, 2);

    // the user says no; Android keeps the other default SMS app
    for (answer, says) in [
        ("denied", "said no"),
        ("not_default_sms_app", "only the default SMS app"),
    ] {
        f.phone(tid)
            .lock()
            .unwrap()
            .companion
            .as_mut()
            .unwrap()
            .restore_answer = answer.into();
        let e = export::restore(&dev, TRUST, &rf.sms, &Cancel::new(), &mut |_| {}).unwrap_err();
        assert!(
            e.contains(says) && e.to_lowercase().contains("nothing was written"),
            "{e}"
        );
    }
    // not an SMS backup at all
    assert!(export::read_restore_file("<a/>").is_err());
    assert!(export::read_restore_file("<smses><sms").is_err());
}

#[test]
fn contacts_go_to_the_phones_contacts_app() {
    let f = FakeServer::start();
    let tid = f.add_phone("EX5", Phone::new("Pixel_8"));
    let dev = device(&f, "EX5", tid);
    let dir = tmpdir("vcf");
    let vcf = dir.join("c.vcf");
    std::fs::write(
        &vcf,
        "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Ada\r\nTEL;TYPE=CELL:+1555\r\nEND:VCARD\r\n",
    )
    .unwrap();
    let target = export::import_vcf(&dev, &vcf, &Cancel::new()).unwrap();
    assert!(target.starts_with("/sdcard/Download/axross-share/axross-contacts-"));
    let cmds = f.phone(tid).lock().unwrap().commands.clone();
    assert!(
        cmds.iter().any(|c| c.contains("android.intent.action.VIEW")
            && c.contains("text/x-vcard")
            && c.contains("content://media/external/file/")),
        "{cmds:?}"
    );
    assert!(matches!(
        f.phone(tid).lock().unwrap().files.get(target.as_bytes()),
        Some(Node::File { .. })
    ));
    export::remove_pushed(&dev, &target);
    assert!(
        !f.phone(tid)
            .lock()
            .unwrap()
            .files
            .contains_key(target.as_bytes())
    );
    // not a vCard: refused before anything reaches the phone
    std::fs::write(&vcf, "hello").unwrap();
    assert!(export::import_vcf(&dev, &vcf, &Cancel::new()).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn parsing_keeps_full_texts() {
    let m = export::ExMessage::parse(
        &json!({"kind": "sms", "id": 1, "body": "a\u{0}b\u{1}c", "box": "inbox"}),
    )
    .unwrap();
    assert_eq!(m.kind, MsgKind::Sms);
    assert_eq!(m.body, "abc");
    let long = "y".repeat(20_000);
    let m = export::ExMessage::parse(&json!({"kind": "sms", "id": 1, "body": long})).unwrap();
    assert_eq!(m.body.len(), 20_000, "not cut as the conversation view is");
}

/// A large SMS restore over the phone's own network (review net-1): an
/// `ip:port` transport on a Bluetooth-like link, one shared wire, the
/// companion's session with the link's times - 2,000 messages go through
/// whole, the session never closes on the way, and nothing is written twice.
#[test]
fn a_large_sms_restore_over_a_bluetooth_link() {
    let serial = "192.168.44.1:5555";
    buddy_adb::ctl::set_link_factor(serial, 3);
    let f = FakeServer::start()
        .with_link(Duration::from_millis(40), 300_000)
        .with_shared_link();
    let tid = f.add_phone(serial, Phone::new("Pixel_8").with_companion(companion()));
    let dev = device(&f, serial, tid);
    let mut file = String::from(
        "<?xml version='1.0' encoding='UTF-8' standalone='yes' ?>\n<smses count=\"2000\">\n",
    );
    for k in 0..2000u64 {
        file.push_str(&format!(
            "<sms protocol=\"0\" address=\"+15550001\" date=\"{}\" type=\"{}\" subject=\"null\" body=\"message number {k} with some text to make the line longer than a few bytes\" read=\"1\" />\n",
            1_600_000_000_000u64 + k * 1000,
            if k % 2 == 0 { 1 } else { 2 }
        ));
    }
    file.push_str("</smses>\n");
    let rf = export::read_restore_file(&file).unwrap();
    assert_eq!(rf.sms.len(), 2000);
    let t = std::time::Instant::now();
    let r = export::restore(&dev, TRUST, &rf.sms, &Cancel::new(), &mut |_| {}).unwrap();
    assert_eq!((r.inserted, r.skipped), (2000, 0), "{r:?}");
    eprintln!(
        "a 2,000-message restore over the link took {:?}",
        t.elapsed()
    );
    let written = f
        .phone(tid)
        .lock()
        .unwrap()
        .companion
        .as_ref()
        .unwrap()
        .restored
        .len();
    assert_eq!(written, 2000);
    buddy_adb::ctl::set_link_factor(serial, 1);
}
