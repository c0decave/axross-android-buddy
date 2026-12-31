//! The log file never holds what is private: planted texts - an SMS body,
//! a contact's name, phone numbers, a sent message, the phone's clipboard,
//! a notification's title and text, a quick reply, typed text, a file's
//! name and contents on both sides - go through the program at trace level
//! (the most it logs), and none of them is in the file after. The file is
//! the user's alone (0600).
#![cfg(unix)]

use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::link::Cmd2;
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeCompanion, FakeServer, Node, Phone};
use serde_json::json;

const SMS: &str = "PLANTEDsmsbodyQX7";
const NAME: &str = "Zebulon Quixotefeld";
const NUMBER: &str = "+15550001234";
const NUMBER_DIGITS: &str = "5550001234";
const SENT: &str = "PLANTEDsentTEXTk2";
const CLIP: &str = "PLANTEDclipboard9z";
const NOTE_TITLE: &str = "PLANTEDnoteTitleR4";
const NOTE_TEXT: &str = "PLANTEDnoteTextW8";
const REPLY: &str = "PLANTEDreplyM3";
const TYPED: &str = "PLANTEDtypedJ6";
const FILE_NAME: &str = "PLANTEDfileNameV1.txt";
const FILE_BODY: &str = "PLANTEDfileBodyB5";
const PC_FILE: &str = "PLANTEDpcFileT0.txt";
const EDITED: &str = "PLANTEDeditedTextE2";
const NEW_NAME: &str = "PLANTEDnewFileN7.txt";
const NEW_BODY: &str = "PLANTEDnewBodyQ1";

fn frame(ctx: &egui::Context, app: &mut App) {
    let raw = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 800.0),
        )),
        ..Default::default()
    };
    let mut out = ctx.run_ui(raw, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
    std::thread::sleep(Duration::from_millis(15));
}

fn until(ctx: &egui::Context, app: &mut App, what: &str, done: impl Fn(&App) -> bool) {
    let t = Instant::now();
    while !done(app) {
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "not within 20 s: {what}"
        );
        frame(ctx, app);
    }
}

#[test]
fn the_log_file_holds_no_private_text() {
    let base = buddy_fake::scratch::shared(format!("buddy-log-privacy-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let logs = base.join("logs");
    let pc = base.join("pc");
    std::fs::create_dir_all(&pc).unwrap();
    std::fs::write(pc.join(PC_FILE), FILE_BODY).unwrap();
    // SAFETY: set before any worker of this binary reads them (one test)
    unsafe {
        std::env::set_var("BUDDY_STATE_DIR", base.join("state"));
        std::env::set_var("BUDDY_CONFIG_DIR", base.join("config"));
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
    let mut phone = Phone::new("Pixel_9").with_companion(c);
    phone.files.insert(
        format!("/sdcard/Download/{FILE_NAME}").into_bytes(),
        Node::file(FILE_BODY.as_bytes()),
    );
    let id = f.add_phone("PRIV1", phone);

    let ctx = egui::Context::default();
    let mut app = App::new(&ctx, Adb::new(Server::new(f.addr).unwrap()), pc.clone());
    until(&ctx, &mut app, "opened", |a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    let key = app.selected.clone().unwrap();

    // messages: the threads, one read, a send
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
        m.view = axross_android_buddy::ui::messages::View::Contacts;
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

    // files: both sides listed, a file each way
    {
        let s = app.sessions.get_mut(&key).unwrap();
        s.tab = Tab::Files;
        let dev = s.device.clone().unwrap();
        s.files
            .open_phone_folder(&app.jobs, &key, &dev, b"/sdcard/Download");
        s.files
            .push_paths(&app.jobs, &key, &dev, vec![pc.join(PC_FILE)]);
    }
    for _ in 0..60 {
        frame(&ctx, &mut app);
    }

    // the file editor (0.3.0): the file opened, edited, saved; a new file
    {
        let s = app.sessions.get_mut(&key).unwrap();
        let dev = s.device.clone().unwrap();
        s.files.open_editor(
            &app.jobs,
            &key,
            &dev,
            format!("/sdcard/Download/{FILE_NAME}").into_bytes(),
        );
        axross_android_buddy::fileedit::create(
            &app.jobs,
            key.clone(),
            dev,
            b"/sdcard/Download".to_vec(),
            NEW_NAME.as_bytes().to_vec(),
            NEW_BODY.as_bytes().to_vec(),
            buddy_device::edit::How::Shell,
            true,
            buddy_adb::Cancel::new(),
        );
    }
    until(&ctx, &mut app, "the file in the editor", |a| {
        a.sessions[&key]
            .files
            .editors
            .first()
            .is_some_and(|e| e.ready())
    });
    {
        let jobs = app.jobs.clone();
        let s = app.sessions.get_mut(&key).unwrap();
        let dev = s.device.clone().unwrap();
        let e = &mut s.files.editors[0];
        e.insert = true;
        e.paste_bytes(EDITED.as_bytes());
        e.save_file(&jobs, &key, &dev);
    }
    until(&ctx, &mut app, "saved", |a| {
        a.sessions[&key]
            .files
            .editors
            .first()
            .is_some_and(|e| !e.dirty() && !e.saving())
    });
    let saved = matches!(
        f.phone(id).lock().unwrap().files.get(format!("/sdcard/Download/{FILE_NAME}").as_bytes()),
        Some(Node::File { data, .. }) if data.windows(EDITED.len()).any(|w| w == EDITED.as_bytes())
    );
    for _ in 0..30 {
        frame(&ctx, &mut app);
    }

    // the live view: the clipboard, the notification mirror, a reply, typing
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
        s.screen.send(Cmd2::ClipboardSet(CLIP.into()));
    }
    until(&ctx, &mut app, "the note mirrored", |a| {
        !a.sessions[&key].screen.notes.is_empty()
    });
    for _ in 0..60 {
        frame(&ctx, &mut app);
    }
    let replied = !f
        .phone(id)
        .lock()
        .unwrap()
        .companion
        .as_ref()
        .unwrap()
        .replies
        .is_empty();
    app.sessions.get_mut(&key).unwrap().screen.stop();
    for _ in 0..20 {
        frame(&ctx, &mut app);
    }
    drop(app);
    f.close_streams(None);

    // the writer is a thread of its own: wait for the last lines
    let file = logs.join(axross_android_buddy::logfile::FILE_NAME);
    let t = Instant::now();
    let text = loop {
        let t2 = std::fs::read_to_string(&file).unwrap_or_default();
        if t2.contains("live view: streaming through the companion")
            && t2.contains("messages: connected to the companion")
        {
            break t2;
        }
        assert!(
            t.elapsed() < Duration::from_secs(10),
            "the log lacks what it should say:\n{t2}"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(
        replied,
        "the quick reply never reached the phone: the test did not run its path"
    );
    assert!(saved, "the editor's save never reached the phone");
    for secret in [
        SMS,
        NAME,
        "Zebulon",
        NUMBER,
        NUMBER_DIGITS,
        SENT,
        CLIP,
        NOTE_TITLE,
        NOTE_TEXT,
        REPLY,
        TYPED,
        FILE_NAME,
        FILE_BODY,
        PC_FILE,
        EDITED,
        NEW_NAME,
        NEW_BODY,
        "PRIV1",
        "PLANTED",
    ] {
        assert!(
            !text.contains(secret),
            "{secret:?} is in the log file:\n{}",
            text.lines()
                .filter(|l| l.contains(secret))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }
    // trace level: the jobs are there (the log did run at its most)
    assert!(text.contains("TRACE"), "{text}");
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "the log file's mode");
    let _ = std::fs::remove_dir_all(&base);
}
