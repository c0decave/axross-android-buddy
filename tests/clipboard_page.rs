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
use egui_kittest::kittest::{NodeT, Queryable};

/// In the build's folder, not the system's temporary one.
fn scratch() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
}

fn init() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let dir = scratch().join(format!("clip-jar-{}", std::process::id()));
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

struct Gui {
    h: Harness<'static, State>,
    host: Fake,
    folder: std::path::PathBuf,
}

impl Drop for Gui {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

impl Gui {
    fn new(f: &FakeServer) -> Gui {
        init();
        let host = Fake::default();
        let h_host = host.clone();
        let folder = scratch().join(format!("clip-pc-{}-{}", std::process::id(), f.addr.port()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let h_folder = folder.clone();
        let addr = f.addr;
        let h = Harness::builder()
            .with_size([1300.0, 2000.0])
            .allow_missing_glyphs()
            .build_ui_state(
                move |ui, app: &mut State| {
                    let app = app.get_or_insert_with(|| {
                        let mut a = App::with_settings(
                            ui.ctx(),
                            Adb::new(Server::new(addr).unwrap()),
                            h_folder.clone(),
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
        Gui { h, host, folder }
    }

    /// Whether any node of the window says `text`, as a label or a value.
    fn says(&self, text: &str) -> bool {
        self.h.root().children_recursive().any(|n| {
            let a = n.accesskit_node();
            a.label().is_some_and(|l| l.contains(text))
                || a.value().is_some_and(|v| v.contains(text))
        })
    }

    fn set_live(&mut self, key: &DeviceKey) {
        self.click("Show new phone clips by themselves");
        let k = key.clone();
        self.until("watching", |a| a.sessions[&k].clip.watching);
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
fn sensitive_is_not_fetched_until_show_anyway_and_is_listed_masked() {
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
    assert!(g.app().clip.secrets.has(Content::text("hunter2").key()));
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

/// The user's report: the live view without the companion, and the two
/// buttons under it work.
#[test]
fn the_screen_pages_buttons_work_with_through_the_companion_off() {
    let f = FakeServer::start();
    let id = f.add_phone("CLIP7", phone(false));
    set_phone(&f, id, FakeContent::Text("for the computer".into()));
    let mut g = Gui::new(&f);
    g.until("opened", |a| {
        a.sessions.values().any(|x| x.device.is_some())
    });
    let key = g.app().selected.clone().unwrap();
    {
        let a = g.app();
        let s = a.sessions.get_mut(&key).unwrap();
        s.tab = Tab::Screen;
        s.screen.use_companion = false;
        let dev = s.device.clone().unwrap();
        s.screen.start(&a.jobs, &key, &dev);
    }
    let k = key.clone();
    g.until("the live view", |a| a.sessions[&k].screen.link.is_some());
    g.for_time(Duration::from_millis(300));
    g.click("Phone clipboard → here");
    let host = g.host.clone();
    g.until("copied", move |_| {
        host.state().content == HostContent::Text("for the computer".into())
    });
    let k = key.clone();
    g.until("said there", |a| {
        a.sessions[&k]
            .screen
            .notice
            .as_ref()
            .is_some_and(|n| !n.1 && n.0.contains("copied to this computer"))
    });
    // a computer clipboard that fails is not "copied"
    g.host.state().broken = true;
    g.click("Phone clipboard → here");
    let k = key.clone();
    g.until("the failure said", |a| {
        a.sessions[&k]
            .screen
            .notice
            .as_ref()
            .is_some_and(|n| n.1 && n.0.contains("not copied"))
    });
    g.click("Clipboard page");
    let k = key.clone();
    g.until("the page", |a| a.sessions[&k].tab == Tab::Clipboard);
}

#[test]
fn a_secret_stays_a_secret_on_every_way() {
    let f = FakeServer::start();
    let id = f.add_phone("CLIPS1", phone(false));
    set_phone(&f, id, FakeContent::Text("hunter2".into()));
    f.phone(id).lock().unwrap().clip.sensitive = true;
    let mut g = Gui::new(&f);
    let key = g.open("CLIPS1");
    g.click("Show anyway");
    let k = key.clone();
    g.until("shown", |a| {
        a.sessions[&k]
            .clip
            .phone
            .as_ref()
            .is_some_and(|r| matches!(r, Ok(c) if c.revealed))
    });
    g.click("Copy to this computer");
    g.until("read back", |a| {
        a.clip
            .computer
            .as_ref()
            .is_some_and(|c| c.as_ref().is_ok_and(|c| c.secret))
    });
    assert_eq!(g.host.state().secret_sets, 1);
    // the phone's half gone to another clip: the word is nowhere
    set_phone(&f, id, FakeContent::Text("other".into()));
    g.click("Refresh");
    g.for_time(Duration::from_millis(800));
    assert!(g.says("Sensitive clip"), "listed, masked");
    assert!(!g.says("hunter2"), "shown unasked");
    // sent back: marked
    g.click("Copy to the phone");
    g.until("set", |_| !f.phone(id).lock().unwrap().clip.sets.is_empty());
    assert_eq!(
        f.phone(id).lock().unwrap().clip.sets[0],
        ("hunter2".to_owned(), true)
    );
    g.click("Show this computer's sensitive clip");
    assert!(g.says("hunter2"));
}

#[test]
fn a_clip_marked_on_this_computer_is_not_shown_or_sent_by_itself() {
    let f = FakeServer::start();
    let id = f.add_phone("CLIPS2", phone(false));
    let mut g = Gui::new(&f);
    {
        let mut h = g.host.state();
        h.content = HostContent::Text("correct horse".into());
        h.marked = true;
    }
    let key = g.open("CLIPS2");
    assert!(!g.says("correct horse"));
    g.click("Send new computer clips to the phone");
    g.for_time(Duration::from_millis(1500));
    g.host.state().content = HostContent::Text("battery staple".into());
    g.for_time(Duration::from_millis(2500));
    assert!(
        f.phone(id).lock().unwrap().clip.sets.is_empty(),
        "sent by itself"
    );
    assert!(!g.says("battery staple"));
    // by hand it goes, marked
    g.click("Copy to the phone");
    g.until("set", |_| !f.phone(id).lock().unwrap().clip.sets.is_empty());
    assert!(f.phone(id).lock().unwrap().clip.sets[0].1);
    let _ = key;
}

#[test]
fn privacy_mode_hides_every_clip() {
    let f = FakeServer::start();
    let id = f.add_phone("CLIPP", phone(false));
    set_phone(&f, id, FakeContent::Text("on-the-phone".into()));
    let mut g = Gui::new(&f);
    g.host.state().content = HostContent::Text("on-the-computer".into());
    let key = g.open("CLIPP");
    g.for_time(Duration::from_millis(300));
    assert!(g.says("on-the-phone") && g.says("on-the-computer"));
    g.app().sessions.get_mut(&key).unwrap().messages.privacy = true;
    g.for_time(Duration::from_millis(300));
    assert!(!g.says("on-the-phone"), "phone half or recent list");
    assert!(!g.says("on-the-computer"), "computer half or recent list");
}

#[test]
fn save_a_picture_file_and_a_dropped_one() {
    let f = FakeServer::start();
    let id = f.add_phone("CLIPF", phone(true));
    set_phone(&f, id, FakeContent::Text("keep me".into()));
    let mut g = Gui::new(&f);
    let _key = g.open("CLIPF");
    g.click("Save as file");
    let file = g.folder.join("phone-clipboard.txt");
    g.until("saved", |_| file.exists());
    g.for_time(Duration::from_millis(200));
    assert_eq!(std::fs::read(&file).unwrap(), b"keep me");
    let picture = g.folder.join("p.png");
    std::fs::write(&picture, png(20, 10, 3)).unwrap();
    g.app().clip.picture_path = picture.display().to_string();
    g.h.step();
    g.click("Open");
    g.until("opened", |a| a.clip.chosen.is_some());
    g.click("Send this picture");
    g.until("the phone has it", |_| {
        matches!(
            f.phone(id).lock().unwrap().clip.content,
            FakeContent::Image(..)
        )
    });
    g.app().clip.chosen = None;
    g.h.input_mut().dropped_files = vec![std::sync::Arc::new(Dropped(picture.clone()))];
    g.h.step();
    g.h.input_mut().dropped_files.clear();
    g.until("dropped", |a| a.clip.chosen.is_some());
}

#[test]
fn live_unticked_ends_the_watch_and_a_lost_helper_ends_live_everywhere() {
    let f = FakeServer::start();
    let id = f.add_phone("CLIPL", phone(false));
    let mut g = Gui::new(&f);
    let key = g.open("CLIPL");
    g.set_live(&key);
    assert!(f.phone(id).lock().unwrap().clip.watching);
    // said on every page
    g.app().sessions.get_mut(&key).unwrap().tab = Tab::Info;
    g.for_time(Duration::from_millis(200));
    g.h.get_by_label("Clipboard live: Pixel 9");
    g.h.get_by_label("Clipboard, live");
    g.app().sessions.get_mut(&key).unwrap().tab = Tab::Clipboard;
    g.h.step();
    g.click("Show new phone clips by themselves");
    g.until("watch off", |_| !f.phone(id).lock().unwrap().clip.watching);
    // the helper dies while live
    g.set_live(&key);
    f.phone(id).lock().unwrap().clip.die = true;
    let k = key.clone();
    g.until("live off", |a| {
        !a.sessions[&k].clip.live && !a.sessions[&k].clip.watching
    });
    assert!(g.says("Live stopped"));
    f.phone(id).lock().unwrap().clip.die = false;
    // the pane stopped while another page is shown: the helper ends
    g.set_live(&key);
    g.app().sessions.get_mut(&key).unwrap().tab = Tab::Info;
    g.h.step();
    let ended = |f: &FakeServer| {
        let p = f.phone(id);
        let p = p.lock().unwrap();
        p.clip.life.iter().filter(|e| **e == "end").count()
    };
    let before = ended(&f);
    g.app().sessions.get_mut(&key).unwrap().clip.stop();
    g.until("the helper gone", |_| ended(&f) == before + 1);
    assert_eq!(f.phone(id).lock().unwrap().clip.running, 0);
}

/// Stopped with the page still shown, the page starts anew: the old helper
/// is gone before the new one starts, however slowly it leaves.
#[test]
fn a_restart_waits_for_the_old_helper_to_end() {
    let f = FakeServer::start();
    let id = f.add_phone("CLIPR", phone(false));
    f.phone(id).lock().unwrap().clip.quit_after = Duration::from_millis(600);
    let mut g = Gui::new(&f);
    let key = g.open("CLIPR");
    g.app().sessions.get_mut(&key).unwrap().clip.stop();
    g.until("started again", |_| {
        f.phone(id).lock().unwrap().clip.starts == 2
    });
    assert_eq!(
        f.phone(id).lock().unwrap().clip.life,
        ["start", "end", "start"]
    );
}

#[test]
fn a_copy_made_on_the_phone_during_a_read_is_not_lost() {
    let f = FakeServer::start();
    let id = f.add_phone("CLIPD", phone(false));
    set_phone(&f, id, FakeContent::Text("first".into()));
    let mut g = Gui::new(&f);
    let key = g.open("CLIPD");
    g.set_live(&key);
    f.phone(id).lock().unwrap().clip.copy_during_get = Some(FakeContent::Text("second".into()));
    g.click("Refresh");
    let k = key.clone();
    g.until("the second one", |a| {
        a.sessions[&k].clip.phone.as_ref().is_some_and(|r| {
            r.as_ref()
                .is_ok_and(|c| c.content == Content::text("second"))
        })
    });
}

#[test]
fn a_burst_of_phone_clips_turns_automatic_copying_off() {
    let f = FakeServer::start();
    let id = f.add_phone("CLIPB1", phone(false));
    let mut g = Gui::new(&f);
    let key = g.open("CLIPB1");
    g.set_live(&key);
    g.click("… and copy them to this computer");
    for n in 0..12 {
        set_phone(&f, id, FakeContent::Text(format!("clip {n}")));
        g.for_time(Duration::from_millis(250));
    }
    let k = key.clone();
    g.until("stopped", |a| !a.sessions[&k].clip.live_copy);
    assert!(g.host.state().sets <= 8, "{}", g.host.state().sets);
}

/// The switch "through the companion" counts as it is now, not as it was
/// when the page was first used.
#[test]
fn the_companion_switch_counts_at_once() {
    let f = FakeServer::start();
    let id = f.add_phone("CLIPW", phone(true));
    let mut g = Gui::new(&f);
    g.host.state().content = HostContent::Image(rgba(8, 8, 1));
    let key = g.open("CLIPW");
    g.app().sessions.get_mut(&key).unwrap().screen.use_companion = false;
    g.click("Copy to the phone");
    let k = key.clone();
    g.until("refused", |a| {
        a.sessions[&k]
            .clip
            .notice
            .as_ref()
            .is_some_and(|n| n.0.text.contains("switched off"))
    });
    g.app().sessions.get_mut(&key).unwrap().screen.use_companion = true;
    g.click("Copy to the phone");
    g.until("the phone has it", |_| {
        matches!(
            f.phone(id).lock().unwrap().clip.content,
            FakeContent::Image(..)
        )
    });
    // and off again, with a session already open: it is not used
    g.app().sessions.get_mut(&key).unwrap().screen.use_companion = false;
    f.phone(id).lock().unwrap().clip.put(FakeContent::None);
    g.for_time(Duration::from_millis(100));
    g.click("Copy to the phone");
    let k = key.clone();
    g.until("refused again", |a| {
        a.sessions[&k]
            .clip
            .notice
            .as_ref()
            .is_some_and(|n| n.0.text.contains("switched off"))
    });
    assert_eq!(f.phone(id).lock().unwrap().clip.content, FakeContent::None);
}

/// The worker itself asks the connection's question, whatever the window
/// does.
#[test]
fn an_unanswered_network_connection_gets_nothing() {
    use axross_android_buddy::clipboard::phone::{self, PhoneCmd, PhoneEvent};
    let f = FakeServer::start();
    let id = f.add_phone("10.9.8.7:5555", phone(false));
    set_phone(&f, id, FakeContent::Text("not for this link".into()));
    let mut g = Gui::new(&f);
    g.until("listed", |a| !a.sessions.is_empty());
    let key = g.app().sessions.keys().next().unwrap().clone();
    g.app().selected = Some(key.clone());
    let k = key.clone();
    g.until("opened", |a| a.sessions[&k].device.is_some());
    let dev = g.app().sessions[&key].device.clone().unwrap();
    let handle = phone::start(&g.app().jobs, dev, None);
    handle.send(None, PhoneCmd::Read { reveal: None });
    let t = Instant::now();
    let answer = loop {
        g.step();
        if let Ok(PhoneEvent::Read(r)) = handle.events.try_recv() {
            break r;
        }
        assert!(t.elapsed() < Duration::from_secs(20));
    };
    assert_eq!(
        answer.unwrap_err().text,
        axross_android_buddy::linkgate::REFUSED
    );
    assert_eq!(f.phone(id).lock().unwrap().clip.starts, 0);
}

#[test]
fn a_clip_whose_mark_cannot_be_read_is_not_sent_by_live() {
    let f = FakeServer::start();
    let id = f.add_phone("CLIPU", phone(false));
    let mut g = Gui::new(&f);
    let _key = g.open("CLIPU");
    g.click("Send new computer clips to the phone");
    g.for_time(Duration::from_millis(1500));
    {
        let mut h = g.host.state();
        h.mark_unreadable = true;
        h.content = HostContent::Text("maybe a password".into());
    }
    g.until("read", |a| {
        a.clip
            .computer
            .as_ref()
            .is_some_and(|c| c.as_ref().is_ok_and(|c| c.unsure))
    });
    g.for_time(Duration::from_millis(1500));
    assert!(f.phone(id).lock().unwrap().clip.sets.is_empty());
    assert!(g.says("could not be read"), "the page says so");
    {
        let mut h = g.host.state();
        h.mark_unreadable = false;
        h.content = HostContent::Text("an ordinary one".into());
    }
    g.until("sent", |_| f.phone(id).lock().unwrap().clip.sets.len() == 1);
    assert_eq!(
        f.phone(id).lock().unwrap().clip.sets[0],
        ("an ordinary one".to_owned(), false)
    );
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum ScreenWay {
    /// "Through the companion" off: the helper.
    Helper,
    /// The live view has a companion session.
    Companion,
    /// Neither can be used: said, nothing moves.
    Neither,
}

/// Each of the Screen page's two buttons, on each way.
fn screen_buttons(way: ScreenWay, serial: &str) {
    let f = FakeServer::start();
    let id = f.add_phone(serial, phone(way == ScreenWay::Companion));
    set_phone(&f, id, FakeContent::Text("from the phone".into()));
    {
        let p = f.phone(id);
        let mut p = p.lock().unwrap();
        if way == ScreenWay::Neither {
            p.clip.refuses = Some("clipboard SecurityException".into());
        }
        if let Some(c) = p.companion.as_mut() {
            c.phone_clip = Some("from the phone".into());
            c.clipboard_read = true;
        }
    }
    let mut g = Gui::new(&f);
    g.until("opened", |a| {
        a.sessions.values().any(|x| x.device.is_some())
    });
    let key = g.app().selected.clone().unwrap();
    {
        let a = g.app();
        let s = a.sessions.get_mut(&key).unwrap();
        s.tab = Tab::Screen;
        s.screen.allow_unpinned = true;
        s.screen.use_companion = way == ScreenWay::Companion;
        let dev = s.device.clone().unwrap();
        s.screen.start(&a.jobs, &key, &dev);
    }
    let k = key.clone();
    g.until("the live view", |a| {
        let s = &a.sessions[&k].screen;
        s.link.is_some()
            && (way != ScreenWay::Companion || s.info.as_ref().is_some_and(|i| i.companion))
    });
    g.for_time(Duration::from_millis(300));
    // phone -> this computer
    g.click("Phone clipboard → here");
    let k = key.clone();
    g.until("answered", |a| a.sessions[&k].screen.notice.is_some());
    g.for_time(Duration::from_millis(300));
    let helper_starts = f.phone(id).lock().unwrap().clip.starts;
    match way {
        ScreenWay::Helper => {
            assert_eq!(helper_starts, 1);
            assert!(g.host.state().content == HostContent::Text("from the phone".into()));
        }
        // (the live view's own session: no helper, no page worker)
        ScreenWay::Companion => {
            assert_eq!(helper_starts, 0);
            let notice = g.app().sessions[&key].screen.notice.clone().unwrap();
            assert!(!notice.1, "{notice:?}");
        }
        ScreenWay::Neither => {
            assert_eq!(g.host.state().sets, 0);
            assert!(g.app().sessions[&key].screen.notice.as_ref().unwrap().1);
        }
    }
    // text -> the phone
    let field = |g: &Gui| {
        g.h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Text:")
            .focus();
    };
    field(&g);
    g.h.step();
    g.h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Text:")
        .type_text("to the phone");
    g.h.step();
    g.app().sessions.get_mut(&key).unwrap().screen.notice = None;
    g.click("To the phone's clipboard");
    let k = key.clone();
    g.until("answered", |a| a.sessions[&k].screen.notice.is_some());
    g.for_time(Duration::from_millis(300));
    let p = f.phone(id);
    let p = p.lock().unwrap();
    let notice = g.h.state().as_ref().unwrap().sessions[&key]
        .screen
        .notice
        .clone()
        .unwrap();
    match way {
        ScreenWay::Helper => {
            assert_eq!(p.clip.sets, [("to the phone".to_owned(), false)]);
        }
        ScreenWay::Companion => {
            assert_eq!(p.clip.starts, 0);
            assert_eq!(
                p.companion.as_ref().unwrap().clipboard.as_deref(),
                Some("to the phone")
            );
        }
        ScreenWay::Neither => {
            assert!(p.clip.sets.is_empty());
            assert!(notice.1, "{notice:?}");
        }
    }
}

#[test]
fn the_screen_buttons_go_by_the_helper_without_a_companion_session() {
    screen_buttons(ScreenWay::Helper, "CLIPSH");
}

#[test]
fn the_screen_buttons_go_by_the_live_views_companion_session() {
    screen_buttons(ScreenWay::Companion, "CLIPSC");
}

#[test]
fn the_screen_buttons_say_so_when_neither_way_works() {
    screen_buttons(ScreenWay::Neither, "CLIPSN");
}

#[test]
fn privacy_mode_hides_pictures_too() {
    let f = FakeServer::start();
    let id = f.add_phone("CLIPPP", phone(false));
    set_phone(
        &f,
        id,
        FakeContent::Image("image/png".into(), png(30, 20, 5)),
    );
    let mut g = Gui::new(&f);
    g.host.state().content = HostContent::Image(rgba(12, 8, 2));
    let key = g.open("CLIPPP");
    g.for_time(Duration::from_millis(300));
    assert!(g.says("The picture on the clipboard") && g.says("PNG"));
    g.app().sessions.get_mut(&key).unwrap().messages.privacy = true;
    g.for_time(Duration::from_millis(300));
    assert!(!g.says("The picture on the clipboard"), "a preview");
    // (its size and kind are still said, as a text's length is)
    assert!(g.says("A picture, hidden (privacy mode)."));
}

#[test]
fn a_known_secret_is_not_copied_by_live_when_the_phone_has_it_unmarked() {
    let f = FakeServer::start();
    let id = f.add_phone("CLIPKS", phone(false));
    let mut g = Gui::new(&f);
    {
        let mut h = g.host.state();
        h.content = HostContent::Text("s3cret-word".into());
        h.marked = true;
    }
    let key = g.open("CLIPKS");
    g.set_live(&key);
    g.click("… and copy them to this computer");
    set_phone(&f, id, FakeContent::Text("s3cret-word".into()));
    let k = key.clone();
    g.until("arrived", |a| {
        a.sessions[&k].clip.phone.as_ref().is_some_and(|r| {
            r.as_ref()
                .is_ok_and(|c| c.content == Content::text("s3cret-word"))
        })
    });
    g.for_time(Duration::from_millis(800));
    assert_eq!(g.host.state().sets, 0);
}

#[test]
fn the_picker_says_which_phone_is_clipboard_live() {
    let f = FakeServer::start();
    f.add_phone("CLIPPK", phone(false));
    let mut g = Gui::new(&f);
    let key = g.open("CLIPPK");
    g.set_live(&key);
    g.h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::P);
    g.for_time(Duration::from_millis(200));
    assert!(g.says(", clipboard live"));
}

fn companion_starts(f: &FakeServer, id: u64) -> usize {
    let p = f.phone(id);
    let p = p.lock().unwrap();
    p.commands
        .iter()
        .filter(|c| c.contains("start-foreground-service") && c.contains("CompanionService"))
        .count()
}

#[test]
fn a_refused_picture_ends_the_companion_session() {
    let f = FakeServer::start();
    let id = f.add_phone("CLIPRP", phone(true));
    f.phone(id)
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .clipboard_optin = false;
    let mut g = Gui::new(&f);
    g.host.state().content = HostContent::Image(rgba(8, 8, 1));
    let key = g.open("CLIPRP");
    for n in 1..=2 {
        g.app().sessions.get_mut(&key).unwrap().clip.notice = None;
        g.click("Copy to the phone");
        let k = key.clone();
        g.until("refused", |a| a.sessions[&k].clip.notice.is_some());
        // (what was sent of the first stays pending until its session ends)
        assert_eq!(companion_starts(&f, id), n);
    }
}

#[test]
fn a_read_refused_at_once_brings_nothing_to_the_front() {
    let f = FakeServer::start();
    let id = f.add_phone("CLIPRF", phone(true));
    {
        let p = f.phone(id);
        let mut p = p.lock().unwrap();
        p.clip.refuses = Some("clipboard SecurityException".into());
        p.companion.as_mut().unwrap().clipboard_read = false;
    }
    let mut g = Gui::new(&f);
    let key = g.open("CLIPRF");
    g.for_time(Duration::from_millis(600));
    assert!(matches!(g.app().sessions[&key].clip.phone, Some(Err(_))));
    let p = f.phone(id);
    let p = p.lock().unwrap();
    assert!(
        !p.commands
            .iter()
            .any(|c| c.contains("ClipboardReadActivity")),
        "{:?}",
        p.commands
    );
}

/// A network phone, its page's question answered by another window's word.
fn open_network(g: &mut Gui, owner: u64, serial: &str) -> DeviceKey {
    g.until("listed", |a| !a.sessions.is_empty());
    let key = g.app().sessions.keys().next().unwrap().clone();
    g.app().selected = Some(key.clone());
    let k = key.clone();
    g.until("opened", |a| a.sessions[&k].device.is_some());
    axross_android_buddy::linkgate::set(owner, serial, true);
    key
}

#[test]
fn a_change_told_after_the_question_reopened_is_not_fetched() {
    use axross_android_buddy::clipboard::phone::{self, PhoneCmd, PhoneEvent};
    let serial = "10.9.8.6:5555";
    let f = FakeServer::start();
    let id = f.add_phone(serial, phone(false));
    let mut g = Gui::new(&f);
    let key = open_network(&mut g, 771, serial);
    let dev = g.app().sessions[&key].device.clone().unwrap();
    // (the window is not stepped again: the gate stays as said here)
    let handle = phone::start(&g.app().jobs, dev, None);
    for round in 0..5 {
        axross_android_buddy::linkgate::set(771, serial, true);
        handle.send(None, PhoneCmd::Watch(true));
        let t = Instant::now();
        loop {
            if let Ok(PhoneEvent::Watching(r)) = handle.events.try_recv()
                && r == Ok(true)
            {
                break;
            }
            assert!(t.elapsed() < Duration::from_secs(20), "watching");
            std::thread::sleep(Duration::from_millis(5));
        }
        axross_android_buddy::linkgate::set(771, serial, false);
        set_phone(&f, id, FakeContent::Text(format!("after {round}")));
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(f.phone(id).lock().unwrap().clip.gets, 0);
    }
}

#[test]
fn the_question_reopening_stops_the_page() {
    let serial = "10.9.8.5:5555";
    let f = FakeServer::start();
    let id = f.add_phone(serial, phone(false));
    set_phone(&f, id, FakeContent::Text("x".into()));
    let mut g = Gui::new(&f);
    let key = open_network(&mut g, 772, serial);
    g.app().sessions.get_mut(&key).unwrap().screen.clip_want =
        Some(axross_android_buddy::ui::clipboard::Want::Get);
    let k = key.clone();
    g.until("working", |a| a.sessions[&k].clip.active());
    axross_android_buddy::linkgate::set(772, serial, false);
    let k = key.clone();
    g.until("stopped", |a| !a.sessions[&k].clip.active());
}
