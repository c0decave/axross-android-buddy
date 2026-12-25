//! Fetch APK in the real window (egui_kittest): the Apps tab's "Fetch
//! APK…" - the field validates as typed, Fetch runs the job on a worker
//! (no step of the window waits for it), the rows and the log fill in,
//! Cancel cleans the phone up, and a note left by a run that never
//! ended is asked about when the phone connects.
#![cfg(unix)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::fetchapk;
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_fake::apk::base;
use buddy_fake::play::StoreApp;
use buddy_fake::zipw::TestSigner;
use buddy_fake::{FakeServer, Phone};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

type State = Option<App>;

const WAIT_SLACK: u32 = 4;
const PKG: &str = "org.example.fetched";

fn harness(addr: std::net::SocketAddr, home: PathBuf) -> Harness<'static, State> {
    buddy_adb::conn::set_connect_hook(buddy_fake::small_buffers);
    Harness::builder()
        .with_size([1400.0, 900.0])
        .with_step_dt(1.0 / 60.0)
        .allow_missing_glyphs()
        .build_ui_state(
            move |ui, app: &mut State| {
                let app = app.get_or_insert_with(|| {
                    let mut a = App::with_settings(
                        ui.ctx(),
                        Adb::new(Server::new(addr).unwrap()),
                        home.clone(),
                        Default::default(),
                    );
                    a.settings_file = home.join(".buddy-settings.json");
                    a
                });
                app.logic(ui.ctx());
                app.ui(ui);
            },
            None,
        )
}

fn app<'a>(h: &'a Harness<'_, State>) -> &'a App {
    h.state().as_ref().unwrap()
}

fn session<'a>(h: &'a Harness<'_, State>) -> &'a axross_android_buddy::ui::Session {
    let a = app(h);
    &a.sessions[a.selected.as_ref().unwrap()]
}

fn until(
    h: &mut Harness<'_, State>,
    what: &str,
    mut done: impl FnMut(&Harness<'_, State>) -> bool,
) {
    let t = Instant::now();
    while !done(h) {
        assert!(
            t.elapsed() < Duration::from_secs(10) * WAIT_SLACK,
            "not within {:?}: {what}",
            Duration::from_secs(10) * WAIT_SLACK
        );
        let s = Instant::now();
        h.step();
        // (the job runs on a worker: a frame never waits for the phone)
        assert!(
            s.elapsed() < Duration::from_millis(750) * WAIT_SLACK,
            "a step took {:?} while: {what}",
            s.elapsed()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    for _ in 0..2 {
        h.step();
    }
}

fn tmpdir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("buddy-fgui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn open(f: &FakeServer, home: PathBuf) -> Harness<'static, State> {
    let mut h = harness(f.addr, home);
    until(&mut h, "opened", |h| {
        h.state()
            .as_ref()
            .is_some_and(|a| a.sessions.values().any(|s| s.device.is_some()))
    });
    let key = app(&h).selected.clone().unwrap();
    app_tab(&mut h, &key);
    until(&mut h, "listed", |h| !session(h).apps.list.is_empty());
    h
}

fn app_tab(h: &mut Harness<'_, State>, key: &axross_android_buddy::jobs::DeviceKey) {
    h.state_mut()
        .as_mut()
        .unwrap()
        .sessions
        .get_mut(key)
        .unwrap()
        .tab = Tab::Apps;
}

fn phone(signer: &TestSigner, polls: u32) -> Phone {
    let mut app = StoreApp::free(vec![base(PKG, 5, signer)]);
    app.polls = polls;
    Phone::new("Pixel_9").with_play("en").store(PKG, app)
}

#[test]
fn the_window_fetches_validates_and_never_waits() {
    let signer = TestSigner::new("g");
    let f = FakeServer::start().with_small_buffers();
    let id = f.add_phone("FGUI1", phone(&signer, 1));
    let home = tmpdir("fetch");
    let mut h = open(&f, home.clone());
    h.get_by_label("Fetch APK…").click();
    // (a window sizes itself over a few frames)
    for _ in 0..6 {
        h.step();
    }
    // (the validation as typed)
    assert!(session(&h).apps.fetch.open, "the pane is open");
    h.get_by_role(egui::accesskit::Role::MultilineTextInput)
        .click();
    h.step();
    h.step();
    h.get_by_role(egui::accesskit::Role::MultilineTextInput)
        .type_text("nonsense");
    for _ in 0..4 {
        h.step();
    }
    assert!(
        h.query_by_label_contains("neither a package name")
            .is_some(),
        "the error is shown"
    );
    assert!(h.query_by_label("Fetch").is_some());
    // the Play link, and where it goes
    let out = home.join("apks");
    {
        let a = h.state_mut().as_mut().unwrap();
        let key = a.selected.clone().unwrap();
        a.sessions.get_mut(&key).unwrap().apps.fetch.set_fields(
            &format!("https://play.google.com/store/apps/details?id={PKG}&hl=de"),
            &out.display().to_string(),
            true,
        );
    }
    h.step();
    h.step();
    assert!(
        h.query_by_label_contains(&format!("Will fetch {PKG}"))
            .is_some()
    );
    h.get_by_label("Fetch").click();
    until(&mut h, "the job ended", |h| {
        session(h)
            .apps
            .fetch
            .run
            .as_ref()
            .is_some_and(|r| r.summary.is_some())
    });
    let r = session(&h).apps.fetch.run.as_ref().unwrap();
    assert!(
        r.summary.as_deref().unwrap().starts_with("Fetched"),
        "{:?} {:?}",
        r.summary,
        r.log
    );
    assert!(r.log.iter().any(|l| l.contains("tap Install")));
    let dir = out.join(format!("{PKG}-1.5-5"));
    assert!(dir.join("base.apk").is_file() && dir.join("info.json").is_file());
    assert!(dir.join(format!("{PKG}-1.5-5.apks")).is_file());
    let p = f.phone(id);
    let p = p.lock().unwrap();
    assert!(!p.packages.iter().any(|x| x.name == PKG), "off the phone");
    assert!(p.play.as_ref().unwrap().taps.len() == 1);
    assert_eq!(p.play.as_ref().unwrap().opened, 0);
    drop(p);
    assert!(!home.join("fetch-pending.json").exists());
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn cancel_in_the_window_cleans_the_phone() {
    let signer = TestSigner::new("g");
    let f = FakeServer::start().with_small_buffers();
    let id = f.add_phone("FGUI2", phone(&signer, 1_000_000));
    let home = tmpdir("cancel");
    let mut h = open(&f, home.clone());
    h.get_by_label("Fetch APK…").click();
    for _ in 0..6 {
        h.step();
    }
    {
        let a = h.state_mut().as_mut().unwrap();
        let key = a.selected.clone().unwrap();
        a.sessions.get_mut(&key).unwrap().apps.fetch.set_fields(
            PKG,
            &home.join("apks").display().to_string(),
            false,
        );
    }
    h.step();
    h.step();
    h.get_by_label("Fetch").click();
    let p = f.phone(id);
    until(&mut h, "the tap", |_| {
        p.lock().unwrap().play.as_ref().unwrap().taps.len() == 1
    });
    // (the journal is there while the download runs)
    assert_eq!(
        fetchapk::leftovers(&home.join("fetch-pending.json"), "FGUI2", "").len(),
        1
    );
    until(&mut h, "Cancel shown", |h| {
        h.query_by_label("Cancel").is_some()
    });
    h.get_by_label("Cancel").click();
    until(&mut h, "the job ended", |h| {
        session(h)
            .apps
            .fetch
            .run
            .as_ref()
            .is_some_and(|r| r.summary.is_some())
    });
    let s = session(&h)
        .apps
        .fetch
        .run
        .as_ref()
        .unwrap()
        .summary
        .clone()
        .unwrap();
    assert!(s.contains("cancelled") || s.contains("Cancelled"), "{s}");
    {
        let p = p.lock().unwrap();
        assert!(p.play.as_ref().unwrap().pending.is_none());
        assert_eq!(p.play.as_ref().unwrap().force_stops, 1);
    }
    assert!(fetchapk::leftovers(&home.join("fetch-pending.json"), "FGUI2", "").is_empty());
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn a_note_of_a_run_that_never_ended_is_asked_about() {
    let signer = TestSigner::new("g");
    let home = tmpdir("leftover");
    let mut ph = phone(&signer, 1);
    let aid = ph.android_id.clone();
    // (what a crash after the install leaves: the note, and the app)
    fetchapk::journal_add(&home.join("fetch-pending.json"), "FGUI3", &aid, PKG).unwrap();
    // (and a note for an app that is gone: dropped without a question - it
    // is surely this phone's: serial and android_id)
    fetchapk::journal_add(
        &home.join("fetch-pending.json"),
        "FGUI3",
        &aid,
        "org.example.gone",
    )
    .unwrap();
    // (buddy's own tap installed it through the store, after the clock the
    // note holds)
    fetchapk::journal_tapped(
        &home.join("fetch-pending.json"),
        "FGUI3",
        &aid,
        PKG,
        "2020-01-01 00:00:00",
    )
    .unwrap();
    ph.install_now(vec![base(PKG, 5, &signer)]).unwrap();
    ph.installers
        .insert(PKG.into(), "com.android.vending".into());
    let f = FakeServer::start().with_small_buffers();
    let id = f.add_phone("FGUI3", ph);
    let mut h = harness(f.addr, home.clone());
    until(&mut h, "the question", |h| {
        h.state().as_ref().is_some_and(|a| {
            a.sessions
                .values()
                .any(|s| !s.apps.fetch.leftovers.is_empty())
        })
    });
    let left = &session(&h).apps.fetch.leftovers;
    assert_eq!(left.len(), 1, "{left:?}");
    assert_eq!(left[0].package, PKG);
    assert!(h.query_by_label("Remove it from the phone").is_some());
    h.get_by_label("Remove it from the phone").click();
    until(&mut h, "removed", |h| {
        session(h).apps.fetch.leftovers.is_empty()
    });
    assert!(
        !f.phone(id)
            .lock()
            .unwrap()
            .packages
            .iter()
            .any(|p| p.name == PKG)
    );
    assert!(fetchapk::leftovers(&home.join("fetch-pending.json"), "FGUI3", &aid).is_empty());
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn a_note_of_a_different_install_asks_a_second_question() {
    let signer = TestSigner::new("g");
    let home = tmpdir("leftover-different");
    let mut ph = phone(&signer, 1);
    let aid = ph.android_id.clone();
    // (a note that never reached the tap, and an app the user installed)
    fetchapk::journal_add(&home.join("fetch-pending.json"), "FGUI4", &aid, PKG).unwrap();
    ph.install_now(vec![base(PKG, 5, &signer)]).unwrap();
    let f = FakeServer::start().with_small_buffers();
    let id = f.add_phone("FGUI4", ph);
    let mut h = harness(f.addr, home.clone());
    until(&mut h, "the question", |h| {
        h.state().as_ref().is_some_and(|a| {
            a.sessions
                .values()
                .any(|s| !s.apps.fetch.leftovers.is_empty())
        })
    });
    h.get_by_label("Remove it from the phone").click();
    until(&mut h, "the second question", |h| {
        h.query_by_label("Remove it anyway - it is not mine")
            .is_some()
    });
    let has = |f: &FakeServer| {
        f.phone(id)
            .lock()
            .unwrap()
            .packages
            .iter()
            .any(|p| p.name == PKG)
    };
    assert!(has(&f), "nothing removed by the first answer");
    assert!(h.query_by_label("Remove it from the phone").is_none());
    h.get_by_label("Remove it anyway - it is not mine").click();
    until(&mut h, "removed", |h| {
        session(h).apps.fetch.leftovers.is_empty()
    });
    assert!(!has(&f));
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn the_window_is_labelled_beta_and_offers_remove_for_a_package_the_store_also_installed() {
    const DEP: &str = "org.example.dependency";
    let signer = TestSigner::new("g");
    let home = tmpdir("stray");
    let mut ph = phone(&signer, 1);
    ph.play
        .as_mut()
        .unwrap()
        .with_app
        .insert(PKG.into(), vec![(DEP.into(), vec![base(DEP, 2, &signer)])]);
    let f = FakeServer::start().with_small_buffers();
    let id = f.add_phone("FGUI6", ph);
    let mut h = open(&f, home.clone());
    h.get_by_label("Fetch APK…").click();
    for _ in 0..6 {
        h.step();
    }
    // (a visible Beta label with the one sentence)
    assert!(h.query_by_label_contains("BETA:").is_some());
    assert!(
        h.query_by_label_contains("unverified on real phones")
            .is_some()
    );
    {
        let a = h.state_mut().as_mut().unwrap();
        let key = a.selected.clone().unwrap();
        a.sessions.get_mut(&key).unwrap().apps.fetch.set_fields(
            PKG,
            &home.join("apks").display().to_string(),
            false,
        );
    }
    h.step();
    h.step();
    h.get_by_label("Fetch").click();
    until(&mut h, "the job ended", |h| {
        session(h)
            .apps
            .fetch
            .run
            .as_ref()
            .is_some_and(|r| r.summary.is_some())
    });
    let has = |f: &FakeServer, n: &str| {
        f.phone(id)
            .lock()
            .unwrap()
            .packages
            .iter()
            .any(|p| p.name == n)
    };
    // (the app is gone, the dependency is reported and KEPT)
    assert!(!has(&f, PKG) && has(&f, DEP));
    assert!(
        h.query_all_by_label_contains("Also installed during this fetch")
            .count()
            >= 1
    );
    // (the per-package Remove: the user's click, never the job's; the
    // window scrolls, the row may be below the fold)
    h.get_by_label("Remove it from the phone").scroll_to_me();
    for _ in 0..4 {
        h.step();
    }
    h.get_by_label("Remove it from the phone").click();
    until(&mut h, "removed", |h| {
        if let Some((t, true)) = &session(h).apps.fetch.leftover_note {
            panic!("{t}");
        }
        !has(&f, DEP)
    });
    until(&mut h, "the row is gone", |h| {
        session(h)
            .apps
            .fetch
            .run
            .as_ref()
            .is_some_and(|r| r.strays.is_empty())
    });
    assert!(!home.join("fetch-pending.json").exists());
    let _ = std::fs::remove_dir_all(&home);
}

/// The phone's own text (the store's labels, a price, in any script) must
/// never reach the window as tofu or into its log: the job log, the rows,
/// the summary and the notes of an Arabic and a Thai store page, whether
/// the flow goes through or stops, hold only characters the program's
/// fonts have (the glyphs test's mechanism, with no system font).
#[test]
fn the_phones_text_never_reaches_the_window_as_tofu() {
    use buddy_fake::play::Page;
    let ctx = egui::Context::default();
    ctx.set_font_providers(Vec::new());
    axross_android_buddy::fonts::install(&ctx);
    let mut out = ctx.run_ui(Default::default(), |_| {});
    out.textures_delta.clear();
    let drawable = |c: char| {
        c == '\n'
            || [
                egui::FontId::proportional(14.0),
                egui::FontId::monospace(14.0),
            ]
            .iter()
            .all(|f| ctx.fonts_mut(|x| x.has_glyph(f, c)))
    };
    let signer = TestSigner::new("g");
    let cases: Vec<(&str, Page)> = vec![
        ("ar", Page::FreeInstall),
        ("th", Page::FreeInstall),
        ("ar", Page::Paid("٩٫٩٩ ر.س".into())),
        ("th", Page::Paid("฿ 99".into())),
        ("ar", Page::Unknown),
        ("th", Page::TwoInstalls),
        ("ar", Page::AgeGate),
        ("th", Page::SignIn),
        ("ar", Page::Installed),
        ("th", Page::Update),
        ("ar", Page::Incompatible),
        ("th", Page::Unavailable),
    ];
    for (n, (lang, page)) in cases.into_iter().enumerate() {
        let f = FakeServer::start().with_small_buffers();
        let app = StoreApp::page(page.clone(), vec![base(PKG, 5, &signer)]);
        f.add_phone(
            &format!("FGLY{n}"),
            Phone::new("Pixel_9").with_play(lang).store(PKG, app),
        );
        let home = tmpdir(&format!("glyph{n}"));
        let mut h = open(&f, home.clone());
        h.get_by_label("Fetch APK…").click();
        for _ in 0..6 {
            h.step();
        }
        let dest = home.join("apks");
        {
            let a = h.state_mut().as_mut().unwrap();
            let key = a.selected.clone().unwrap();
            a.sessions.get_mut(&key).unwrap().apps.fetch.set_fields(
                PKG,
                &dest.display().to_string(),
                false,
            );
        }
        h.step();
        h.step();
        h.get_by_label("Fetch").click();
        until(&mut h, &format!("{lang} {page:?}: the job ended"), |h| {
            session(h).apps.fetch.run.as_ref().is_some_and(|r| {
                r.summary.is_some() || !r.installed.is_empty() || r.manual.is_some()
            })
        });
        let r = session(&h).apps.fetch.run.as_ref().unwrap();
        let mut shown: Vec<String> = r.log.clone();
        shown.extend(r.summary.clone());
        shown.extend(r.manual.clone());
        shown.extend(r.rows.iter().map(|(p, s)| format!("{p} {s:?}")));
        assert!(!r.log.is_empty(), "{lang} {page:?}: an empty log");
        for line in &shown {
            if let Some(c) = line.chars().find(|c| !drawable(*c)) {
                panic!(
                    "{lang} {page:?}: {c:?} (U+{:04X}) is not in the fonts, in: {line}",
                    c as u32
                );
            }
            // (the store's own words are never copied into the window)
            assert!(
                line.chars()
                    .all(|c| !matches!(c as u32, 0x0600..=0x06FF | 0x0E00..=0x0E7F)),
                "{lang} {page:?}: the phone's text is shown: {line}"
            );
        }
        let _ = std::fs::remove_dir_all(&home);
    }
}
