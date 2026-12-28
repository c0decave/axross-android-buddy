//! Review net-9 R9-2: the whole flow on a plaintext link - the phone is
//! reached over `adb tcpip`, the companion's key is paired, and the
//! companion's own pages open WITHOUT "Continue anyway" while the adb pages
//! keep their question and say so. (The state model: `ui::wifi::open_on_the_key`.)
#![cfg(unix)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::hostnet::{Iface, IfaceKind, Route, Snapshot, set_override};
use axross_android_buddy::jobs::DeviceKey;
use axross_android_buddy::linksec::OVER_ADB_MARK;
use axross_android_buddy::ui::Tab;
use axross_android_buddy::ui::companion_tab::Pairing;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeCompanion, FakeServer, Phone};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

type State = Option<App>;

const SERIAL: &str = "192.168.1.50:5555";
const CARD: &str = "This phone's connection is not encrypted";
const CONTINUE: &str = "Continue anyway (this phone, this session)";
const PAIR_BTN: &str = "Pair the companion's key (encrypted and verified)";

static KEYS: Mutex<()> = Mutex::new(());

fn tmp(name: &str) -> PathBuf {
    let d = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join(format!("buddy-net9-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn env_dirs() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let d = tmp("env");
        // SAFETY: once, before any worker of this binary reads them
        unsafe {
            std::env::set_var("BUDDY_STATE_DIR", d.join("state"));
            std::env::set_var("BUDDY_CONFIG_DIR", d.join("config"));
        }
    });
}

fn lan() -> Snapshot {
    Snapshot {
        ifaces: vec![Iface {
            name: "wlan0".into(),
            label: String::new(),
            kind: IfaceKind::Wifi,
            addrs: vec![],
            gateway_serves: false,
            ssid: Some("home-wifi".into()),
        }],
        routes: vec![Route {
            iface: "wlan0".into(),
            dest: "192.168.1.0".parse().unwrap(),
            prefix: 24,
            gateway: None,
        }],
        ..Default::default()
    }
}

fn buddy_key() -> &'static buddy_companion::secure::BuddyKey {
    static KEY: OnceLock<buddy_companion::secure::BuddyKey> = OnceLock::new();
    KEY.get_or_init(|| {
        let key = buddy_companion::secure::BuddyKey::generate();
        let path = axross_android_buddy::settings::path().with_file_name("companion-key.pk8");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, buddy_companion::secure::hex(key.to_pkcs8())).unwrap();
        key
    })
}

fn trust() -> buddy_companion::setup::Trust {
    buddy_companion::setup::Trust {
        allow_unpinned: true,
        allow_debug: false,
        accept: None,
    }
}

fn step(h: &mut Harness<'_, State>) {
    h.step();
    std::thread::sleep(Duration::from_millis(15));
}

fn app<'a>(h: &'a Harness<'_, State>) -> &'a App {
    h.state().as_ref().unwrap()
}

fn app_mut<'a>(h: &'a mut Harness<'_, State>) -> &'a mut App {
    h.state_mut().as_mut().unwrap()
}

fn until(h: &mut Harness<'_, State>, what: &str, mut done: impl FnMut(&App) -> bool) {
    let t = Instant::now();
    while !done(app(h)) {
        assert!(
            t.elapsed() < Duration::from_secs(25),
            "not within 25 s: {what}"
        );
        step(h);
    }
    step(h);
}

fn has_text(h: &Harness<'_, State>, part: &str) -> bool {
    h.query_all_by_label_contains(part).next().is_some()
}

fn has_button(h: &Harness<'_, State>, label: &str) -> bool {
    h.query_all_by_role_and_label(egui::accesskit::Role::Button, label)
        .next()
        .is_some()
}

struct World {
    h: Harness<'static, State>,
    key: DeviceKey,
    phone: Arc<Mutex<Phone>>,
    _f: FakeServer,
}

/// A phone with a companion that holds this computer's key, reached over
/// `adb tcpip` (a plaintext link), the window on it. `pinned`: this
/// program holds the phone's key too (it paired once, over the cable).
fn world(name: &str, pinned_before: bool) -> World {
    use buddy_companion::secure;
    env_dirs();
    set_override(Some(lan()));
    axross_android_buddy::tlsprobe::set_override(
        "*",
        Some(axross_android_buddy::tlsprobe::Probe::Plain),
    );
    secure::set_policy(SERIAL, None);
    secure::set_enforcing(false);
    let key = buddy_key();
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel_8").with_companion(FakeCompanion {
        identity: Some(buddy_fake::FakeIdentity::ed25519()),
        enforce_pin: true,
        ..FakeCompanion::new()
    });
    p.props.insert("ro.serialno".into(), "R58M12345".into());
    p.props.insert("ro.build.version.sdk".into(), "29".into());
    let p = Arc::new(Mutex::new(p));
    let id = f.add("R58M12345", "device", p.clone());
    let adb = Adb::new(Server::new(f.addr).unwrap());
    adb.tcpip(
        &buddy_adb::Transport {
            serial: "R58M12345".into(),
            transport_id: Some(id),
        },
        5555,
        &buddy_adb::Ctl::timeout(Duration::from_secs(5)),
    )
    .unwrap();
    // (the fake's adbd restarts after `tcpip:` and comes back under a new id:
    // wait for it, not for a lucky moment - review net-10 R10-9)
    let back = f
        .wait_listed_anew("R58M12345", id, Duration::from_secs(20))
        .expect("adbd came back after tcpip");
    let pin = pinned_before.then(|| {
        // paired once over the cable's plain session
        let dev = buddy_device::Device::open(
            &adb,
            &buddy_adb::Transport {
                serial: "R58M12345".into(),
                transport_id: Some(back),
            },
            &buddy_adb::Ctl::timeout(Duration::from_secs(5)),
        )
        .unwrap();
        let inst = buddy_companion::setup::find(&dev, trust()).unwrap();
        let token = buddy_companion::Token::generate();
        buddy_companion::setup::start(&dev, &inst, &token).unwrap();
        let s = buddy_companion::setup::connect_unauthenticated(
            &dev,
            &inst,
            &token,
            "test",
            Duration::from_secs(5),
        )
        .unwrap();
        let offer = secure::pair_begin(&s, key).unwrap();
        let pin = secure::pair_confirm(&s, &offer).unwrap().to_pin_string();
        s.close();
        pin
    });
    let (addr, home) = (f.addr, tmp(name));
    let mut h: Harness<'static, State> = Harness::builder()
        .with_size([1400.0, 1100.0])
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
                    a.settings_file = home.join("settings.json");
                    a
                });
                app.logic(ui.ctx());
                app.ui(ui);
            },
            None,
        );
    step(&mut h);
    if let Some(pin) = pin {
        app_mut(&mut h)
            .settings
            .companion_pins
            .insert("R58M12345".into(), pin);
    }
    app_mut(&mut h).wifi.connect_addr = SERIAL.into();
    axross_android_buddy::ui::wifi::connect_typed(app_mut(&mut h));
    until(&mut h, "connected", |a| {
        a.wifi.busy.is_none() && a.devices.iter().any(|e| e.serial == SERIAL)
    });
    let dk = app(&h)
        .devices
        .iter()
        .find(|e| e.serial == SERIAL)
        .map(DeviceKey::of)
        .unwrap();
    app_mut(&mut h).selected = Some(dk.clone());
    until(&mut h, "opened", |a| {
        a.sessions.get(&dk).is_some_and(|s| s.device.is_some())
    });
    for _ in 0..20 {
        step(&mut h);
    }
    World {
        h,
        key: dk,
        phone: p,
        _f: f,
    }
}

fn goto(w: &mut World, tab: Tab) {
    app_mut(&mut w.h).sessions.get_mut(&w.key).unwrap().tab = tab;
    for _ in 0..3 {
        step(&mut w.h);
    }
}

fn pair(w: &mut World) {
    let k = w.key.clone();
    let key =
        Arc::new(buddy_companion::secure::BuddyKey::from_pkcs8(buddy_key().to_pkcs8()).unwrap());
    let dev = app(&w.h).sessions[&k].device.clone().unwrap();
    let jobs = app(&w.h).jobs.clone();
    app_mut(&mut w.h)
        .sessions
        .get_mut(&k)
        .unwrap()
        .companion
        .start_pairing(&jobs, &k, &dev, trust(), key);
    until(&mut w.h, "the number", |a| {
        matches!(a.sessions[&k].companion.pair, Pairing::Compare { .. })
    });
    if let Pairing::Compare { answer, .. } = &app(&w.h).sessions[&k].companion.pair {
        answer.send(true).unwrap();
    }
    until(&mut w.h, "the end", |a| {
        let c = &a.sessions[&k].companion;
        matches!(c.pair, Pairing::Idle) && c.note.is_some()
    });
    let (t, err) = app(&w.h).sessions[&k].companion.note.clone().unwrap();
    assert!(!err, "pairing failed: {t}");
}

/// The flow: a plaintext link asks on every adb page; the pairing is open
/// (no card); once the key is proved Messages opens with no "Continue
/// anyway" and its worker starts from its own page, while the adb pages
/// keep the card - without a second "Pair" button - and a mark everywhere.
#[test]
fn r9_2_plaintext_pair_verified_then_the_companion_pages_open_and_the_adb_pages_ask() {
    let _t = axross_android_buddy::hostnet::Turn::exclusive();
    let _k = KEYS.lock().unwrap_or_else(|e| e.into_inner());
    let mut w = world("flow", false);
    let serial = SERIAL;
    // before: plaintext, nothing proved: Messages, Screen, Files ask; the way
    // out is the pairing
    assert!(!axross_android_buddy::ui::wifi::companion_paired(
        app(&w.h),
        serial
    ));
    for tab in [Tab::Messages, Tab::Screen, Tab::Files, Tab::Tools] {
        goto(&mut w, tab);
        assert!(has_text(&w.h, CARD), "{tab:?}: asks before the proof");
        assert!(has_button(&w.h, PAIR_BTN), "{tab:?}: offers the pairing");
    }
    // pair (the Companion tab is the way, behind no card)
    goto(&mut w, Tab::Companion);
    assert!(!has_text(&w.h, CARD));
    pair(&mut w);
    // the key is paired for this phone (its sessions must prove it)
    until(&mut w.h, "the key paired", |a| {
        axross_android_buddy::ui::wifi::companion_paired(a, serial)
    });
    // Messages: open with no answer, marked, its worker starts from the page
    goto(&mut w, Tab::Messages);
    assert!(!has_text(&w.h, CARD), "Messages is open on the proved key");
    assert!(!has_button(&w.h, CONTINUE), "no \"Continue anyway\" needed");
    assert!(has_text(&w.h, OVER_ADB_MARK), "its adb part is marked");
    assert!(
        has_button(
            &w.h,
            "Allow adb here (this phone, this session; in the clear)"
        ),
        "the adb part says it is shut and offers the explicit answer"
    );
    {
        let k = w.key.clone();
        let jobs = app(&w.h).jobs.clone();
        let dev = app(&w.h).sessions[&k].device.clone().unwrap();
        let m = &mut app_mut(&mut w.h).sessions.get_mut(&k).unwrap().messages;
        m.allow_unpinned = true;
        m.start(&jobs, &k, &dev);
    }
    let k = w.key.clone();
    until(&mut w.h, "the messages worker", |a| {
        a.sessions[&k].messages.handle.is_some()
    });
    until(&mut w.h, "sealed", |a| {
        a.sessions[&k]
            .messages
            .handle
            .as_ref()
            .is_some_and(|h| h.sealed.load(std::sync::atomic::Ordering::SeqCst))
    });
    // ... and the adb part of it is still shut for the worker
    assert!(!axross_android_buddy::linkgate::private_adb_ok(serial));
    assert!(!has_text(&w.h, CARD));
    // Companion: open, its install block names the way
    goto(&mut w, Tab::Companion);
    assert!(!has_text(&w.h, CARD));
    assert!(has_text(&w.h, OVER_ADB_MARK));
    // the adb pages still ask, without a second pairing, with the proof said
    for tab in [Tab::Screen, Tab::Files, Tab::Shell, Tab::Tools, Tab::Apps] {
        goto(&mut w, tab);
        assert!(has_text(&w.h, CARD), "{tab:?}: the adb page still asks");
        assert!(
            !has_button(&w.h, PAIR_BTN),
            "{tab:?}: no second pairing offered"
        );
        assert!(
            has_text(&w.h, "The companion's key is paired for this phone"),
            "{tab:?}: the proof is said"
        );
        assert!(has_button(&w.h, CONTINUE), "{tab:?}: the explicit answer");
    }
    // the explicit answer opens the adb pages (and the worker's half)
    w.h.get_by_role_and_label(egui::accesskit::Role::Button, CONTINUE)
        .click_accesskit();
    for _ in 0..3 {
        step(&mut w.h);
    }
    assert!(!has_text(&w.h, CARD));
    assert!(axross_android_buddy::linkgate::private_adb_ok(serial));
    let _ = &w.phone;
    set_override(None);
}
