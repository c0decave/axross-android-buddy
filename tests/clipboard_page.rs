//! The Clipboard page against the fakes (docs/CLIPBOARD.md): nothing is
//! read before the page is opened; both directions, both kinds; sensitive,
//! too big, broken; live without a loop, and live off means no request;
//! two phones; unplugged in the middle; an older companion.
#![cfg(unix)]

use std::sync::Once;
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::clipboard::Content;
use axross_android_buddy::clipboard::host::{Fake, HostContent};
use axross_android_buddy::jobs::DeviceKey;
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_fake::clipboard::{FakeContent, JAR};
use buddy_fake::{FakeCompanion, FakeServer, Phone};
use buddy_media::Rgba;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

fn init() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let dir = std::env::temp_dir().join(format!("clip-jar-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let jar = dir.join("h.jar");
        std::fs::write(&jar, JAR).unwrap();
        let pin: String = ring::digest::digest(&ring::digest::SHA256, JAR)
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        // SAFETY: set once, before any thread of this binary reads them
        unsafe {
            std::env::set_var("BUDDY_CLIPBOARD_TEST_PIN", pin);
            std::env::set_var("BUDDY_CLIPBOARD_JAR", &jar);
        }
    });
}

type State = Option<App>;

struct Gui {
    h: Harness<'static, State>,
    host: Fake,
}

impl Gui {
    fn new(f: &FakeServer) -> Gui {
        init();
        let host = Fake::default();
        let h_host = host.clone();
        let addr = f.addr;
        let h = Harness::builder()
            .with_size([1300.0, 900.0])
            .allow_missing_glyphs()
            .build_ui_state(
                move |ui, app: &mut State| {
                    let app = app.get_or_insert_with(|| {
                        let mut a = App::with_settings(
                            ui.ctx(),
                            Adb::new(Server::new(addr).unwrap()),
                            std::env::temp_dir(),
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
        Gui { h, host }
    }

    fn app(&mut self) -> &mut App {
        self.h.state_mut().as_mut().unwrap()
    }

    fn until(&mut self, what: &str, done: impl Fn(&App) -> bool) {
        let t = Instant::now();
        while !self.h.state().as_ref().is_some_and(&done) {
            assert!(
                t.elapsed() < Duration::from_secs(20),
                "not within 20 s: {what}"
            );
            self.step();
        }
    }

    fn step(&mut self) {
        self.h.step();
        std::thread::sleep(Duration::from_millis(15));
    }

    fn for_time(&mut self, d: Duration) {
        let t = Instant::now();
        while t.elapsed() < d {
            self.step();
        }
    }

    fn click(&mut self, label: &str) {
        self.h.get_by_label(label).click();
        self.h.step();
        self.h.step();
    }

    /// The phone `serial` selected and its Clipboard page opened and read.
    fn open(&mut self, serial: &str) -> DeviceKey {
        let s = serial.to_owned();
        self.until("listed", |a| {
            a.sessions.values().any(|x| x.entry.serial == s)
        });
        let key = self
            .app()
            .sessions
            .values()
            .find(|x| x.entry.serial == serial)
            .map(|x| x.key.clone())
            .unwrap();
        self.app().selected = Some(key.clone());
        let k = key.clone();
        self.until("opened", |a| a.sessions[&k].device.is_some());
        let k = key.clone();
        let a = self.app();
        a.selected = Some(k.clone());
        let s = a.sessions.get_mut(&k).unwrap();
        s.screen.allow_unpinned = true;
        s.tab = Tab::Clipboard;
        let k = key.clone();
        self.until("the phone's clipboard read", |a| {
            a.sessions[&k].clip.phone.is_some()
        });
        self.until("this computer's read", |a| a.clip.computer.is_some());
        key
    }

    fn phone_content(&mut self, key: &DeviceKey) -> Option<Content> {
        self.app().sessions[key]
            .clip
            .phone
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .map(|c| c.content.clone())
    }
}

fn phone(companion: bool) -> Phone {
    let p = Phone::new("Pixel_9");
    if companion {
        let mut c = FakeCompanion::new();
        c.clip_image = true;
        p.with_companion(c)
    } else {
        p
    }
}

fn png(w: u32, h: u32, shade: u8) -> Vec<u8> {
    axross_android_buddy::clipboard::picture_of(rgba(w, h, shade))
        .unwrap()
        .bytes
        .to_vec()
}

fn rgba(w: u32, h: u32, shade: u8) -> Rgba {
    Rgba {
        width: w,
        height: h,
        pixels: (0..w * h).flat_map(|_| [shade, 40, 90, 255]).collect(),
    }
}

fn set_phone(f: &FakeServer, id: u64, content: FakeContent) {
    f.phone(id).lock().unwrap().clip.put(content);
}

fn gets(f: &FakeServer, id: u64) -> u32 {
    f.phone(id).lock().unwrap().clip.gets
}

#[test]
fn nothing_is_read_before_the_page_is_opened_and_then_both_are() {
    let f = FakeServer::start();
    let id = f.add_phone("CLIP1", phone(false));
    set_phone(&f, id, FakeContent::Text("from the phone".into()));
    let mut g = Gui::new(&f);
    g.until("opened", |a| {
        a.sessions.values().any(|x| x.device.is_some())
    });
    g.for_time(Duration::from_millis(500));
    assert_eq!(f.phone(id).lock().unwrap().clip.starts, 0);
    assert_eq!(g.host.state().reads, 0);
    g.host.state().content = HostContent::Text("on the computer".into());
    let key = g.open("CLIP1");
    assert_eq!(g.phone_content(&key), Some(Content::text("from the phone")));
    // live off: no request without a click
    let n = gets(&f, id);
    let r = g.host.state().reads;
    set_phone(&f, id, FakeContent::Text("changed".into()));
    g.host.state().content = HostContent::Text("changed here".into());
    g.for_time(Duration::from_millis(1800));
    assert_eq!(gets(&f, id), n);
    assert_eq!(g.host.state().reads, r);
    assert_eq!(f.phone(id).lock().unwrap().clip.sets.len(), 0);
}

#[test]
fn text_and_a_picture_both_ways_without_a_companion() {
    let f = FakeServer::start();
    let id = f.add_phone("CLIP2", phone(false));
    set_phone(&f, id, FakeContent::Text("phone text".into()));
    let mut g = Gui::new(&f);
    let key = g.open("CLIP2");
    g.click("Copy to this computer");
    g.until("on the computer", |a| {
        a.clip.notice.as_ref().is_some_and(|n| !n.1)
    });
    assert!(g.host.state().content == HostContent::Text("phone text".into()));
    // and back
    g.host.state().content = HostContent::Text("computer text".into());
    g.click("Refresh ");
    g.until("read", |a| {
        a.clip.computer.as_ref().is_some_and(|c| {
            c.as_ref()
                .is_ok_and(|c| c.content == Content::text("computer text"))
        })
    });
    g.click("Copy to the phone");
    g.until("set", |_| !f.phone(id).lock().unwrap().clip.sets.is_empty());
    assert_eq!(
        f.phone(id).lock().unwrap().clip.sets[0],
        ("computer text".to_owned(), false)
    );
    // a picture from the phone
    set_phone(
        &f,
        id,
        FakeContent::Image("image/png".into(), png(30, 20, 7)),
    );
    g.click("Refresh");
    let k = key.clone();
    g.until("the picture", |a| {
        a.sessions[&k]
            .clip
            .phone
            .as_ref()
            .is_some_and(|r| matches!(r, Ok(c) if matches!(c.content, Content::Image(_))))
    });
    g.click("Copy to this computer");
    g.until("on the computer", |a| {
        a.clip
            .computer
            .as_ref()
            .is_some_and(|c| matches!(c, Ok(c) if matches!(c.content, Content::Image(_))))
    });
    assert!(g.host.state().content == HostContent::Image(rgba(30, 20, 7)));
}

#[test]
fn a_picture_to_the_phone_goes_through_the_companion_or_says_why_not() {
    let f = FakeServer::start();
    let id = f.add_phone("CLIP3", phone(true));
    let mut g = Gui::new(&f);
    g.host.state().content = HostContent::Image(rgba(40, 10, 9));
    let key = g.open("CLIP3");
    g.click("Copy to the phone");
    g.until("the phone has it", |_| {
        matches!(
            f.phone(id).lock().unwrap().clip.content,
            FakeContent::Image(..)
        )
    });
    let k = key.clone();
    g.until("said", |a| {
        a.sessions[&k].clip.notice.as_ref().is_some_and(|n| !n.1)
    });
    // without the companion: a sentence with the button that helps
    let id2 = f.add_phone("CLIP3B", phone(false));
    let k2 = g.open("CLIP3B");
    g.click("Copy to the phone");
    let k = k2.clone();
    g.until("refused", |a| {
        a.sessions[&k]
            .clip
            .notice
            .as_ref()
            .is_some_and(|n| n.1 && n.0.fix.is_some())
    });
    assert!(matches!(
        f.phone(id2).lock().unwrap().clip.content,
        FakeContent::None
    ));
    g.h.get_by_label("Go to the Companion page");
}

#[test]
fn sensitive_is_not_fetched_until_show_anyway_and_is_not_kept() {
    let f = FakeServer::start();
    let id = f.add_phone("CLIP4", phone(false));
    set_phone(&f, id, FakeContent::Text("hunter2".into()));
    f.phone(id).lock().unwrap().clip.sensitive = true;
    let mut g = Gui::new(&f);
    let key = g.open("CLIP4");
    assert_eq!(g.phone_content(&key), Some(Content::Sensitive));
    assert!(g.app().clip.history.items.is_empty());
    g.click("Show anyway");
    let k = key.clone();
    g.until("shown", |a| {
        a.sessions[&k]
            .clip
            .phone
            .as_ref()
            .is_some_and(|r| matches!(r, Ok(c) if c.revealed))
    });
    assert_eq!(g.phone_content(&key), Some(Content::text("hunter2")));
    assert!(g.app().clip.history.items.is_empty());
    g.click("Copy to this computer");
    g.until("copied", |a| a.clip.notice.is_some());
    assert_eq!(g.host.state().secret_sets, 1);
}

#[test]
fn too_big_broken_and_hostile_are_one_sentence() {
    let f = FakeServer::start();
    let id = f.add_phone("CLIP5", phone(false));
    set_phone(&f, id, FakeContent::TooBig("image"));
    let mut g = Gui::new(&f);
    let key = g.open("CLIP5");
    assert!(matches!(g.phone_content(&key), Some(Content::Refused(w)) if w.contains("20 MB")));
    let mut broken = png(30, 30, 1);
    broken.truncate(45);
    set_phone(&f, id, FakeContent::Image("image/png".into(), broken));
    g.click("Refresh");
    g.until("broken said", |a| {
        a.sessions[&key]
            .clip
            .phone
            .as_ref()
            .is_some_and(|r| matches!(r, Ok(c) if matches!(&c.content, Content::Refused(w) if w.contains("broken"))))
    });
    f.phone(id).lock().unwrap().clip.hostile = true;
    g.click("Refresh");
    g.until("refused", |a| {
        a.sessions[&key]
            .clip
            .phone
            .as_ref()
            .is_some_and(Result::is_err)
    });
}

#[test]
fn live_copies_without_a_loop_and_ends_with_the_phone() {
    let f = FakeServer::start();
    let id = f.add_phone("CLIP6", phone(false));
    set_phone(&f, id, FakeContent::Text("old".into()));
    let mut g = Gui::new(&f);
    g.host.state().content = HostContent::Text("mine".into());
    let key = g.open("CLIP6");
    g.click("Show new phone clips by themselves");
    let k = key.clone();
    g.until("watching", |a| a.sessions[&k].clip.watching);
    g.click("… and copy them to this computer");
    g.click("Send new computer clips to the phone");
    g.for_time(Duration::from_millis(1500));
    // (what was there before is not new)
    assert_eq!(f.phone(id).lock().unwrap().clip.sets.len(), 0);
    assert_eq!(g.host.state().sets, 0);
    set_phone(&f, id, FakeContent::Text("from phone".into()));
    g.until("copied here", |_| true);
    let host = g.host.clone();
    g.until("copied here", move |_| {
        host.state().content == HostContent::Text("from phone".into())
    });
    g.for_time(Duration::from_millis(2500));
    assert_eq!(f.phone(id).lock().unwrap().clip.sets.len(), 0, "sent back");
    assert_eq!(g.host.state().sets, 1);
    // the computer's own new clip goes to the phone, once, and not back
    g.host.state().content = HostContent::Text("typed here".into());
    g.until("sent", |_| f.phone(id).lock().unwrap().clip.sets.len() == 1);
    g.for_time(Duration::from_millis(2500));
    assert_eq!(f.phone(id).lock().unwrap().clip.sets.len(), 1);
    assert_eq!(g.host.state().sets, 1, "copied back");
    // unplugged: live off, the helper gone
    f.unplug(id);
    let k = key.clone();
    g.until("stopped", |a| {
        a.sessions
            .get(&k)
            .is_none_or(|s| !s.clip.live && !s.clip.live_send && !s.clip.active())
    });
}

#[test]
fn one_phones_clip_is_not_sent_on_to_another() {
    let f = FakeServer::start();
    let a = f.add_phone("CLIPA", phone(false));
    let b = f.add_phone("CLIPB", phone(false));
    let mut g = Gui::new(&f);
    let ka = g.open("CLIPA");
    g.click("Show new phone clips by themselves");
    g.until("watching", |x| x.sessions[&ka].clip.watching);
    g.click("… and copy them to this computer");
    let kb = g.open("CLIPB");
    g.click("Send new computer clips to the phone");
    let _ = kb;
    g.for_time(Duration::from_millis(1500));
    set_phone(&f, a, FakeContent::Text("A's secret".into()));
    let host = g.host.clone();
    g.until("copied here", move |_| {
        host.state().content == HostContent::Text("A's secret".into())
    });
    g.for_time(Duration::from_millis(2500));
    assert!(f.phone(b).lock().unwrap().clip.sets.is_empty());
}

#[test]
fn the_screen_pages_buttons_use_the_helper_without_a_companion_session() {
    let f = FakeServer::start();
    let id = f.add_phone("CLIP7", phone(false));
    set_phone(&f, id, FakeContent::Text("for the computer".into()));
    let mut g = Gui::new(&f);
    g.until("opened", |a| {
        a.sessions.values().any(|x| x.device.is_some())
    });
    let key = g.app().selected.clone().unwrap();
    let s = g.app().sessions.get_mut(&key).unwrap();
    s.screen.clip_want = Some(axross_android_buddy::ui::clipboard::Want::Get);
    let host = g.host.clone();
    g.until("copied", move |_| {
        host.state().content == HostContent::Text("for the computer".into())
    });
    let k = key.clone();
    g.until("said there", |a| a.sessions[&k].screen.notice.is_some());
    let s = g.app().sessions.get_mut(&key).unwrap();
    s.screen.clip_want = Some(axross_android_buddy::ui::clipboard::Want::Set(
        "typed".into(),
    ));
    g.until("set", |_| !f.phone(id).lock().unwrap().clip.sets.is_empty());
}

#[test]
fn a_helper_that_cannot_run_falls_back_to_the_companion() {
    let f = FakeServer::start();
    let id = f.add_phone("CLIP8", phone(true));
    {
        let p = f.phone(id);
        let mut p = p.lock().unwrap();
        p.clip.refuses = Some("clipboard SecurityException".into());
        p.companion.as_mut().unwrap().phone_clip = Some("by the companion".into());
    }
    let mut g = Gui::new(&f);
    let key = g.open("CLIP8");
    assert_eq!(
        g.phone_content(&key),
        Some(Content::text("by the companion"))
    );
    // live needs the helper, and says so
    g.click("Show new phone clips by themselves");
    let k = key.clone();
    g.until("said", |a| {
        !a.sessions[&k].clip.live && a.sessions[&k].clip.notice.is_some()
    });
}
