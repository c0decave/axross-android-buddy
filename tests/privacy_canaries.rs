//! Review 012 (privacy L1-L5): canaries planted in every input path, the
//! program run through the fakes at trace level, then every file written
//! under a private root (logs, settings, state/outbox, cache, TMPDIR, the
//! PC folder) grepped, file modes checked, the window's painted text read
//! with privacy mode on, and the phone looked at after the view stopped.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::link::Cmd2;
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeCompanion, FakeServer, Node, Phone};
use serde_json::json;

const SMS: &str = "CANARYsmsbodyA1";
const NAME: &str = "Quentavius Canaryfeld";
const NUMBER: &str = "+15550009876";
const NUMBER_DIGITS: &str = "5550009876";
const SENT: &str = "CANARYsentTEXTb2";
const CLIP: &str = "CANARYclipboardC3";
const NOTE_TITLE: &str = "CANARYnoteTitleD4";
const NOTE_TEXT: &str = "CANARYnoteTextE5";
const REPLY: &str = "CANARYreplyF6";
const TYPED: &str = "CANARYtypedG7";
const TYPED_UNI: &str = "CANARYumlautäH8";
const PHONE_DIR: &str = "/sdcard/Download/CANARY dir";
const SPACED_APK: &str = "CANARY bank statement secretapkI9.apk";
const FILE_BODY: &str = "CANARYfileBodyJ0";
const PC_FILE: &str = "CANARY pc fileK1.txt";
const MODEL: &str = "CANARYmodelL2";
const SERIAL: &str = "CANARYSERIALM3";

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
    painted(&out)
}

fn painted(out: &egui::FullOutput) -> Vec<String> {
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
            t.elapsed() < Duration::from_secs(30),
            "not within 30 s: {what}"
        );
        frame(ctx, app);
    }
}

fn walk_files(d: &Path, out: &mut Vec<PathBuf>) {
    if let Ok(rd) = std::fs::read_dir(d) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                out.push(p.clone());
                walk_files(&p, out);
            } else {
                out.push(p);
            }
        }
    }
}

#[test]
fn rev012_canaries_in_every_path() {
    let base = std::env::temp_dir().join(format!("rev012-priv-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let logs = base.join("logs");
    let pc = base.join("pc");
    let tmp = base.join("tmp");
    std::fs::create_dir_all(&pc).unwrap();
    std::fs::create_dir_all(&tmp).unwrap();
    std::fs::write(pc.join(PC_FILE), FILE_BODY).unwrap();
    // SAFETY: one test in this binary, set before any worker reads them
    unsafe {
        std::env::set_var("BUDDY_STATE_DIR", base.join("state"));
        std::env::set_var("BUDDY_CONFIG_DIR", base.join("config"));
        std::env::set_var("BUDDY_CACHE_DIR", base.join("cache"));
        std::env::set_var("TMPDIR", &tmp);
    }
    axross_android_buddy::logfile::init(axross_android_buddy::logfile::Options {
        level: log::LevelFilter::Trace,
        stderr: false,
        paths: false,
        dir: Some(logs.clone()),
    })
    .unwrap();

    let f = FakeServer::start();
    let mut c = FakeCompanion::new();
    c.phone_clip = Some(CLIP.into());
    c.contacts = vec![
        json!({"id": 7, "lookup_key": "k7", "name": NAME, "starred": false,
        "has_photo": false, "numbers": [{"number": NUMBER, "normalized": NUMBER, "type": "mobile", "label": null}]}),
    ];
    c.threads = vec![
        json!({"id": 9, "date": 1_764_150_000_000u64, "message_count": 1, "unread_count": 1,
        "snippet": SMS, "read": false, "has_attachment": false, "error": false, "archived": false,
        "recipients": [{"address": NUMBER, "contact_id": 7, "name": NAME}]}),
    ];
    c.messages = [(
        9u64,
        vec![json!({"kind": "sms", "id": 1, "thread_id": 9, "address": NUMBER,
            "date": 1_764_150_000_000u64, "date_sent": 0, "box": "inbox", "read": false, "seen": true,
            "status": "none", "body": SMS, "sub_id": 1, "locked": false, "error_code": 0})],
    )]
    .into_iter()
    .collect();
    c.post_note(&"a".repeat(32), "com.whatsapp", NOTE_TITLE, NOTE_TEXT, true);
    let mut phone = Phone::new(MODEL).with_companion(c);
    phone.files.insert(
        format!("{PHONE_DIR}/{SPACED_APK}").into_bytes(),
        Node::file(b"PK"),
    );
    phone.files.insert(
        format!("{PHONE_DIR}/CANARYphoneFileN4.txt").into_bytes(),
        Node::file(FILE_BODY.as_bytes()),
    );
    let id = f.add_phone(SERIAL, phone);

    let ctx = egui::Context::default();
    let mut app = App::new(&ctx, Adb::new(Server::new(f.addr).unwrap()), pc.clone());
    until(&ctx, &mut app, "opened", |a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    let key = app.selected.clone().unwrap();

    // messages: threads, contacts, a send
    {
        let s = app.sessions.get_mut(&key).unwrap();
        s.tab = Tab::Messages;
        s.messages.allow_unpinned = true;
        let dev = s.device.clone().unwrap();
        s.messages.start(&app.jobs, &key, &dev);
    }
    until(&ctx, &mut app, "threads", |a| {
        let m = &a.sessions[&key].messages;
        m.connected && !m.threads.is_empty()
    });
    {
        let m = &mut app.sessions.get_mut(&key).unwrap().messages;
        m.selected = Some(9);
        m.ask_send(vec![NUMBER.into()], SENT.into(), None);
        m.confirm_yes();
    }
    until(&ctx, &mut app, "sent", |a| {
        a.sessions[&key].messages.outbox.iter().any(|e| {
            matches!(
                e.summary(),
                buddy_messages::Summary::Sent | buddy_messages::Summary::Delivered
            )
        })
    });

    // files: list the canary folder, push a PC file, install a "spaced" APK
    // from the phone (refused: 2 bytes), save a screenshot
    {
        let s = app.sessions.get_mut(&key).unwrap();
        s.tab = Tab::Files;
        let dev = s.device.clone().unwrap();
        s.files
            .open_phone_folder(&app.jobs, &key, &dev, PHONE_DIR.as_bytes());
        s.files
            .push_paths(&app.jobs, &key, &dev, vec![pc.join(PC_FILE)]);
        axross_android_buddy::ops::install_apks(
            &app.jobs,
            key.clone(),
            dev.clone(),
            axross_android_buddy::ops::ApkSource::Phone {
                paths: vec![format!("{PHONE_DIR}/{SPACED_APK}").into_bytes()],
                from: None,
            },
            Default::default(),
        );
        axross_android_buddy::ops::screenshot_to(&app.jobs, key.clone(), dev.clone(), pc.clone());
    }
    for _ in 0..80 {
        frame(&ctx, &mut app);
    }

    // live view: clipboard both ways, mirror, reply, typing, recordings
    {
        let s = app.sessions.get_mut(&key).unwrap();
        s.tab = Tab::Screen;
        s.screen.allow_unpinned = true;
        let dev = s.device.clone().unwrap();
        s.screen.start(&app.jobs, &key, &dev);
    }
    until(&ctx, &mut app, "a picture", |a| {
        a.sessions[&key].screen.has_picture()
    });
    {
        let s = app.sessions.get_mut(&key).unwrap();
        s.screen.mirror = true;
        s.screen.send(Cmd2::Mirror(true));
        s.screen.send(Cmd2::ClipboardGet(pc.clone()));
        s.screen.send(Cmd2::NoteReply("a".repeat(32), REPLY.into()));
        s.screen.send(Cmd2::Text(TYPED.into()));
        s.screen.send(Cmd2::Text(TYPED_UNI.into()));
        s.screen.send(Cmd2::ClipboardSet(CLIP.into()));
        s.screen
            .send(Cmd2::StartRecording(pc.clone(), "rec".into()));
    }
    until(&ctx, &mut app, "the note mirrored", |a| {
        !a.sessions[&key].screen.notes.is_empty()
    });
    // privacy mode on (the Messages tab's switch, saved globally)
    app.sessions.get_mut(&key).unwrap().messages.privacy = true;
    app.settings.privacy = true;
    let mut shown_in_privacy = Vec::new();
    for _ in 0..40 {
        shown_in_privacy.extend(frame(&ctx, &mut app));
    }
    app.sessions[&key].screen.send(Cmd2::StopRecording);
    for _ in 0..40 {
        frame(&ctx, &mut app);
    }
    // a phone recording, then the view stopped before it ends
    app.sessions[&key]
        .screen
        .send(Cmd2::PhoneRecording(true, pc.clone()));
    for _ in 0..10 {
        frame(&ctx, &mut app);
    }
    app.sessions.get_mut(&key).unwrap().screen.stop();
    for _ in 0..80 {
        frame(&ctx, &mut app);
    }
    let left_on_phone: Vec<String> = f
        .phone(id)
        .lock()
        .unwrap()
        .files
        .keys()
        .map(|k| String::from_utf8_lossy(k).into_owned())
        .filter(|k| k.contains("buddy-rec-") || k.contains(".buddy-install-"))
        .collect();
    drop(app);
    f.close_streams(None);
    std::thread::sleep(Duration::from_millis(800));

    // ---- report -------------------------------------------------------
    let mut report = String::new();
    let mut files = Vec::new();
    walk_files(&base, &mut files);
    let canaries = [
        SMS,
        NAME,
        "Quentavius",
        NUMBER,
        NUMBER_DIGITS,
        SENT,
        CLIP,
        NOTE_TITLE,
        NOTE_TEXT,
        REPLY,
        TYPED,
        "CANARYumlaut",
        "secretapk",
        "bank statement",
        "statement",
        FILE_BODY,
        "pc fileK1",
        "CANARYphoneFile",
        MODEL,
        SERIAL,
        "CANARY",
    ];
    for p in &files {
        let md = std::fs::symlink_metadata(p).unwrap();
        let mode = md.permissions().mode() & 0o777;
        let rel = p.strip_prefix(&base).unwrap().display().to_string();
        let mut hits = Vec::new();
        if md.is_file() {
            let b = std::fs::read(p).unwrap_or_default();
            let t = String::from_utf8_lossy(&b);
            for c in canaries {
                if t.contains(c) {
                    hits.push(c);
                }
            }
        }
        report.push_str(&format!(
            "{} {:o} {} {}\n",
            if md.is_dir() { "D" } else { "F" },
            mode,
            rel,
            if hits.is_empty() {
                String::new()
            } else {
                format!("HITS {hits:?}")
            }
        ));
    }
    let log = std::fs::read_to_string(logs.join("buddy.log")).unwrap_or_default();
    report.push_str("\n--- log lines with canaries ---\n");
    for l in log.lines() {
        if canaries.iter().any(|c| l.contains(c)) {
            report.push_str(l);
            report.push('\n');
        }
    }
    report.push_str("\n--- log lines (warn+) ---\n");
    for l in log
        .lines()
        .filter(|l| l.contains(" WARN ") || l.contains(" ERROR"))
    {
        report.push_str(l);
        report.push('\n');
    }
    report.push_str("\n--- third-party log targets ---\n");
    let mut targets: Vec<String> = log
        .lines()
        .filter_map(|l| l.split_whitespace().nth(2).map(str::to_owned))
        .collect();
    targets.sort();
    targets.dedup();
    report.push_str(&targets.join("\n"));
    report.push_str("\n\n--- painted with privacy mode on (canaries) ---\n");
    let mut seen: Vec<&str> = Vec::new();
    for c in canaries {
        if shown_in_privacy.iter().any(|t| t.contains(c)) {
            seen.push(c);
        }
    }
    report.push_str(&format!("{seen:?}\n"));
    report.push_str(&format!(
        "\n--- left on the phone after the view stopped ---\n{left_on_phone:?}\n"
    ));
    if let Some(out) = std::env::var_os("REV012_OUT") {
        std::fs::write(&out, &report).unwrap();
    }
    eprintln!("{report}");
    // L1: no phone file name, message, number or typed text in the log
    // (at trace level even), the serial hashed
    let in_log: Vec<&str> = [
        SMS,
        NAME,
        NUMBER,
        SENT,
        CLIP,
        NOTE_TITLE,
        NOTE_TEXT,
        REPLY,
        TYPED,
        "CANARYumlaut",
        "secretapk",
        "bank statement",
        FILE_BODY,
        "pc fileK1",
        "CANARYphoneFile",
        SERIAL,
    ]
    .into_iter()
    .filter(|c| log.contains(c))
    .collect();
    // (file names at trace level only with --log-paths: this run has none)
    assert!(in_log.is_empty(), "in the log: {in_log:?}");
    // L2: privacy mode covers the notification mirror
    for c in [NOTE_TITLE, NOTE_TEXT, REPLY] {
        assert!(!seen.contains(&c), "painted with privacy mode on: {c}");
    }
    // L3: nothing of the view left on the phone
    assert!(
        left_on_phone.is_empty(),
        "left on the phone: {left_on_phone:?}"
    );
    // L4: a sent message's text and number are not kept on this computer
    // L5: pictures and recordings 0600, named without the serial
    for p in &files {
        let md = std::fs::symlink_metadata(p).unwrap();
        let rel = p.strip_prefix(&base).unwrap().display().to_string();
        if md.is_file() && rel.contains("outbox") && rel.ends_with(".json") {
            let t = std::fs::read_to_string(p).unwrap();
            assert!(
                !t.contains(SENT) && !t.contains(NUMBER) && !t.contains(NUMBER_DIGITS),
                "a sent message kept: {rel}"
            );
        }
        if rel.starts_with("pc/") && !rel.contains(PC_FILE) && md.is_file() {
            assert_eq!(
                md.permissions().mode() & 0o777,
                0o600,
                "{rel} is not the user's alone"
            );
        }
        assert!(!rel.contains(SERIAL), "the serial in a file name: {rel}");
    }
    let _ = std::fs::remove_dir_all(&base);
}
