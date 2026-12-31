//! Messenger apps in the live view, as the user sees them (kittest, the
//! accessibility tree): a file dropped on the view is shared into the
//! chosen app (its own share screen opens on the phone), and a protected
//! (FLAG_SECURE) black picture is explained - never worked around.
#![cfg(unix)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeCompanion, FakeServer, Phone};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

type State = Option<App>;

#[derive(Debug)]
struct Dropped(std::path::PathBuf);

impl egui::DroppedFile for Dropped {
    fn path(&self) -> &std::path::Path {
        &self.0
    }
    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|e| e.to_string())
    }
}

fn harness(addr: std::net::SocketAddr) -> Harness<'static, State> {
    Harness::builder()
        .with_size([1300.0, 900.0])
        .allow_missing_glyphs()
        .build_ui_state(
            move |ui, app: &mut State| {
                let app = app.get_or_insert_with(|| {
                    App::with_settings(
                        ui.ctx(),
                        Adb::new(Server::new(addr).unwrap()),
                        std::env::temp_dir(),
                        Default::default(),
                    )
                });
                app.logic(ui.ctx());
                app.ui(ui);
            },
            None,
        )
}

fn until(
    h: &mut Harness<'_, State>,
    limit: Duration,
    what: &str,
    mut done: impl FnMut(&Harness<'_, State>) -> bool,
) {
    let t = Instant::now();
    while !done(h) {
        assert!(t.elapsed() < limit, "not within {limit:?}: {what}");
        h.step();
        std::thread::sleep(Duration::from_millis(15));
    }
}

/// The phone opened, the Screen tab streaming.
fn live(f: &FakeServer, c: FakeCompanion) -> (Harness<'static, State>, u64) {
    let id = f.add_phone("MSGUI1", Phone::new("Pixel_9").with_companion(c));
    let mut h = harness(f.addr);
    until(&mut h, Duration::from_secs(10), "opened", |h| {
        h.state().as_ref().is_some_and(|a| {
            a.sessions
                .values()
                .next()
                .is_some_and(|s| s.device.is_some())
        })
    });
    {
        let app = h.state_mut().as_mut().unwrap();
        let key = app.selected.clone().unwrap();
        let s = app.sessions.get_mut(&key).unwrap();
        s.tab = Tab::Screen;
        s.screen.allow_unpinned = true;
        let dev = s.device.clone().unwrap();
        s.screen.start(&app.jobs, &key, &dev);
    }
    until(&mut h, Duration::from_secs(10), "streaming", |h| {
        let a = h.state().as_ref().unwrap();
        a.sessions[a.selected.as_ref().unwrap()]
            .screen
            .has_picture()
    });
    (h, id)
}

/// A file dropped on the live view: "Share into WhatsApp" - pushed into the
/// phone's Download, its media-store URI shared with com.whatsapp as
/// image/jpeg (ACTION_SEND, read grant); the user picks the chat there.
#[test]
fn a_dropped_file_is_shared_into_the_chosen_app() {
    let f = FakeServer::start();
    let (mut h, id) = live(&f, FakeCompanion::new());
    let dir = buddy_fake::scratch::shared(format!("buddy-share-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("Urlaub am See.jpg");
    std::fs::write(&file, b"\xff\xd8\xff\xe0 a picture").unwrap();
    h.input_mut()
        .dropped_files
        .push(Arc::new(Dropped(file.clone())));
    h.step();
    h.step();
    until(&mut h, Duration::from_secs(5), "the share row", |h| {
        h.query_by_label("Share into WhatsApp").is_some()
    });
    // (as a screen reader presses it: the Screen page's side panel may
    // hold it below the test window's fold - 0.2.0)
    h.get_by_label("Share into WhatsApp").click_accesskit();
    let shared = |f: &FakeServer| {
        f.phone(id)
            .lock()
            .unwrap()
            .commands
            .iter()
            .find(|c| c.starts_with("am start") && c.contains("-a android.intent.action.SEND"))
            .cloned()
    };
    until(&mut h, Duration::from_secs(10), "the share intent", |_| {
        shared(&f).is_some()
    });
    let cmd = shared(&f).unwrap();
    assert!(cmd.contains("-t image/jpeg"), "{cmd}");
    assert!(cmd.contains("-p com.whatsapp"), "{cmd}");
    assert!(cmd.contains("--grant-read-uri-permission"), "{cmd}");
    assert!(
        cmd.contains("--eu android.intent.extra.STREAM content://media/external/file/"),
        "{cmd}"
    );
    // the file is in the phone's share folder, under a safe name
    let p = f.phone(id);
    let p = p.lock().unwrap();
    assert!(
        p.files.keys().any(|k| {
            let k = String::from_utf8_lossy(k);
            k.starts_with("/sdcard/Download/axross-share/") && k.ends_with("-UrlaubamSee.jpg")
        }),
        "not pushed"
    );
    drop(p);
    until(&mut h, Duration::from_secs(5), "said", |h| {
        let a = h.state().as_ref().unwrap();
        a.sessions[a.selected.as_ref().unwrap()]
            .screen
            .notice
            .as_ref()
            .is_some_and(|(t, _)| t.contains("pick the chat there"))
    });
    let _ = std::fs::remove_dir_all(&dir);
}

/// Signal with screen security on: the pictures are black. The view says
/// which app, why, and where the user can turn it off - and taps still go.
#[test]
fn a_protected_screen_is_explained() {
    let f = FakeServer::start();
    let (w, hgt) = (90u32, 160u32);
    let black = buddy_media::encode_jpeg(
        &buddy_media::Rgba {
            width: w,
            height: hgt,
            pixels: [0u8, 0, 0, 255].repeat((w * hgt) as usize),
        },
        80,
    )
    .unwrap();
    let c = FakeCompanion {
        frames: Arc::new(vec![black]),
        foreground: "org.thoughtcrime.securesms".into(),
        ..FakeCompanion::new()
    };
    let (mut h, _id) = live(&f, c);
    until(&mut h, Duration::from_secs(10), "the notice", |h| {
        h.query_all_by_label_contains("Screen security")
            .next()
            .is_some()
    });
    // (shown in the window, as found above; its words from the pane)
    let notice = {
        let a = h.state().as_ref().unwrap();
        a.sessions[a.selected.as_ref().unwrap()]
            .screen
            .secure
            .clone()
            .unwrap()
    };
    assert!(notice.contains("Signal"), "{notice}");
    assert!(
        notice.contains("Settings → Privacy → Screen security"),
        "{notice}"
    );
    assert!(notice.contains("never works around"), "{notice}");
    // taps still go while the picture is black
    {
        let a = h.state().as_ref().unwrap();
        a.sessions[a.selected.as_ref().unwrap()]
            .screen
            .send(axross_android_buddy::link::Cmd2::Tap(0.5, 0.5));
    }
    until(&mut h, Duration::from_secs(5), "the tap", |_| {
        f.phone(_id)
            .lock()
            .unwrap()
            .companion
            .as_ref()
            .unwrap()
            .inputs
            .iter()
            .any(|(m, _)| m == "input.tap")
    });
}

/// Telegram in front with a black picture: the notice names Telegram's
/// three causes with the exact menu path - the passcode lock's "Show App
/// Content in Task Switcher" (off makes every screen protected), channels
/// and groups with "Restrict saving content", and secret chats - and the
/// view still only explains: no capture is attempted another way.
#[test]
fn a_protected_telegram_screen_names_the_three_causes() {
    let f = FakeServer::start();
    let (w, hgt) = (90u32, 160u32);
    let black = buddy_media::encode_jpeg(
        &buddy_media::Rgba {
            width: w,
            height: hgt,
            pixels: [0u8, 0, 0, 255].repeat((w * hgt) as usize),
        },
        80,
    )
    .unwrap();
    let c = FakeCompanion {
        frames: Arc::new(vec![black]),
        foreground: "org.telegram.messenger".into(),
        ..FakeCompanion::new()
    };
    let (mut h, _id) = live(&f, c);
    until(&mut h, Duration::from_secs(10), "the notice", |h| {
        h.query_all_by_label_contains("Show App Content in Task Switcher")
            .next()
            .is_some()
    });
    let notice = {
        let a = h.state().as_ref().unwrap();
        a.sessions[a.selected.as_ref().unwrap()]
            .screen
            .secure
            .clone()
            .unwrap()
    };
    assert!(notice.contains("Telegram protects this screen"), "{notice}");
    assert!(
        notice.contains(
            "Settings → Privacy and Security → Passcode Lock → turn on \"Show App Content in Task Switcher\""
        ),
        "{notice}"
    );
    assert!(notice.contains("\"Restrict saving content\""), "{notice}");
    assert!(
        notice.contains("Secret chats are always protected"),
        "{notice}"
    );
    assert!(notice.contains("never works around"), "{notice}");
    assert!(!notice.contains("Screen security"), "{notice}");
}
