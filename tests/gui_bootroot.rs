//! Boot and root in the window (kittest, against the fake adb server and
//! the fake fastboot program - a process of its own: these tests set
//! process-wide variables). Each wizard's happy path and its refusals:
//! unlock refused at get_unlock_ability 0, the relock refused on a rooted
//! phone (and the expert override's typed phrase), Magisk's APK refused
//! for a wrong hash or a wrong certificate, a factory image for another
//! product, the plan's typed serial, a sideload - every frame within a
//! time budget.
// (0.2.0: buttons are pressed as a screen reader presses them -
// click_accesskit - a page of the design's 32 pt rows may reach below the
// test window's fold; what is asserted is unchanged)
#![cfg(unix)]

mod common;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::ui::Tab;
use axross_android_buddy::ui::bootroot::{Kind, OVERRIDE_PHRASE};
use buddy_adb::{Adb, Server};
use buddy_fake::zipw::{self, File, TestSigner};
use buddy_fake::{FakeServer, FakeSideload, Node, Phone};
use buddy_fastboot::{Change, Lock};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;

type State = Option<App>;

/// The slowest frame allowed (a debug build on a busy machine).
const FRAME_BUDGET: Duration = Duration::from_millis(400);

fn fake_fastboot() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    exe.ancestors()
        .map(|a| a.join("fake-fastboot"))
        .find(|p| p.is_file())
        .expect("the fake fastboot: run `cargo test --workspace`")
}

struct Env {
    dir: PathBuf,
    state: PathBuf,
}

fn env() -> Env {
    let dir = buddy_fake::scratch::shared(format!("buddy-guiboot-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let state = dir.join("fb.json");
    // SAFETY: one test in this binary, set before any worker reads them
    unsafe {
        std::env::set_var("BUDDY_FASTBOOT", fake_fastboot());
        std::env::set_var("FAKE_FASTBOOT_STATE", &state);
        std::env::set_var("BUDDY_STATE_DIR", dir.join("state"));
        std::env::set_var("BUDDY_CONFIG_DIR", dir.join("config"));
        std::env::set_var("BUDDY_CACHE_DIR", dir.join("cache"));
    }
    Env { dir, state }
}

/// The fake fastboot's lock (its runs, the app's watcher among them, and
/// the test's own changes of the state one at a time).
fn fb_lock(e: &Env) -> std::fs::File {
    let lock = std::fs::File::create(format!("{}.lock", e.state.display())).unwrap();
    lock.lock().unwrap();
    lock
}

fn fb_state(e: &Env, vars: serde_json::Value) {
    let _lock = fb_lock(e);
    let old: serde_json::Value = std::fs::read(&e.state)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(json!({"log": []}));
    let s = json!({"devices": [{"serial": "PX7", "usb": "1-1", "vars": vars}], "log": old["log"], "flash_ms": 0});
    std::fs::write(&e.state, serde_json::to_vec(&s).unwrap()).unwrap();
}

fn fb_read(e: &Env) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(&e.state).unwrap()).unwrap()
}

fn harness(addr: std::net::SocketAddr) -> Harness<'static, State> {
    Harness::builder()
        .with_size([1300.0, 1000.0])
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

/// Steps until `done`, each frame within the budget.
fn until(h: &mut Harness<'_, State>, what: &str, done: impl Fn(&App) -> bool) {
    let t = Instant::now();
    while !h.state().as_ref().is_some_and(&done) {
        assert!(
            t.elapsed() < Duration::from_secs(30),
            "not within 30 s: {what}"
        );
        let f = Instant::now();
        h.step();
        assert!(
            f.elapsed() < FRAME_BUDGET,
            "a frame took {:?} ({what})",
            f.elapsed()
        );
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn steps(h: &mut Harness<'_, State>, n: usize) {
    for _ in 0..n {
        let f = common::Wall::now();
        h.step();
        assert!(f.elapsed() < FRAME_BUDGET, "a frame took {:?}", f.elapsed());
    }
}

fn app<'a>(h: &'a mut Harness<'_, State>) -> &'a mut App {
    h.state_mut().as_mut().unwrap()
}

fn wizard<'a>(h: &'a mut Harness<'_, State>) -> &'a mut axross_android_buddy::ui::bootroot::Wizard {
    app(h).boot.wizard.as_mut().unwrap()
}

fn select_adb(h: &mut Harness<'_, State>, serial: &str) {
    let a = app(h);
    a.selected_fb = None;
    let key = a
        .sessions
        .keys()
        .find(|k| k.serial == serial)
        .cloned()
        .unwrap();
    a.selected = Some(key.clone());
    a.sessions.get_mut(&key).unwrap().tab = Tab::Boot;
}

/// A phone listed, selected and opened.
fn open_phone(h: &mut Harness<'_, State>, serial: &str) {
    let s = serial.to_owned();
    until(h, "listed", move |a| {
        a.sessions.keys().any(|k| k.serial == s)
    });
    select_adb(h, serial);
    let s = serial.to_owned();
    until(h, "opened", move |a| {
        a.sessions
            .iter()
            .any(|(k, x)| k.serial == s && x.device.is_some())
    });
}

fn select_fb(h: &mut Harness<'_, State>) {
    until(h, "the fastboot phone", |a| !a.fb_devices.is_empty());
    let a = app(h);
    let key = axross_android_buddy::fb::FbKey::of(&a.fb_devices[0]);
    a.selected_fb = Some(key.clone());
    a.fb_panes.get_mut(&key).unwrap().vars = None;
    until(h, "its variables", move |a| a.fb_panes[&key].vars.is_some());
}

fn fb_key(h: &mut Harness<'_, State>) -> axross_android_buddy::fb::FbKey {
    app(h).selected_fb.clone().unwrap()
}

/// The click taken in (the next frames), then its job's end.
fn idle(h: &mut Harness<'_, State>, what: &str) {
    steps(h, 2);
    until(h, what, |a| a.boot.job.is_none());
}

fn pixel_vars(unlocked: &str, ability: &str) -> serde_json::Value {
    json!({"product": "oriole", "serialno": "PX7", "unlocked": unlocked, "current-slot": "a",
        "is-userspace": "no", "version-bootloader": "slider-1.2-8318357",
        "version-baseband": "g5123b-120000-1", "unlock_ability": ability,
        "partition-size:boot_a": "0x4000000", "partition-size:init_boot_a": "0x800000"})
}

fn pixel(locked: bool) -> Phone {
    let mut p = Phone::new("Pixel_6").stock_unlocked();
    p.device = "oriole".into();
    p.props.insert("ro.product.device".into(), "oriole".into());
    p.props
        .insert("ro.build.id".into(), "AP4A.250105.002".into());
    if locked {
        p.props.insert("ro.boot.flash.locked".into(), "1".into());
        p.props
            .insert("ro.boot.verifiedbootstate".into(), "green".into());
        p.props
            .insert("ro.boot.vbmeta.device_state".into(), "locked".into());
    }
    p
}

fn boot_img(tag: &str) -> Vec<u8> {
    let mut v = b"ANDROID!".to_vec();
    v.extend_from_slice(tag.as_bytes());
    v.resize(8192, 0);
    v
}

/// A header v4 init_boot image (no kernel), one page of ramdisk: the stock
/// one and Magisk's patch of it differ only there (review 0.2.0 H1).
fn init_boot_v4(ramdisk: &[u8]) -> Vec<u8> {
    let mut v = vec![0u8; 4096];
    v[..8].copy_from_slice(b"ANDROID!");
    v[12..16].copy_from_slice(&(ramdisk.len() as u32).to_le_bytes());
    v[16..20].copy_from_slice(&((15u32 << 25) | (25 << 4) | 1).to_le_bytes());
    v[20..24].copy_from_slice(&1584u32.to_le_bytes());
    v[40..44].copy_from_slice(&4u32.to_le_bytes());
    v.extend_from_slice(ramdisk);
    v.resize(8192, 0);
    v
}

/// A vbmeta digest as the phone reports it for the fakes' factory image.
fn factory_vbmeta_digest() -> String {
    let d = buddy_fastboot::avb::digest(&mut |name| {
        assert_eq!(name, "vbmeta");
        Ok(buddy_fastboot::avb::build(0, &[], "x"))
    })
    .unwrap();
    hex(&d)
}

fn factory(dir: &Path, device: &str) -> PathBuf {
    let info = format!(
        "require board={device}\nrequire version-bootloader=slider-1.3-9009001\nrequire version-baseband=g5123b-130000-1\n"
    );
    let f = zipw::Factory {
        device,
        build: "AP4A.250105.002",
        bootloader: Some("slider-1.3-9009001"),
        radio: Some("g5123b-130000-1"),
        info: &info,
        images: vec![
            ("boot.img", boot_img("boot")),
            ("init_boot.img", init_boot_v4(b"070701 stock ramdisk: init")),
            ("vbmeta.img", buddy_fastboot::avb::build(0, &[], "x")),
        ],
        inner_deflated: true,
    };
    let p = dir.join(format!("{device}-ap4a.250105.002-factory-0000.zip"));
    std::fs::write(&p, f.build()).unwrap();
    p
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[test]
fn the_wizards_in_the_window() {
    let e = env();
    let f = FakeServer::start();
    let locked_id = f.add_phone("PX7", pixel(true));
    fb_state(&e, pixel_vars("no", "0"));
    let mut h = harness(f.addr);
    until(&mut h, "the phone opened", |a| {
        a.sessions.values().any(|s| s.device.is_some())
    });

    // --- the menu, then the unlock wizard over ADB ---
    select_adb(&mut h, "PX7");
    steps(&mut h, 4);
    assert!(
        h.query_by_label_contains("These change how the phone starts")
            .is_some()
    );
    h.get_by_label("Unlock the bootloader").click_accesskit();
    steps(&mut h, 3);
    h.get_by_label("Check the phone").click_accesskit();
    until(&mut h, "the unlock check", |a| {
        a.boot.wizard.as_ref().is_some_and(|w| w.props.is_some()) && a.boot.job.is_none()
    });
    steps(&mut h, 2);
    assert!(
        h.query_all_by_label_contains("OEM unlocking: on")
            .next()
            .is_some()
    );
    // the restart stays off until erase and backup are confirmed
    h.get_by_label("Restart into the bootloader…")
        .click_accesskit();
    steps(&mut h, 2);
    assert!(app(&mut h).ask.is_none());
    h.get_by_label("I understand that all data on the phone is erased")
        .click_accesskit();
    h.get_by_label("I have a backup, or need none")
        .click_accesskit();
    steps(&mut h, 2);
    h.get_by_label("Restart into the bootloader…")
        .click_accesskit();
    steps(&mut h, 2);
    assert!(app(&mut h).ask.is_some());
    app(&mut h).ask_yes();
    let t = Instant::now();
    while !f
        .phone(locked_id)
        .lock()
        .unwrap()
        .reboots
        .contains(&"bootloader".to_owned())
    {
        assert!(t.elapsed() < Duration::from_secs(10));
        steps(&mut h, 1);
        std::thread::sleep(Duration::from_millis(20));
    }

    // --- fastboot: get_unlock_ability 0 is the end ---
    select_fb(&mut h);
    steps(&mut h, 3);
    h.get_by_label("Ask the bootloader (get_unlock_ability)")
        .click_accesskit();
    idle(&mut h, "the ability");
    steps(&mut h, 2);
    assert_eq!(wizard(&mut h).ability, Some(Some(false)));
    assert!(
        h.query_all_by_label_contains("get_unlock_ability: 0")
            .next()
            .is_some()
    );
    h.get_by_label("Unlock the bootloader…").click_accesskit();
    steps(&mut h, 2);
    let key = fb_key(&mut h);
    assert!(
        app(&mut h).fb_panes[&key].ask.is_none(),
        "no unlock at ability 0"
    );
    // allowed: the unlock behind the typed serial
    fb_state(&e, pixel_vars("no", "1"));
    h.get_by_label("Ask the bootloader (get_unlock_ability)")
        .click_accesskit();
    idle(&mut h, "the ability again");
    steps(&mut h, 2);
    h.get_by_label("Unlock the bootloader…").click_accesskit();
    steps(&mut h, 2);
    {
        let a = app(&mut h);
        let p = a.fb_panes.get_mut(&key).unwrap();
        let ask = p.ask.as_mut().expect("the unlock question");
        assert!(ask.typed_needed);
        ask.typed = "PX7".into();
        let (jobs, fbt) = (a.jobs.clone(), a.fastboot.clone().unwrap());
        a.fb_panes
            .get_mut(&key)
            .unwrap()
            .confirm(&jobs, &fbt)
            .unwrap();
    }
    until(&mut h, "unlocked", |a| {
        a.boot.wizard.as_ref().is_some_and(|w| {
            w.finished
                .iter()
                .any(|x| x.contains("unlock the bootloader"))
        })
    });
    assert_eq!(fb_read(&e)["devices"][0]["vars"]["unlocked"], "yes");

    // --- the relock check: a rooted phone is refused ---
    let rooted_id = f.add_phone("RT1", Phone::new("Pixel_7").stock_unlocked().rooted());
    open_phone(&mut h, "RT1");
    steps(&mut h, 2);
    close_wizard(&mut h);
    steps(&mut h, 2);
    h.get_by_label("Relock the bootloader (stock check)")
        .click_accesskit();
    steps(&mut h, 2);
    h.get_by_label("Run the stock check").click_accesskit();
    idle(&mut h, "the stock check");
    steps(&mut h, 3);
    let r = wizard(&mut h).report.clone().unwrap();
    assert!(!r.stock());
    assert!(
        h.query_all_by_label_contains("the lock is refused")
            .next()
            .is_some()
    );
    h.get_by_label("Restart into the bootloader…")
        .click_accesskit();
    steps(&mut h, 2);
    assert!(
        app(&mut h).ask.is_none(),
        "no restart toward a lock on a rooted phone"
    );
    // the expert override needs its phrase, exactly
    h.get_by_label("Lock anyway (experts)…").click_accesskit();
    steps(&mut h, 2);
    wizard(&mut h).override_text = "i accept".into();
    steps(&mut h, 1);
    h.get_by_label("Allow the lock").click_accesskit();
    steps(&mut h, 1);
    assert!(!wizard(&mut h).override_ok);
    wizard(&mut h).override_text = OVERRIDE_PHRASE.into();
    steps(&mut h, 1);
    h.get_by_label("Allow the lock").click_accesskit();
    steps(&mut h, 2);
    assert!(wizard(&mut h).override_ok);
    let _ = rooted_id;

    // --- the fastboot pane's own lock goes through the check ---
    close_wizard(&mut h);
    select_fb(&mut h);
    {
        let a = app(&mut h);
        let p = a.fb_panes.get_mut(&key).unwrap();
        p.ask_for(Change::Flashing(Lock::Lock));
        assert!(p.ask.is_none(), "a lock without the check is refused");
        assert!(p.want_relock);
    }
    steps(&mut h, 2);
    assert_eq!(
        app(&mut h).boot.wizard.as_ref().and_then(|w| w.kind),
        Some(Kind::Relock)
    );
    assert!(
        h.query_by_label_contains("The stock check reads Android")
            .is_some()
    );

    // --- a stock phone: checked, then locked behind the typed serial ---
    let mut st1 = pixel(false);
    st1.props
        .insert("ro.boot.vbmeta.digest".into(), factory_vbmeta_digest());
    f.add_phone("ST1", st1);
    close_wizard(&mut h);
    open_phone(&mut h, "ST1");
    steps(&mut h, 2);
    h.get_by_label("Relock the bootloader (stock check)")
        .click_accesskit();
    steps(&mut h, 2);
    // (review 0.2.0 security M3) without the factory image the properties
    // alone are not enough
    h.get_by_label("Run the stock check").click_accesskit();
    idle(&mut h, "the stock check without a factory image");
    steps(&mut h, 2);
    {
        let r = wizard(&mut h).report.clone().unwrap();
        assert!(!r.stock(), "{:?}", r.lines);
        assert!(
            r.reasons().iter().any(|x| x.contains("Factory image")),
            "{:?}",
            r.reasons()
        );
    }
    let st_zip = factory(&e.dir, "oriole");
    wizard(&mut h).factory_path = st_zip.display().to_string();
    steps(&mut h, 1);
    h.get_by_label("Run the stock check").click_accesskit();
    idle(&mut h, "the stock check");
    steps(&mut h, 2);
    assert!(
        wizard(&mut h).report.as_ref().unwrap().stock(),
        "{:?}",
        wizard(&mut h).report
    );
    assert!(
        h.query_all_by_label_contains("Stock and verified")
            .next()
            .is_some()
    );
    // the same wizard, carried to the fastboot phone PX7 (the fakes' one
    // fastboot phone): its serial set to it, as a real phone has one
    wizard(&mut h).serial = "PX7".into();
    {
        // (the phone's boot images, as fastbootd's fetch gives them)
        let _lock = fb_lock(&e);
        let mut st = fb_read(&e);
        st["devices"][0]["images"] = json!({
            "boot_a": hex(&boot_img("boot")),
            "init_boot_a": hex(&init_boot_v4(b"070701 stock ramdisk: init")),
        });
        std::fs::write(&e.state, serde_json::to_vec(&st).unwrap()).unwrap();
    }
    select_fb(&mut h);
    steps(&mut h, 3);
    // the lock waits for the boot images' comparison in fastbootd
    h.get_by_label("Lock the bootloader…").click_accesskit();
    steps(&mut h, 2);
    assert!(
        app(&mut h).fb_panes[&key].ask.is_none(),
        "no lock before the comparison"
    );
    let confirm_pane = |h: &mut Harness<'_, State>| {
        let a = app(h);
        let p = a.fb_panes.get_mut(&key).unwrap();
        let ask = p.ask.as_mut().expect("the pane's question");
        if ask.typed_needed {
            ask.typed = "PX7".into();
        }
        let (jobs, fbt) = (a.jobs.clone(), a.fastboot.clone().unwrap());
        a.fb_panes
            .get_mut(&key)
            .unwrap()
            .confirm(&jobs, &fbt)
            .unwrap();
    };
    h.get_by_label("Restart into fastbootd to compare…")
        .click_accesskit();
    steps(&mut h, 2);
    confirm_pane(&mut h);
    until(&mut h, "in fastbootd", |a| {
        a.fb_panes.values().all(|p| p.running.is_none())
            && a.fb_panes.values().any(|p| {
                p.vars
                    .as_ref()
                    .and_then(|v| v.get("is-userspace"))
                    .is_some_and(|v| v == "yes")
            })
    });
    steps(&mut h, 2);
    h.get_by_label("Compare with the factory image")
        .click_accesskit();
    idle(&mut h, "the comparison");
    steps(&mut h, 2);
    {
        let w = wizard(&mut h);
        assert!(
            axross_android_buddy::ui::bootroot::compared_ok(&w.fetch_lines),
            "{:?}",
            w.fetch_lines
        );
    }
    h.get_by_label("Back to the bootloader…").click_accesskit();
    steps(&mut h, 2);
    confirm_pane(&mut h);
    until(&mut h, "back in the bootloader", |a| {
        a.fb_panes.values().all(|p| p.running.is_none())
            && a.fb_panes.values().any(|p| {
                p.vars
                    .as_ref()
                    .and_then(|v| v.get("is-userspace"))
                    .is_some_and(|v| v == "no")
            })
    });
    steps(&mut h, 3);
    h.get_by_label("Lock the bootloader…").click_accesskit();
    steps(&mut h, 2);
    {
        let a = app(&mut h);
        let p = a.fb_panes.get_mut(&key).unwrap();
        let ask = p.ask.as_mut().expect("the lock question");
        assert!(ask.typed_needed);
        ask.typed = "PX7".into();
        let (jobs, fbt) = (a.jobs.clone(), a.fastboot.clone().unwrap());
        a.fb_panes
            .get_mut(&key)
            .unwrap()
            .confirm(&jobs, &fbt)
            .unwrap();
    }
    until(&mut h, "locked", |a| {
        a.boot
            .wizard
            .as_ref()
            .is_some_and(|w| w.finished.iter().any(|x| x.contains("lock the bootloader")))
    });
    assert_eq!(fb_read(&e)["devices"][0]["vars"]["unlocked"], "no");

    // --- Magisk: the APK's pins ---
    fb_state(&e, pixel_vars("yes", "1"));
    let mut mp = pixel(false).rooted();
    mp.device = "oriole".into();
    mp.props.insert("ro.product.device".into(), "oriole".into());
    mp.props
        .insert("ro.build.id".into(), "AP4A.250105.002".into());
    let magisk_id = f.add_phone("MG1", mp);
    close_wizard(&mut h);
    open_phone(&mut h, "MG1");
    steps(&mut h, 2);
    h.get_by_label("Root with Magisk").click_accesskit();
    steps(&mut h, 2);
    h.get_by_label("Read the build").click_accesskit();
    idle(&mut h, "the build");
    let zip = factory(&e.dir, "oriole");
    let other = factory(&e.dir, "raven");
    // another phone's factory image is refused
    wizard(&mut h).factory_path = other.display().to_string();
    steps(&mut h, 1);
    h.get_by_label("Take out the boot image").click_accesskit();
    idle(&mut h, "the wrong image");
    assert!(
        wizard(&mut h)
            .notice
            .as_ref()
            .is_some_and(|(t, err)| *err && t.contains("raven"))
    );
    // a wrong SHA-256 given: refused
    wizard(&mut h).factory_path = zip.display().to_string();
    wizard(&mut h).factory_sha = "00".repeat(32);
    steps(&mut h, 1);
    h.get_by_label("Take out the boot image").click_accesskit();
    idle(&mut h, "the wrong digest");
    assert!(
        wizard(&mut h)
            .notice
            .as_ref()
            .is_some_and(|(t, _)| t.contains("SHA-256"))
    );
    let sha =
        buddy_fastboot::zip::sha256_file(&zip, &std::sync::atomic::AtomicBool::new(false)).unwrap();
    wizard(&mut h).factory_sha = hex(&sha);
    steps(&mut h, 1);
    h.get_by_label("Take out the boot image").click_accesskit();
    idle(&mut h, "the boot image");
    assert_eq!(
        wizard(&mut h).image.as_ref().map(|i| i.1.as_str()),
        Some("init_boot")
    );
    // the APKs: one with a wrong hash, one signed by someone else, the right one
    let good_signer = TestSigner::new("John Wu (test)");
    let other_signer = TestSigner::new("Someone else");
    let files = [File {
        name: "AndroidManifest.xml",
        data: b"<manifest/>",
        deflate: false,
    }];
    let good = good_signer.sign(&files);
    let impostor = other_signer.sign(&files);
    let good_p = e.dir.join("Magisk-good.apk");
    let bad_p = e.dir.join("Magisk-impostor.apk");
    std::fs::write(&good_p, &good).unwrap();
    std::fs::write(&bad_p, &impostor).unwrap();
    // SAFETY: read by the workers started below, one at a time
    unsafe {
        std::env::set_var("BUDDY_MAGISK_TEST_PIN", hex(ring_sha(&good).as_slice()));
        std::env::set_var("BUDDY_MAGISK_TEST_CERT", good_signer.cert_sha256());
    }
    wizard(&mut h).apk_file = bad_p.display().to_string();
    steps(&mut h, 1);
    h.get_by_label("Check and install this APK")
        .click_accesskit();
    idle(&mut h, "the impostor");
    assert!(
        wizard(&mut h)
            .notice
            .as_ref()
            .is_some_and(|(t, err)| *err && t.contains("not the Magisk"))
    );
    // the impostor's hash pinned: then its certificate refuses it
    // SAFETY: as above
    unsafe { std::env::set_var("BUDDY_MAGISK_TEST_PIN", hex(ring_sha(&impostor).as_slice())) };
    h.get_by_label("Check and install this APK")
        .click_accesskit();
    idle(&mut h, "the impostor's certificate");
    assert!(
        wizard(&mut h)
            .notice
            .as_ref()
            .is_some_and(|(t, err)| *err && t.contains("another certificate")),
        "{:?}",
        wizard(&mut h).notice
    );
    assert!(
        f.phone(magisk_id).lock().unwrap().installed.is_empty(),
        "nothing installed"
    );
    // SAFETY: as above
    unsafe { std::env::set_var("BUDDY_MAGISK_TEST_PIN", hex(ring_sha(&good).as_slice())) };
    wizard(&mut h).apk_file = good_p.display().to_string();
    steps(&mut h, 1);
    h.get_by_label("Check and install this APK")
        .click_accesskit();
    idle(&mut h, "the good APK");
    assert!(
        wizard(&mut h)
            .apk_said
            .as_ref()
            .is_some_and(|s| s.contains("as pinned")),
        "{:?}",
        wizard(&mut h).notice
    );
    h.get_by_label("Copy it to Download").click_accesskit();
    idle(&mut h, "pushed");
    assert_eq!(
        wizard(&mut h).pushed.as_deref(),
        Some("/sdcard/Download/init_boot.img")
    );
    h.get_by_label("Open Magisk on the phone").click_accesskit();
    idle(&mut h, "Magisk opened");
    // (review 0.2.0 security H1) a file another app planted - the newest,
    // a valid boot image - is refused: the media store names its maker
    let plant = |name: &str, img: &[u8], mtime: u32| {
        let ph = f.phone(magisk_id);
        let mut p = ph.lock().unwrap();
        for d in ["/sdcard/Download", "/storage/emulated/0/Download"] {
            p.files.insert(
                format!("{d}/{name}").into_bytes(),
                Node::File {
                    data: img.to_vec(),
                    mode: 0o660,
                    mtime,
                },
            );
        }
    };
    plant(
        "magisk_patched-31100_EvIl1.img",
        &init_boot_v4(b"070701 an attacker's init"),
        1_800_000_100,
    );
    f.phone(magisk_id).lock().unwrap().media_owners = vec![(
        "magisk_patched-31100_EvIl1.img".into(),
        Some("com.example.planter".into()),
    )];
    h.get_by_label("Fetch the newest magisk_patched image")
        .click_accesskit();
    idle(&mut h, "the planted image");
    {
        let w = wizard(&mut h);
        assert!(w.patched.is_none());
        assert!(
            w.notice
                .as_ref()
                .is_some_and(|(t, err)| *err && t.contains("not made by the Magisk app")),
            "{:?}",
            w.notice
        );
    }
    // Magisk's own patch of another image (not the stock one): refused by
    // the comparison
    plant(
        "magisk_patched-31100_OtHeR.img",
        &boot_img("another build's kernel"),
        1_800_000_200,
    );
    f.phone(magisk_id).lock().unwrap().media_owners.push((
        "magisk_patched-31100_OtHeR.img".into(),
        Some("com.topjohnwu.magisk".into()),
    ));
    h.get_by_label("Fetch the newest magisk_patched image")
        .click_accesskit();
    idle(&mut h, "another image's patch");
    {
        let w = wizard(&mut h);
        assert!(w.patched.is_none());
        assert!(
            w.notice
                .as_ref()
                .is_some_and(|(t, err)| *err && t.contains("not a Magisk patch")),
            "{:?}",
            w.notice
        );
    }
    // Magisk writes its result (the fake: by hand), after the copy
    plant(
        "magisk_patched-31100_AbCdE.img",
        &init_boot_v4(b"070701 magiskinit .backup/.magisk init"),
        1_800_000_300,
    );
    f.phone(magisk_id).lock().unwrap().media_owners.push((
        "magisk_patched-31100_AbCdE.img".into(),
        Some("com.topjohnwu.magisk".into()),
    ));
    h.get_by_label("Fetch the newest magisk_patched image")
        .click_accesskit();
    idle(&mut h, "fetched");
    let patched = wizard(&mut h).patched.clone().unwrap();
    assert!(patched.ends_with("magisk_patched-31100_AbCdE.img"));
    let info = wizard(&mut h).patched_info.clone().unwrap();
    assert!(
        info.contains("made by com.topjohnwu.magisk") && info.contains("SHA-256"),
        "{info}"
    );
    // in fastboot: checked, flashed behind the pane's question
    wizard(&mut h).serial = "PX7".into();
    select_fb(&mut h);
    steps(&mut h, 2);
    h.get_by_label("Check the image").click_accesskit();
    until(&mut h, "the image checked", move |a| {
        a.fb_panes.values().any(|p| p.checked.is_some())
    });
    steps(&mut h, 2);
    h.get_by_label("Flash the patched image…").click_accesskit();
    steps(&mut h, 2);
    {
        let a = app(&mut h);
        let p = a.fb_panes.get_mut(&key).unwrap();
        let ask = p.ask.as_mut().expect("the flash question");
        if ask.typed_needed {
            ask.typed = "PX7".into();
        }
        let (jobs, fbt) = (a.jobs.clone(), a.fastboot.clone().unwrap());
        a.fb_panes
            .get_mut(&key)
            .unwrap()
            .confirm(&jobs, &fbt)
            .unwrap();
    }
    until(&mut h, "flashed", |a| {
        a.fb_panes.values().all(|p| p.running.is_none())
            && a.boot
                .wizard
                .as_ref()
                .is_some_and(|w| w.waiting_for.is_none())
    });
    let flashed = fb_read(&e)["devices"][0]["flashed"].clone();
    assert!(
        flashed.as_array().unwrap().iter().any(|x| x == "init_boot"),
        "{flashed}"
    );

    // --- a factory image: another product refused, then the plan ---
    close_wizard(&mut h);
    {
        let jobs = app_jobs(&mut h);
        app(&mut h).boot.start(&jobs, Kind::Factory, "PX7");
    }
    app(&mut h).boot.limits.settle = Duration::from_millis(20);
    steps(&mut h, 2);
    wizard(&mut h).factory_path = other.display().to_string();
    steps(&mut h, 1);
    h.get_by_label("Read the factory image").click_accesskit();
    idle(&mut h, "the other factory image");
    until(&mut h, "the phone read again", |a| {
        a.fb_panes.values().all(|p| p.vars.is_some())
    });
    steps(&mut h, 3);
    let w = wizard(&mut h);
    let (n, fz) = (w.notice.clone(), w.factory.is_some());
    assert!(
        h.query_all_by_label_contains("Refused: wrong product")
            .next()
            .is_some(),
        "{n:?} {fz}"
    );
    assert!(
        h.query_by_label("Take out the bootloader, radio and images")
            .is_some_and(|n| n.accesskit_node().is_disabled())
    );
    wizard(&mut h).factory = None;
    wizard(&mut h).factory_path = zip.display().to_string();
    wizard(&mut h).factory_sha = hex(&sha);
    steps(&mut h, 1);
    h.get_by_label("Read the factory image").click_accesskit();
    idle(&mut h, "the factory image");
    steps(&mut h, 2);
    h.get_by_label("Take out the bootloader, radio and images")
        .click_accesskit();
    idle(&mut h, "the parts");
    steps(&mut h, 2);
    assert_eq!(wizard(&mut h).steps.len(), 5);
    h.get_by_label("Flash the factory image…").click_accesskit();
    steps(&mut h, 2);
    assert!(
        h.query_by_label_contains("Everything this writes")
            .is_some()
    );
    // a wrong serial typed: nothing runs
    {
        let a = app(&mut h);
        let mut ask = a.boot.plan_ask.take().unwrap();
        ask.typed = "PX8".into();
        let (jobs, fbt) = (a.jobs.clone(), a.fastboot.clone().unwrap());
        let steps_list = ask.steps.clone();
        a.boot.plan_go(&jobs, &fbt, ask);
        assert!(a.boot.job.is_none());
        assert_eq!(steps_list.len(), 5);
    }
    // (the question's frame gone first)
    steps(&mut h, 3);
    h.get_by_label("Flash the factory image…").click_accesskit();
    steps(&mut h, 2);
    {
        let a = app(&mut h);
        let mut ask = a.boot.plan_ask.take().unwrap();
        ask.typed = "PX7".into();
        let (jobs, fbt) = (a.jobs.clone(), a.fastboot.clone().unwrap());
        a.boot.plan_go(&jobs, &fbt, ask);
    }
    idle(&mut h, "the plan");
    steps(&mut h, 2);
    let w = wizard(&mut h);
    assert!(
        matches!(&w.plan_end, Some(Ok(end)) if !end.stopped && end.done.len() == 5),
        "{:?}",
        w.plan_end
    );
    assert!(w.plan_journal.is_some());
    let dev = fb_read(&e)["devices"][0].clone();
    assert_eq!(dev["vars"]["version-bootloader"], "slider-1.3-9009001");
    assert!(dev["updated"].is_string());
    assert!(dev["wiped"].is_null(), "no wipe by default");
    assert!(
        h.query_all_by_label_contains("All steps done")
            .next()
            .is_some()
    );

    // --- TWRP: the SHA-256 required, started once (never flashed) ---
    fb_state(&e, pixel_vars("yes", "1"));
    close_wizard(&mut h);
    {
        let jobs = app_jobs(&mut h);
        app(&mut h).boot.start(&jobs, Kind::Twrp, "PX7");
    }
    until(&mut h, "the phone read again", |a| {
        a.fb_panes.values().all(|p| p.vars.is_some())
    });
    steps(&mut h, 2);
    assert!(
        h.query_all_by_label_contains("TWRP has no official build for \"oriole\"")
            .next()
            .is_some()
    );
    let twrp = e.dir.join("twrp-3.7.1_12-0-oriole.img");
    std::fs::write(&twrp, boot_img("twrp")).unwrap();
    wizard(&mut h).twrp_img = twrp.display().to_string();
    steps(&mut h, 1);
    h.get_by_label("Take this image").click_accesskit();
    steps(&mut h, 2);
    assert!(wizard(&mut h).twrp_ok.is_none(), "no SHA-256, not taken");
    wizard(&mut h).twrp_sha = "11".repeat(32);
    steps(&mut h, 1);
    h.get_by_label("Take this image").click_accesskit();
    steps(&mut h, 2);
    h.get_by_label("Check the image (SHA-256, boot header)")
        .click_accesskit();
    idle(&mut h, "the wrong digest");
    assert!(
        wizard(&mut h)
            .notice
            .as_ref()
            .is_some_and(|(t, err)| *err && t.contains("not started"))
    );
    let tsha = buddy_fastboot::zip::sha256_file(&twrp, &std::sync::atomic::AtomicBool::new(false))
        .unwrap();
    wizard(&mut h).twrp_sha = hex(&tsha);
    steps(&mut h, 1);
    h.get_by_label("Check the image (SHA-256, boot header)")
        .click_accesskit();
    idle(&mut h, "the digest");
    until(&mut h, "the image checked", |a| {
        a.fb_panes.values().any(|p| p.checked.is_some())
    });
    steps(&mut h, 2);
    h.get_by_label("Boot TWRP once…").click_accesskit();
    steps(&mut h, 2);
    {
        let a = app(&mut h);
        let p = a.fb_panes.get_mut(&key).unwrap();
        let ask = p.ask.as_mut().expect("the boot question");
        assert!(ask.body.contains("nothing is written"));
        if ask.typed_needed {
            ask.typed = "PX7".into();
        }
        let (jobs, fbt) = (a.jobs.clone(), a.fastboot.clone().unwrap());
        a.fb_panes
            .get_mut(&key)
            .unwrap()
            .confirm(&jobs, &fbt)
            .unwrap();
    }
    until(&mut h, "booted", |a| {
        a.fb_panes.values().all(|p| p.running.is_none())
    });
    let log: Vec<Vec<String>> = serde_json::from_value(fb_read(&e)["log"].clone()).unwrap();
    assert!(
        log.iter()
            .any(|l| l.len() == 4 && l[2] == "boot" && l[3] == twrp.display().to_string())
    );
    assert!(
        !log.iter()
            .any(|l| l.contains(&"flash".to_owned()) && l.contains(&twrp.display().to_string()))
    );

    // --- a GSI flashed in fastbootd: vbmeta off only by choice ---
    close_wizard(&mut h);
    {
        let jobs = app_jobs(&mut h);
        app(&mut h).boot.start(&jobs, Kind::Gsi, "PX7");
    }
    until(&mut h, "the phone read again", |a| {
        a.fb_panes.values().all(|p| p.vars.is_some())
    });
    steps(&mut h, 2);
    let gsi = zipw::zip(&[
        File {
            name: "system.img",
            data: &vec![3u8; 50_000],
            deflate: true,
        },
        File {
            name: "vbmeta.img",
            data: &buddy_fastboot::avb::build(3, &[], "gsi"),
            deflate: true,
        },
    ]);
    let gsi_p = e.dir.join("gsi_gms_arm64-exp.zip");
    std::fs::write(&gsi_p, &gsi).unwrap();
    wizard(&mut h).gsi_path = gsi_p.display().to_string();
    steps(&mut h, 1);
    h.get_by_label("Read the GSI").click_accesskit();
    idle(&mut h, "the GSI");
    steps(&mut h, 2);
    assert_eq!(
        wizard(&mut h).steps.len(),
        3,
        "restart, system, restart - no vbmeta change unchosen"
    );
    wizard(&mut h).disable_vbmeta = true;
    steps(&mut h, 2);
    assert_eq!(wizard(&mut h).steps.len(), 4);
    h.get_by_label("Flash the GSI…").click_accesskit();
    steps(&mut h, 2);
    {
        let a = app(&mut h);
        let mut ask = a.boot.plan_ask.take().unwrap();
        ask.typed = "PX7".into();
        let (jobs, fbt) = (a.jobs.clone(), a.fastboot.clone().unwrap());
        a.boot.plan_go(&jobs, &fbt, ask);
    }
    idle(&mut h, "the GSI plan");
    let w = wizard(&mut h);
    assert!(
        matches!(&w.plan_end, Some(Ok(end)) if end.done.len() == 4),
        "{:?}",
        w.plan_end
    );
    let flashed = fb_read(&e)["devices"][0]["flashed"].clone();
    let fl: Vec<String> = serde_json::from_value(flashed).unwrap();
    assert!(fl.contains(&"system".to_owned()), "{fl:?}");
    assert!(
        fl.contains(&"--disable-verity --disable-verification vbmeta".to_owned()),
        "{fl:?}"
    );
    assert!(fb_read(&e)["devices"][0]["wiped"].is_null());

    // --- DSU over ADB: nothing wiped, the installer started ---
    fb_state(&e, pixel_vars("yes", "1"));
    close_wizard(&mut h);
    select_adb(&mut h, "MG1");
    steps(&mut h, 2);
    h.get_by_label("GSI and Dynamic System Updates")
        .click_accesskit();
    steps(&mut h, 2);
    wizard(&mut h).gsi_path = gsi_p.display().to_string();
    steps(&mut h, 1);
    h.get_by_label("Start the DSU install").click_accesskit();
    idle(&mut h, "DSU");
    let cmds = f.phone(magisk_id).lock().unwrap().commands.join("\n");
    assert!(
        cmds.contains("com.android.dynsystem"),
        "{:?}",
        wizard(&mut h).notice
    );
    drop(h);
    sideload_and_root_extras();
}

fn close_wizard(h: &mut Harness<'_, State>) {
    let a = app(h);
    let jobs = a.jobs.clone();
    a.boot.close(&jobs);
}

fn app_jobs(h: &mut Harness<'_, State>) -> axross_android_buddy::jobs::Jobs {
    app(h).jobs.clone()
}

fn ring_sha(b: &[u8]) -> Vec<u8> {
    buddy_fake::companion::sha256_hex(b)
        .as_bytes()
        .chunks(2)
        .map(|c| u8::from_str_radix(std::str::from_utf8(c).unwrap(), 16).unwrap())
        .collect()
}

/// (run from the one test above: the variables are the process's)
fn sideload_and_root_extras() {
    let f = FakeServer::start();
    let mut sp = Phone::new("Pixel_6");
    sp.device = "oriole".into();
    sp.sideload = Some(FakeSideload::default());
    let sp = Arc::new(Mutex::new(sp));
    f.add("SL1", "sideload", sp.clone());
    let rooted = f.add_phone("RX1", Phone::new("Pixel_7").rooted());
    let dir = buddy_fake::scratch::shared(format!("buddy-guiboot-sl-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let ota = zipw::zip(&[
        File { name: "payload.bin", data: &vec![9u8; 200_000], deflate: false },
        File { name: "META-INF/com/android/metadata", data: b"ota-type=AB\npre-device=oriole\npost-build=google/oriole/oriole:15/AP4A/1:user/release-keys\n", deflate: true },
    ]);
    let ota_p = dir.join("oriole-ota.zip");
    std::fs::write(&ota_p, &ota).unwrap();
    let mut h = harness(f.addr);
    until(&mut h, "listed", |a| a.sessions.len() == 2);
    {
        let a = app(&mut h);
        let key = a
            .sessions
            .keys()
            .find(|k| k.serial == "SL1")
            .cloned()
            .unwrap();
        a.selected = Some(key);
    }
    steps(&mut h, 3);
    h.get_by_label("Install an OTA package…").click_accesskit();
    steps(&mut h, 2);
    wizard(&mut h).ota_path = ota_p.display().to_string();
    wizard(&mut h).ota_sha = "ab".repeat(32);
    steps(&mut h, 1);
    h.get_by_label("Check the package").click_accesskit();
    idle(&mut h, "the wrong digest");
    assert!(wizard(&mut h).ota.is_none());
    wizard(&mut h).ota_sha.clear();
    steps(&mut h, 1);
    h.get_by_label("Check the package").click_accesskit();
    idle(&mut h, "the package");
    assert_eq!(
        wizard(&mut h).ota.as_ref().unwrap().pre_device,
        vec!["oriole"]
    );
    steps(&mut h, 2);
    h.get_by_label("Send the package").click_accesskit();
    idle(&mut h, "sent");
    steps(&mut h, 2);
    assert!(
        wizard(&mut h)
            .sideload_end
            .as_ref()
            .is_some_and(|(t, err)| !err && t.contains("took the package"))
    );
    assert_eq!(sp.lock().unwrap().sideload.as_ref().unwrap().received, ota);

    // root extras: modules
    close_wizard(&mut h);
    open_phone(&mut h, "RX1");
    steps(&mut h, 2);
    h.get_by_label("Root extras").click_accesskit();
    steps(&mut h, 2);
    h.get_by_label("Check for root").click_accesskit();
    idle(&mut h, "root");
    assert_eq!(wizard(&mut h).root, Some(true));
    steps(&mut h, 2);
    h.get_by_label("List the modules").click_accesskit();
    idle(&mut h, "modules");
    steps(&mut h, 2);
    h.get_by_label("Turn off").click_accesskit();
    idle(&mut h, "module off");
    assert!(wizard(&mut h).modules.as_ref().unwrap()[0].disabled);
    steps(&mut h, 2);
    // removing asks first (gate B)
    h.get_by_label("Remove…").click_accesskit();
    steps(&mut h, 2);
    assert!(app(&mut h).ask.is_some());
    until(&mut h, "its identity read", |a| {
        a.ask.as_ref().is_some_and(|q| q.identity.is_some())
    });
    app(&mut h).ask_yes();
    idle(&mut h, "removed");
    assert!(wizard(&mut h).modules.as_ref().unwrap()[0].remove);
    // a restore needs the serial typed
    wizard(&mut h).package = "org.example.notes".into();
    wizard(&mut h).restore_dir = dir.display().to_string();
    steps(&mut h, 2);
    h.get_by_label("Put the data back…").click_accesskit();
    steps(&mut h, 2);
    assert!(app(&mut h).ask.as_ref().is_some_and(|q| q.typed_needed));
    let _ = rooted;
    drop(h);
}
