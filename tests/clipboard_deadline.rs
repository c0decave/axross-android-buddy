//! The helper's deadline belongs to each call: it answers after hours of
//! silence, and live lasts (review clipboard-1, C1). The deadline is
//! shortened here, so this binary waits seconds, not minutes.
#![cfg(unix)]

use std::time::{Duration, Instant};

use axross_android_buddy::clipboard::phone::{self, PhoneCmd, PhoneEvent};
use axross_android_buddy::jobs::Jobs;
use buddy_adb::{Adb, Ctl, Server};
use buddy_fake::clipboard::{FakeContent, JAR};
use buddy_fake::{FakeServer, Phone};

const WITHIN: Duration = Duration::from_secs(3);

#[test]
fn the_helper_answers_long_after_its_deadline() {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("clip-deadline-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("h.jar"), JAR).unwrap();
    let pin: String = ring::digest::digest(&ring::digest::SHA256, JAR)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    // SAFETY: set before any thread of this binary reads them (one test)
    unsafe {
        std::env::set_var("BUDDY_CLIPBOARD_TEST_PIN", pin);
        std::env::set_var("BUDDY_CLIPBOARD_JAR", dir.join("h.jar"));
        std::env::set_var("BUDDY_CLIPBOARD_ANSWER_MS", WITHIN.as_millis().to_string());
    }
    let f = FakeServer::start();
    let id = f.add_phone("LONG1", Phone::new("Pixel_9"));
    f.phone(id)
        .lock()
        .unwrap()
        .clip
        .put(FakeContent::Text("one".into()));
    let adb = Adb::new(Server::new(f.addr).unwrap());
    let entry = adb
        .devices(&Ctl::timeout(Duration::from_secs(5)))
        .unwrap()
        .remove(0);
    let dev = buddy_device::Device::open(
        &adb,
        &entry.transport(),
        &Ctl::timeout(Duration::from_secs(5)),
    )
    .unwrap();
    let ctx = egui::Context::default();
    let (jobs, _events) = Jobs::new(&ctx);
    let h = phone::start(&jobs, dev, None);
    let wait = |what: &str| -> PhoneEvent {
        let t = Instant::now();
        loop {
            match h.events.recv_timeout(Duration::from_millis(50)) {
                Ok(PhoneEvent::Way(_)) => {}
                Ok(e) => return e,
                Err(_) => assert!(t.elapsed() < Duration::from_secs(20), "{what}"),
            }
        }
    };
    let read = |what: &str| {
        h.send(None, PhoneCmd::Read { reveal: None });
        match wait(what) {
            PhoneEvent::Read(r) => r.unwrap_or_else(|p| panic!("{what}: {}", p.text)),
            _ => panic!("{what}: another event"),
        }
    };
    read("first");
    h.send(None, PhoneCmd::Watch(true));
    assert!(matches!(wait("watch"), PhoneEvent::Watching(Ok(true))));
    std::thread::sleep(WITHIN + Duration::from_secs(1));
    f.phone(id)
        .lock()
        .unwrap()
        .clip
        .put(FakeContent::Text("two".into()));
    assert!(matches!(wait("told"), PhoneEvent::Changed(_)));
    std::thread::sleep(WITHIN + Duration::from_secs(1));
    read("long after");
    h.send(None, PhoneCmd::SetText("three".into(), false));
    assert!(matches!(wait("set"), PhoneEvent::Sent(Ok(_))));
    assert_eq!(f.phone(id).lock().unwrap().clip.starts, 1);
}
