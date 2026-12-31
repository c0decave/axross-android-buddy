//! The tester's way (the steps of the report): a debug companion beside the
//! installed release one, found by `BUDDY_COMPANION_DEBUG`; the release one
//! is not touched. A program of its own: the variables are the process's.
#![cfg(unix)]

use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::clipboard::host::{Fake, HostContent};
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_fake::clipboard::{FakeContent, JAR};
use buddy_fake::{FakeCompanion, FakeServer, Node, Phone};
use buddy_media::Rgba;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

const DEBUG_APK: &[u8] = b"/data/app/~~t==/io.github.c0decave.axross.companion.debug-d==/base.apk";

#[test]
fn a_picture_goes_through_the_debug_companion_beside_the_release_one() {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("clip-tryout-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let jar = dir.join("h.jar");
    std::fs::write(&jar, JAR).unwrap();
    let pin: String = ring::digest::digest(&ring::digest::SHA256, JAR)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    // SAFETY: the only test of this program; no other thread runs yet
    unsafe {
        std::env::set_var("BUDDY_CLIPBOARD_JAR", &jar);
        std::env::set_var("BUDDY_CLIPBOARD_TEST_PIN", pin);
        std::env::set_var("BUDDY_COMPANION_UNPINNED", "1");
        std::env::set_var("BUDDY_COMPANION_DEBUG", "1");
    }

    let f = FakeServer::start();
    let mut companion = FakeCompanion::new();
    companion.clip_image = true;
    // (the release companion, installed, and the debug one beside it)
    let mut phone = Phone::new("Pixel_9").with_companion(companion);
    let mut debug = phone.packages.last().unwrap().clone();
    debug.name = "io.github.c0decave.axross.companion.debug".into();
    debug.path = String::from_utf8_lossy(DEBUG_APK).into_owned();
    debug.uid += 1;
    phone.packages.push(debug);
    phone.files.insert(
        DEBUG_APK.to_vec(),
        Node::file(b"the debug build".as_slice()),
    );
    for d in [&DEBUG_APK[..DEBUG_APK.len() - 9], b"/data/app/~~t=="] {
        phone.files.insert(d.to_vec(), Node::dir());
    }
    let id = f.add_phone("TRY1", phone);

    let host = Fake::default();
    host.state().content = HostContent::Image(Rgba {
        width: 3,
        height: 2,
        pixels: vec![9; 24],
    });
    let h_host = host.clone();
    let folder = dir.join("pc");
    std::fs::create_dir_all(&folder).unwrap();
    let addr = f.addr;
    let mut h = Harness::builder()
        .with_size([1300.0, 2000.0])
        .allow_missing_glyphs()
        .build_ui_state(
            move |ui, app: &mut Option<App>| {
                let app = app.get_or_insert_with(|| {
                    let mut a = App::with_settings(
                        ui.ctx(),
                        Adb::new(Server::new(addr).unwrap()),
                        folder.clone(),
                        Default::default(),
                    );
                    a.clip.provider = Some(Box::new(h_host.clone()));
                    a
                });
                app.logic(ui.ctx());
                app.ui(ui);
            },
            None,
        );
    let until = |h: &mut Harness<'_, Option<App>>, what: &str, done: &dyn Fn(&App) -> bool| {
        let t = Instant::now();
        while !h.state().as_ref().is_some_and(done) {
            assert!(
                t.elapsed() < Duration::from_secs(20),
                "not within 20 s: {what}"
            );
            h.step();
            std::thread::sleep(Duration::from_millis(15));
        }
    };
    until(&mut h, "opened", &|a| {
        a.sessions.values().any(|s| s.device.is_some())
    });
    let key = h.state().as_ref().unwrap().selected.clone().unwrap();
    // (as the window makes it: nothing is set by hand but the tab)
    h.state_mut()
        .as_mut()
        .unwrap()
        .sessions
        .get_mut(&key)
        .unwrap()
        .tab = Tab::Clipboard;
    until(&mut h, "read", &|a| {
        a.clip.computer.is_some() && a.sessions[&key].clip.phone.is_some()
    });
    h.get_by_label("Copy to the phone").click();
    until(&mut h, "the phone has it", &|_| {
        matches!(
            f.phone(id).lock().unwrap().clip.content,
            FakeContent::Image(..)
        )
    });
    let commands = f.phone(id).lock().unwrap().commands.clone();
    let asked: Vec<&String> = commands
        .iter()
        .filter(|c| c.contains("CompanionService"))
        .collect();
    assert!(!asked.is_empty(), "{commands:?}");
    assert!(
        asked.iter().all(|c| c.contains("axross.companion.debug/")),
        "the release companion was started: {asked:?}"
    );
}
