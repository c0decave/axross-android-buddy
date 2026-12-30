// The window with a paired phone on a plaintext link and the fake relay
// behind it: the world of the relay's window tests (included by path).

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::hostnet::{Iface, IfaceKind, Route, Snapshot, set_override};
use axross_android_buddy::jobs::DeviceKey;
use axross_android_buddy::linksec::Security;
use axross_android_buddy::ui::Tab;
use axross_android_buddy::ui::relay::State as Relay;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeCompanion, FakeIdentity, FakeRelay, FakeServer, Phone};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

pub type State = Option<App>;

pub const CARRIER: &str = "192.168.1.50:5555";
pub const PHONE: &str = "R58M12345";
pub const CARD: &str = "This phone's connection is not encrypted";
pub const CONTINUE: &str = "Continue anyway (this phone, this session)";
pub const BRING_UP: &str = "Bring up the encrypted connection";

/// (the address, the key and the policy table are the process's)
pub static ONE: Mutex<()> = Mutex::new(());

pub fn tmp(name: &str) -> PathBuf {
    let d = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join(format!("buddy-relay-gui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// `unpinned`: the fakes' companion (no release) is taken without a yes.
pub fn env_dirs(unpinned: bool) {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(move || {
        let d = tmp("env");
        // SAFETY: once, before any worker of this binary reads them
        unsafe {
            std::env::set_var("BUDDY_STATE_DIR", d.join("state"));
            std::env::set_var("BUDDY_CONFIG_DIR", d.join("config"));
            if unpinned {
                std::env::set_var("BUDDY_COMPANION_UNPINNED", "1");
            }
        }
    });
}

pub fn buddy_key() -> &'static buddy_companion::secure::BuddyKey {
    static KEY: OnceLock<buddy_companion::secure::BuddyKey> = OnceLock::new();
    KEY.get_or_init(|| {
        let key = buddy_companion::secure::BuddyKey::generate();
        let path = axross_android_buddy::settings::path().with_file_name("companion-key.pk8");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, buddy_companion::secure::hex(key.to_pkcs8())).unwrap();
        key
    })
}

pub fn lan() -> Snapshot {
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

pub struct World {
    pub h: Harness<'static, State>,
    pub relay: FakeRelay,
    pub front: FakeServer,
    /// The phone as it is behind the relay.
    pub inner: Arc<Mutex<Phone>>,
    pub carrier: Arc<Mutex<Phone>>,
    pub carrier_key: DeviceKey,
    pub _behind: FakeServer,
    pub _adbd: buddy_fake::adbd::FakeAdbd,
}

pub fn a_phone(companion: FakeCompanion) -> Phone {
    let mut p = Phone::new("Pixel_8").with_companion(companion);
    p.props.insert("ro.serialno".into(), PHONE.into());
    p.props.insert("ro.build.version.sdk".into(), "29".into());
    p.abstract_sockets.insert("axross-companion".into());
    p
}

pub fn world(name: &str, switch: bool) -> World {
    world_of(name, switch, true, true)
}

/// `ready`: the connection has been set up for this phone before.
pub fn world_of(name: &str, switch: bool, ready: bool, unpinned: bool) -> World {
    env_dirs(unpinned);
    set_override(Some(lan()));
    axross_android_buddy::tlsprobe::set_override(
        "*",
        Some(axross_android_buddy::tlsprobe::Probe::Plain),
    );
    buddy_companion::secure::set_policy(CARRIER, None);
    buddy_companion::secure::set_enforcing(false);
    let key = buddy_key().public();
    let identity = FakeIdentity::ed25519();
    let pin = buddy_companion::secure::PublicKey::from_parts(
        identity.alg(),
        &buddy_fake::secure::hex(&identity.public()),
    )
    .unwrap()
    .to_pin_string();
    let companion = || FakeCompanion {
        identity: Some(identity.clone()),
        enforce_pin: true,
        paired_buddy: Some((key.alg().name().into(), key.bytes().to_vec())),
        ..FakeCompanion::new()
    };
    // the phone behind the relay: what its adbd serves
    let inner = Arc::new(Mutex::new(a_phone(companion())));
    let behind = FakeServer::start_direct();
    behind.add(PHONE, "device", inner.clone());
    let adbd = buddy_fake::adbd::FakeAdbd::start(
        buddy_fake::adbd::Greeting::Auth,
        buddy_fake::relaypath::backend(behind.addr, &inner),
    )
    .unwrap();
    let relay = FakeRelay::new(adbd.addr());
    relay.set_switch(switch);
    let mut c = companion();
    c.relay = Some(relay.clone());
    // the phone as the network reaches it
    let carrier = Arc::new(Mutex::new(a_phone(c)));
    let front = FakeServer::start_direct();
    front.add(CARRIER, "device", carrier.clone());
    front.expect_connect("127.0.0.1:*", inner.clone());
    let addr = front.addr;
    let home = tmp(name);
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
                    a.settings.companion_pins.insert(PHONE.into(), pin.clone());
                    if ready {
                        a.settings.relay_ready.push(PHONE.into());
                    }
                    a
                });
                app.logic(ui.ctx());
                app.ui(ui);
            },
            None,
        );
    step(&mut h);
    until(&mut h, "the phone is listed", |a| {
        a.devices.iter().any(|e| e.serial == CARRIER)
    });
    let carrier_key = app(&h)
        .devices
        .iter()
        .find(|e| e.serial == CARRIER)
        .map(DeviceKey::of)
        .unwrap();
    // (a relay that was set up may be up by now and the window already on its
    // page: it goes there once, so selecting the network connection here would
    // stay - a slow runner saw that)
    if !app(&h)
        .selected
        .as_ref()
        .is_some_and(|k| k.serial.starts_with("127.0.0.1:"))
    {
        app_mut(&mut h).selected = Some(carrier_key.clone());
    }
    World {
        h,
        relay,
        front,
        inner,
        carrier,
        carrier_key,
        _behind: behind,
        _adbd: adbd,
    }
}

/// One frame; it must not block (the freeze rule).
pub fn step(h: &mut Harness<'_, State>) {
    let t = Instant::now();
    h.step();
    assert!(
        t.elapsed() < Duration::from_secs(2),
        "a frame took {:?}",
        t.elapsed()
    );
    std::thread::sleep(Duration::from_millis(10));
}

pub fn app<'a>(h: &'a Harness<'_, State>) -> &'a App {
    h.state().as_ref().unwrap()
}

pub fn app_mut<'a>(h: &'a mut Harness<'_, State>) -> &'a mut App {
    h.state_mut().as_mut().unwrap()
}

pub fn until(h: &mut Harness<'_, State>, what: &str, mut done: impl FnMut(&App) -> bool) {
    let t = Instant::now();
    while !done(app(h)) {
        assert!(
            t.elapsed() < Duration::from_secs(30),
            "not within 30 s: {what}: {:?}",
            app(h).relay.snapshot(PHONE)
        );
        step(h);
    }
    for _ in 0..3 {
        step(h);
    }
}

pub fn steps(h: &mut Harness<'_, State>, n: usize) {
    for _ in 0..n {
        step(h);
    }
}

pub fn has_text(h: &Harness<'_, State>, part: &str) -> bool {
    h.query_all_by_label_contains(part).next().is_some()
}

pub fn click(h: &mut Harness<'_, State>, label: &str) {
    h.query_all_by_role_and_label(egui::accesskit::Role::Button, label)
        .next()
        .unwrap_or_else(|| panic!("no button {label:?}"))
        .click();
    steps(h, 3);
}

pub fn state_of(a: &App) -> Relay {
    axross_android_buddy::ui::relay::words_for(a, CARRIER).state
}

pub fn sealed_selected(a: &App) -> bool {
    a.selected
        .as_ref()
        .is_some_and(|k| axross_android_buddy::ui::wifi::security(a, &k.serial) == Security::Sealed)
}

pub fn goto(w: &mut World, tab: Tab) {
    let k = app(&w.h).selected.clone().unwrap();
    app_mut(&mut w.h).sessions.get_mut(&k).unwrap().tab = tab;
    steps(&mut w.h, 4);
}
