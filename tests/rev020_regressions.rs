//! Review 0.2.0 regressions of the program (the reviewers' repros, turned
//! to assert the fixed behaviour):
//! - privacy M1 (R6): privacy mode is one switch for every phone;
//! - privacy M3 (R1) and robustness M2: the root copy of Google Messages'
//!   database never stays on the phone - a stopped read deletes it, a cut
//!   cable's leftover goes at the next read or connect;
//! - correctness F2, robustness M3: an SMS restore that stops part way ends
//!   on the companion and says what was written and that the messaging app
//!   must be made the default again.
#![cfg(unix)]

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::export::{self, RestoreSms, RestoreState};
use axross_android_buddy::rcs;
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Cancel, Ctl, Server, Transport};
use buddy_companion::setup::Trust;
use buddy_device::Device;
use buddy_fake::chaos::within;
use buddy_fake::{FakeCompanion, FakeServer, Node, Phone};
use serde_json::json;

const TRUST: Trust = Trust {
    allow_unpinned: true,
    allow_debug: false,
    accept: None,
};

fn device(addr: std::net::SocketAddr, serial: &str, id: u64) -> Device {
    let adb = Adb::new(Server::new(addr).unwrap());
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

fn add(p: &mut Phone, path: &str, data: &[u8]) {
    let b = path.as_bytes();
    let mut at = 1;
    while let Some(i) = b[at..].iter().position(|&c| c == b'/') {
        p.files
            .entry(b[..at + i].to_vec())
            .or_insert_with(Node::dir);
        at += i + 1;
    }
    p.files.insert(b.to_vec(), Node::file(data));
}

fn rooted_with_bugle() -> Phone {
    let mut p = Phone::new("Pixel_9");
    p.su = true;
    let db = rcs::DB_DIR;
    // (big enough to be pulled in several blocks)
    let big: Vec<u8> = (0..600_000u32).map(|i| (i % 251) as u8).collect();
    add(&mut p, &format!("{db}/bugle_db"), &big);
    add(&mut p, &format!("{db}/bugle_db-wal"), b"wal");
    p.files
        .entry(b"/data/local/tmp".to_vec())
        .or_insert_with(Node::dir);
    p
}

fn copies_on(ph: &Arc<Mutex<Phone>>) -> Vec<String> {
    ph.lock()
        .unwrap()
        .files
        .keys()
        .map(|k| String::from_utf8_lossy(k).into_owned())
        .filter(|k| k.starts_with("/data/local/tmp/axross-rcs-"))
        .collect()
}

/// (privacy M3, R1) the read's job is stopped (a quit cancels its scope)
/// while the copy is pulled: the copy on the phone is deleted all the same.
#[test]
fn a_stopped_rcs_read_deletes_the_copy_on_the_phone() {
    let f = FakeServer::start();
    let mut p = rooted_with_bugle();
    // (the pull waits 3 s after its first 64 KiB: the job is stopped then)
    p.stall_recv_at = Some((64 * 1024, 3000));
    let id = f.add_phone("RCSQ", p);
    let ph = f.phone(id);
    let dev = device(f.addr, "RCSQ", id);
    let scope = Cancel::new();
    let stopper = {
        let (ph, scope) = (ph.clone(), scope.clone());
        std::thread::spawn(move || {
            let t = Instant::now();
            while t.elapsed() < Duration::from_secs(20) {
                if ph.lock().unwrap().stall_recv_at.is_none() {
                    std::thread::sleep(Duration::from_millis(300));
                    scope.cancel();
                    return true;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            false
        })
    };
    let r = within(Duration::from_secs(60), move || {
        buddy_adb::ctl::with_scope(
            buddy_adb::ctl::Scope {
                cancel: scope,
                deadline: None,
            },
            || rcs::read_google_messages(&dev, &Cancel::new()).map(|_| ()),
        )
    });
    assert!(stopper.join().unwrap(), "the job was stopped mid-pull");
    assert!(r.is_err(), "{r:?}");
    let left = copies_on(&ph);
    assert!(left.is_empty(), "the copy stays on the phone: {left:?}");
}

/// (robustness M2) a cut cable during the pull: the next read (and the
/// next connect's sweep) removes the copy it left.
#[test]
fn an_unplug_during_the_rcs_read_leaves_no_copy_for_long() {
    let f = Arc::new(FakeServer::start());
    let mut p = rooted_with_bugle();
    p.stall_recv_at = Some((64 * 1024, 1500));
    let id = f.add_phone("RCSU", p);
    let ph = f.phone(id);
    let dev = device(f.addr, "RCSU", id);
    let pulled = {
        let (f, ph) = (f.clone(), ph.clone());
        std::thread::spawn(move || {
            let t = Instant::now();
            while t.elapsed() < Duration::from_secs(20) {
                if ph.lock().unwrap().stall_recv_at.is_none() {
                    f.unplug(id);
                    return true;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            false
        })
    };
    let r = within(Duration::from_secs(60), move || {
        rcs::read_google_messages(&dev, &Cancel::new()).map(|_| ())
    });
    assert!(pulled.join().unwrap(), "the cable was pulled");
    assert!(r.is_err());
    assert!(!copies_on(&ph).is_empty(), "(the cut left the copy)");
    // the phone again: its next connect's sweep removes it
    let id2 = f.add("RCSU", "device", ph.clone());
    let dev2 = device(f.addr, "RCSU", id2);
    buddy_device::files::sweep_tmp(&dev2, &Cancel::new()).unwrap();
    assert!(copies_on(&ph).is_empty(), "{:?}", copies_on(&ph));
    // and a leftover root still owns goes at the next read
    {
        let mut p = ph.lock().unwrap();
        p.files.insert(
            b"/data/local/tmp/axross-rcs-00112233445566ff".to_vec(),
            Node::dir(),
        );
        p.files.insert(
            b"/data/local/tmp/axross-rcs-00112233445566ff/db".to_vec(),
            Node::file(b"messages"),
        );
    }
    let again = within(Duration::from_secs(60), move || {
        rcs::read_google_messages(&dev2, &Cancel::new()).map(|_| ())
    });
    let _ = again;
    assert!(copies_on(&ph).is_empty(), "{:?}", copies_on(&ph));
}

fn sms(n: u64) -> Vec<RestoreSms> {
    (0..n)
        .map(|k| RestoreSms {
            address: "+15550001".into(),
            body: format!("message {k}"),
            date: 1_600_000_000_000 + k,
            date_sent: 0,
            folder: "inbox",
            read: true,
            seen: true,
        })
        .collect()
}

/// (correctness F2, robustness M3) the second chunk fails: the restore is
/// ended on the companion, and the error says what was written and that
/// the messaging app must be made the default again.
#[test]
fn a_restore_that_fails_midway_ends_and_says_what_was_written() {
    let f = FakeServer::start();
    let id = f.add_phone(
        "RS1",
        Phone::new("Pixel_8").with_companion(FakeCompanion::new()),
    );
    let dev = device(f.addr, "RS1", id);
    let items = sms(600);
    let mut chunks = 0;
    let r = export::restore(&dev, TRUST, &items, &Cancel::new(), &mut |s| {
        if let RestoreState::Writing { .. } = s {
            chunks += 1;
            // (the second chunk is refused by the phone)
            f.phone(id)
                .lock()
                .unwrap()
                .companion
                .as_mut()
                .unwrap()
                .restore_answer = "denied".into();
        }
    });
    let (written, ends) = {
        let ph = f.phone(id);
        let p = ph.lock().unwrap();
        let c = p.companion.as_ref().unwrap();
        (c.restored.len(), c.restore_ends)
    };
    assert_eq!((chunks, written), (1, 500));
    let e = r.expect_err("the second chunk failed");
    assert!(
        e.contains("500")
            && e.to_lowercase().contains("default")
            && e.starts_with("partly restored"),
        "{e:?}"
    );
    assert_eq!(ends, 1, "the restore was ended on the companion");
}

/// (robustness M3) a cancel while the phone still asks: the companion is
/// told (its question withdrawn), nothing was written.
#[test]
fn a_restore_cancelled_while_the_phone_asks_is_ended() {
    let f = FakeServer::start();
    let mut c = FakeCompanion::new();
    c.restore_answer = "never".into();
    let id = f.add_phone("RS2", Phone::new("Pixel_8").with_companion(c));
    let dev = device(f.addr, "RS2", id);
    let cancel = Cancel::new();
    let c2 = cancel.clone();
    let r = export::restore(&dev, TRUST, &sms(3), &cancel, &mut |s| {
        if s == RestoreState::Asking {
            c2.cancel();
        }
    });
    let e = r.unwrap_err();
    assert!(e.contains("nothing was written"), "{e}");
    let ph = f.phone(id);
    let p = ph.lock().unwrap();
    assert_eq!(p.companion.as_ref().unwrap().restore_ends, 1);
}

/// (correctness L6) the items' bounds are counted as the companion counts:
/// UTF-16 units.
#[test]
fn restore_bounds_are_utf16_units() {
    let emoji = "😀".repeat(60_000);
    let cut = export::utf16_prefix(&emoji, 100_000);
    assert_eq!(cut.encode_utf16().count(), 100_000);
    assert_eq!(cut.chars().count(), 50_000);
    // (never half a pair)
    assert_eq!(export::utf16_prefix("a😀", 2), "a");
}

// --- privacy mode with two phones (privacy M1, R6) ---

fn frame(ctx: &egui::Context, app: &mut App) -> Vec<String> {
    let raw = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1400.0, 1000.0),
        )),
        ..Default::default()
    };
    let mut out = ctx.run_ui(raw, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
    std::thread::sleep(Duration::from_millis(15));
    fn walk(s: &egui::Shape, out: &mut Vec<String>) {
        match s {
            egui::Shape::Text(t) => out.push(
                t.galley
                    .rows
                    .iter()
                    .map(|r| r.row.glyphs.iter().map(|g| g.chr).collect::<String>())
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
            _ => {}
        }
    }
    let mut v = Vec::new();
    for c in &out.shapes {
        walk(&c.shape, &mut v);
    }
    v
}

fn until(ctx: &egui::Context, app: &mut App, what: &str, done: impl Fn(&App) -> bool) {
    let t = Instant::now();
    while !done(app) {
        assert!(
            t.elapsed() < Duration::from_secs(60),
            "not within 60 s: {what}"
        );
        frame(ctx, app);
    }
}

fn companion(tag: &str) -> FakeCompanion {
    let mut c = FakeCompanion::new();
    let name = format!("Name{tag} Canaryfeld");
    let number = format!("+1555000{tag}");
    c.contacts = vec![
        json!({"id": 7, "lookup_key": "k7", "name": name, "starred": false,
        "has_photo": false, "numbers": [{"number": number, "normalized": number, "type": "mobile", "label": null}]}),
    ];
    c.threads = vec![
        json!({"id": 9, "date": 1_764_150_000_000u64, "message_count": 1, "unread_count": 1,
        "snippet": format!("CANARYsnippet{tag}"), "read": false, "has_attachment": false, "error": false, "archived": false,
        "recipients": [{"address": number, "contact_id": 7, "name": name}]}),
    ];
    c
}

#[test]
fn privacy_mode_is_one_switch_for_every_phone() {
    let base = buddy_fake::scratch::shared(format!("rev020-multi-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("pc")).unwrap();
    // SAFETY: set before any thread of this test reads them; the other
    // tests of this binary read none of them
    unsafe {
        std::env::set_var("BUDDY_STATE_DIR", base.join("state"));
        std::env::set_var("BUDDY_CONFIG_DIR", base.join("config"));
        std::env::set_var("BUDDY_CACHE_DIR", base.join("cache"));
    }
    let f = FakeServer::start();
    f.add_phone(
        "PHONEAAA1",
        Phone::new("Pixel_8").with_companion(companion("1111")),
    );
    f.add_phone(
        "PHONEBBB2",
        Phone::new("Pixel_9").with_companion(companion("2222")),
    );
    let ctx = egui::Context::default();
    let mut app = App::new(
        &ctx,
        Adb::new(Server::new(f.addr).unwrap()),
        base.join("pc"),
    );
    app.settings_file = base.join("settings.json");
    until(&ctx, &mut app, "two phones listed", |a| {
        a.devices.len() == 2
    });
    let mut keys: Vec<_> = app
        .devices
        .iter()
        .map(|e| axross_android_buddy::jobs::DeviceKey {
            serial: e.serial.clone(),
            transport_id: e.transport_id,
        })
        .collect();
    keys.sort_by(|a, b| a.serial.cmp(&b.serial));
    let (ka, kb) = (keys[0].clone(), keys[1].clone());
    let select = |ctx: &egui::Context, app: &mut App, k: &axross_android_buddy::jobs::DeviceKey| {
        app.selected = Some(k.clone());
        let k2 = k.clone();
        until(ctx, app, "the session", move |a| {
            a.sessions.get(&k2).is_some_and(|s| s.device.is_some())
        });
    };
    let open_messages = |app: &mut App, k: &axross_android_buddy::jobs::DeviceKey| {
        app.selected = Some(k.clone());
        let s = app.sessions.get_mut(k).unwrap();
        s.tab = Tab::Messages;
        s.messages.allow_unpinned = true;
        let dev = s.device.clone().unwrap();
        s.messages.start(&app.jobs, k, &dev);
    };
    select(&ctx, &mut app, &ka);
    open_messages(&mut app, &ka);
    until(&ctx, &mut app, "A's threads", |a| {
        let m = &a.sessions[&ka].messages;
        m.connected && !m.threads.is_empty()
    });
    // the user turns privacy mode on in A's Messages tab
    app.sessions.get_mut(&ka).unwrap().messages.privacy = true;
    for _ in 0..5 {
        frame(&ctx, &mut app);
    }
    assert!(app.settings.privacy, "the switch is the program's");
    // the user picks phone B
    select(&ctx, &mut app, &kb);
    open_messages(&mut app, &kb);
    until(&ctx, &mut app, "B's threads", |a| {
        let m = &a.sessions[&kb].messages;
        m.connected && !m.threads.is_empty()
    });
    let mut painted_b = Vec::new();
    for _ in 0..20 {
        painted_b.extend(frame(&ctx, &mut app));
    }
    let leaked: Vec<_> = painted_b
        .iter()
        .filter(|t| t.contains("CANARY") || t.contains("Canaryfeld") || t.contains("55500022"))
        .collect();
    assert!(
        leaked.is_empty(),
        "B painted with privacy mode on: {leaked:?}"
    );
    assert!(app.settings.privacy, "the saved setting stays on");
    assert!(app.sessions[&kb].messages.privacy && app.sessions[&ka].messages.privacy);
    // turned off on B: off for A too
    app.sessions.get_mut(&kb).unwrap().messages.privacy = false;
    frame(&ctx, &mut app);
    assert!(!app.settings.privacy && !app.sessions[&ka].messages.privacy);
    drop(app);
    let _ = std::fs::remove_dir_all(Path::new(&base));
}

/// (confirmation review I4) an MMS picture is decoded by its bytes'
/// signature: a GIF, WebP or HEIC part is said, never misread as JPEG.
#[test]
fn mms_pictures_by_their_signature() {
    use axross_android_buddy::messages::mms_picture_format;
    use image::ImageFormat;
    assert_eq!(
        mms_picture_format(&[0xff, 0xd8, 0xff, 0xe0], "image/jpeg"),
        Ok(ImageFormat::Jpeg)
    );
    assert_eq!(
        mms_picture_format(b"\x89PNG\r\n\x1a\n...", "image/jpeg"),
        Ok(ImageFormat::Png)
    );
    for (b, m) in [
        (&b"GIF89a"[..], "image/gif"),
        (&b"RIFF\0\0\0\0WEBP"[..], "image/webp"),
        (&b"\0\0\0\x18ftypheic"[..], "image/heic"),
    ] {
        let e = mms_picture_format(b, m).unwrap_err();
        assert!(e.contains(m), "{e}");
    }
}
