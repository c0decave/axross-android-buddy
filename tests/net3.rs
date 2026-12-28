//! Review net-3 (fix round 3), each finding against the fakes: N1 a TLS
//! port found by its address is TLS (mDNS off, a firewall, Bluetooth), N2
//! no plaintext port of an Android 11+ phone is connected, remembered or
//! reconnected without the last resort, N3 "TLS is impossible" is a finding
//! per phone and per link that expires, N4 an Android version that could not
//! be read is "unknown", N5 a server-made name is only a hint, N6/N7 the
//! companion's key forgotten on either side pairs again cleanly, N8 a
//! restart over the network says how to come back.
#![cfg(unix)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::ui::wifi::{self, WifiTab};
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeServer, MdnsMode, Phone};

const GUID: &str = "adb-R58M12345-AbCdEf";
const BY_NAME: &str = "adb-R58M12345-AbCdEf._adb-tls-connect._tcp";
const FRAME_WALL: Duration = Duration::from_millis(250);
const FRAME_CPU: Duration = Duration::from_millis(50);

fn thread_cpu() -> Duration {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: a valid timespec to write into, a clock id libc defines
    let r = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
    assert_eq!(r, 0);
    Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32)
}

/// This computer on 192.168.1.0/24 (what the reconnect asks of it).
fn lan() -> axross_android_buddy::hostnet::Snapshot {
    use axross_android_buddy::hostnet::{Iface, IfaceKind, Route, Snapshot};
    Snapshot {
        ifaces: vec![Iface {
            name: "wlan0".into(),
            label: String::new(),
            kind: IfaceKind::Wifi,
            addrs: vec![],
            gateway_serves: false,
            // (a network that can be told from another with the same numbers:
            // without a name or a router address it is "unknown", review
            // net-2 R5.2)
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

fn tmp(name: &str) -> PathBuf {
    let d = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join(format!("buddy-wifi-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// The program's log at trace level, for the whole binary.
fn logs() -> &'static PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let d = tmp("logs");
        // SAFETY: once, before any worker of this binary reads them
        unsafe {
            std::env::set_var("BUDDY_STATE_DIR", d.join("state"));
            std::env::set_var("BUDDY_CONFIG_DIR", d.join("config"));
        }
        axross_android_buddy::logfile::init(axross_android_buddy::logfile::Options {
            level: log::LevelFilter::Trace,
            stderr: false,
            paths: false,
            dir: Some(d.join("log")),
        })
        .unwrap();
        d.join("log")
    })
}

/// The network this computer is on is the process's (hostnet's override):
/// the tests that keep to the fakes' LAN share it, the one that moves the
/// computer elsewhere has it alone.
static NET: std::sync::RwLock<()> = std::sync::RwLock::new(());

#[allow(dead_code)]
enum NetGuard {
    Shared(std::sync::RwLockReadGuard<'static, ()>),
    Alone(std::sync::RwLockWriteGuard<'static, ()>),
}

struct Gui {
    ctx: egui::Context,
    app: App,
    frames: u32,
    _net: NetGuard,
    _turn: axross_android_buddy::hostnet::Turn,
}

impl Gui {
    fn new(f: &FakeServer, name: &str) -> Gui {
        Gui::build(f, name, false)
    }

    /// With the network to itself (it may move the computer).
    fn alone(f: &FakeServer, name: &str) -> Gui {
        Gui::build(f, name, true)
    }

    fn build(f: &FakeServer, name: &str, alone: bool) -> Gui {
        logs();
        let net = if alone {
            NetGuard::Alone(NET.write().unwrap_or_else(|e| e.into_inner()))
        } else {
            NetGuard::Shared(NET.read().unwrap_or_else(|e| e.into_inner()))
        };
        let turn = axross_android_buddy::hostnet::Turn::exclusive();
        // (the fakes' phones are at 192.168.1.x: this computer is on that
        // network, as far as the reconnect's check of a remembered address
        // asks - review wifi F1)
        axross_android_buddy::tlsprobe::set_override(
            "*",
            Some(axross_android_buddy::tlsprobe::Probe::Plain),
        );
        axross_android_buddy::hostnet::set_override(Some(lan()));
        let ctx = egui::Context::default();
        let home = tmp(name);
        let mut app = App::with_settings(
            &ctx,
            Adb::new(Server::new(f.addr).unwrap()),
            home.clone(),
            Default::default(),
        );
        app.settings_file = home.join("settings.json");
        let mut g = Gui {
            ctx,
            app,
            frames: 0,
            _net: net,
            _turn: turn,
        };
        for _ in 0..3 {
            g.run();
        }
        g
    }

    fn run(&mut self) -> (Duration, Duration) {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        };
        let t = Instant::now();
        let cpu = thread_cpu();
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
        (t.elapsed(), thread_cpu().saturating_sub(cpu))
    }

    fn frame(&mut self) {
        let (wall, cpu) = self.run();
        self.frames += 1;
        assert!(wall < FRAME_WALL, "frame {} took {wall:?}", self.frames);
        assert!(cpu < FRAME_CPU, "frame {} used {cpu:?} of CPU", self.frames);
        std::thread::sleep(Duration::from_millis(15));
    }

    fn until(&mut self, limit: Duration, what: &str, mut done: impl FnMut(&App) -> bool) {
        let t = Instant::now();
        while !done(&self.app) {
            assert!(
                t.elapsed() < limit,
                "not within {limit:?}: {what}\nstatus: {:?}\nlist: {:?}",
                self.app.wifi.status,
                self.app
                    .devices
                    .iter()
                    .map(|e| (&e.serial, &e.state))
                    .collect::<Vec<_>>()
            );
            self.frame();
        }
    }

    fn for_time(&mut self, d: Duration) {
        let t = Instant::now();
        while t.elapsed() < d {
            self.frame();
        }
    }

    fn listed(&self, serial: &str) -> bool {
        self.app
            .devices
            .iter()
            .any(|e| e.serial == serial && e.state.usable())
    }
}

fn phone(serial: &str) -> Arc<Mutex<Phone>> {
    let mut p = Phone::new("Pixel_8");
    p.props.insert("ro.serialno".into(), serial.into());
    p.props.insert("ro.build.version.sdk".into(), "29".into());
    Arc::new(Mutex::new(p))
}

fn status(app: &App) -> String {
    app.wifi
        .status
        .as_ref()
        .map(|s| s.0.clone())
        .unwrap_or_default()
}

/// A phone paired by its code and connected (the server's mDNS connect).
fn paired(f: &FakeServer, g: &mut Gui, code: &str) {
    f.open_pairing_code(GUID, 41001, code);
    wifi::open(&mut g.app);
    g.app.wifi.tab = WifiTab::Code;
    g.frame();
    g.app.wifi.pair_addr = "192.168.1.20:41001".into();
    g.app.wifi.pair_code = code.into();
    wifi::start_code_pairing(&mut g.app, &g.ctx.clone());
    assert!(g.app.wifi.pair_code.is_empty(), "the typed code is wiped");
    g.until(Duration::from_secs(20), "paired and connected", |a| {
        a.devices
            .iter()
            .any(|e| e.serial == BY_NAME && e.state.usable())
            && a.wifi.busy.is_none()
    });
}

use axross_android_buddy::doctor::{self, Action, Step};
use axross_android_buddy::jobs::DeviceKey;
use axross_android_buddy::netlink::detect::LinkKind;
use axross_android_buddy::nextstep::{self, Act, Msg};
use axross_android_buddy::tlsplan;
use axross_android_buddy::tlsprobe::{self, Probe};
use axross_android_buddy::ui::wifi::SdkRead;

fn phone_sdk(serial: &str, sdk: &str) -> Arc<Mutex<Phone>> {
    let p = phone(serial);
    p.lock()
        .unwrap()
        .props
        .insert("ro.build.version.sdk".into(), sdk.into());
    p
}

/// A phone in `adb tcpip` mode (it listens on 192.168.1.50:5555).
fn tcpip_phone(f: &FakeServer, serial: &str, sdk: &str) -> Arc<Mutex<Phone>> {
    let p = phone_sdk(serial, sdk);
    let id = f.add(serial, "device", p.clone());
    Adb::new(Server::new(f.addr).unwrap())
        .tcpip(
            &buddy_adb::Transport {
                serial: serial.into(),
                transport_id: Some(id),
            },
            5555,
            &buddy_adb::Ctl::timeout(Duration::from_secs(5)),
        )
        .unwrap();
    p
}

fn typed(g: &mut Gui, addr: &str) {
    g.app.wifi.connect_addr = addr.into();
    wifi::connect_typed(&mut g.app);
}

fn done(g: &mut Gui, what: &str) {
    g.until(Duration::from_secs(25), what, |a| {
        a.wifi.busy.is_none() && a.wifi.status.is_some()
    });
}

fn msg(g: &Gui) -> Option<Msg> {
    g.app.wifi.msg.clone()
}

// --- N1 -------------------------------------------------------------------------------------

/// A Wireless debugging address typed by hand is TLS when it answers STLS -
/// the server's mDNS does not have to list it (mDNS off, a firewall, a
/// Bluetooth link).
#[test]
fn tls_by_probe_when_mdns_is_off() {
    let f = FakeServer::start();
    f.set_mdns(MdnsMode::Off);
    f.wifi_phone(GUID, "192.168.1.20", 37123, phone_sdk("R58M12345", "34"));
    f.set_paired(GUID, true);
    let mut g = Gui::new(&f, "n1-probe");
    tlsprobe::set_override("192.168.1.20:37123", Some(Probe::Tls));
    typed(&mut g, "192.168.1.20:37123");
    done(&mut g, "connected by address");
    tlsprobe::set_override("192.168.1.20:37123", None);
    assert!(g.listed("192.168.1.20:37123"), "{}", status(&g.app));
    assert!(
        !g.app.wifi.status.as_ref().unwrap().1,
        "no error: {}",
        status(&g.app)
    );
    let o = &g.app.wifi.origin["192.168.1.20:37123"];
    assert!(o.reached.tls, "the probe is the signal");
    assert_eq!(
        wifi::security(&g.app, "192.168.1.20:37123"),
        axross_android_buddy::linksec::Security::Wireless
    );
}

/// The doctor's recommended path with a firewall or mDNS off - "connect by
/// address" - ends as TLS, not as a plaintext transport behind a card.
#[test]
fn the_doctors_connect_by_address_ends_as_tls() {
    let f = FakeServer::start();
    f.set_mdns(MdnsMode::Off);
    f.wifi_phone(GUID, "192.168.1.20", 37124, phone_sdk("R58M12345", "34"));
    f.set_paired(GUID, true);
    let mut g = Gui::new(&f, "n1-doctor");
    tlsprobe::set_override("192.168.1.20:37124", Some(Probe::Tls));
    wifi::open(&mut g.app);
    axross_android_buddy::ui::doctor::open_for(&mut g.app, None);
    g.app.wifi.doctor.addr = "192.168.1.20:37124".into();
    g.until(Duration::from_secs(20), "the reading", |a| {
        a.wifi.doctor.diagnosis.is_some()
            && a.wifi
                .doctor
                .facts
                .as_ref()
                .is_some_and(|f| f.target.is_some())
    });
    let d = g.app.wifi.doctor.diagnosis.clone().unwrap();
    let connect = d.steps.iter().find_map(|s| match s {
        Step::Do {
            action: a @ Action::Connect(_),
            ..
        } => Some(a.clone()),
        _ => None,
    });
    let connect = connect.unwrap_or_else(|| panic!("a connect button: {d:?}"));
    axross_android_buddy::ui::doctor::run_action(&mut g.app, &connect);
    done(&mut g, "the doctor's connect");
    tlsprobe::set_override("192.168.1.20:37124", None);
    assert!(g.listed("192.168.1.20:37124"), "{}", status(&g.app));
    assert_eq!(
        wifi::security(&g.app, "192.168.1.20:37124"),
        axross_android_buddy::linksec::Security::Wireless,
        "the button ends as TLS"
    );
    assert!(!wifi::security(&g.app, "192.168.1.20:37124").plain());
}

// --- N2 -------------------------------------------------------------------------------------

/// Android 14, a plaintext port typed: refused, disconnected, not
/// remembered, and the next step is Wireless debugging (or the doctor).
#[test]
fn a_typed_plaintext_port_of_an_android_14_phone_is_refused() {
    let f = FakeServer::start();
    let _p = tcpip_phone(&f, "R58M12345", "34");
    let mut g = Gui::new(&f, "n2-refuse");
    typed(&mut g, "192.168.1.50:5555");
    done(&mut g, "the refusal");
    let t = status(&g.app);
    assert!(g.app.wifi.status.as_ref().unwrap().1, "{t}");
    assert!(t.starts_with(tlsplan::PLAIN_REFUSED), "{t}");
    assert!(t.contains("Wireless debugging"), "{t}");
    let m = msg(&g).expect("a message with steps");
    assert!(matches!(m, Msg::PlainRefused(_)), "{m:?}");
    assert!(m.steps().contains(&nextstep::Step::Do(Act::Doctor)));
    assert!(
        g.app.settings.wifi_phones.is_empty(),
        "nothing remembered: {:?}",
        g.app.settings.wifi_phones
    );
    g.until(Duration::from_secs(10), "disconnected again", |a| {
        !a.devices.iter().any(|e| e.serial == "192.168.1.50:5555")
    });
    // and it stays refused: no reconnect of its own
    g.for_time(Duration::from_secs(3));
    assert!(!g.listed("192.168.1.50:5555"));
}

/// An Android 10 phone's plaintext port is the last resort by Android: it
/// connects, is remembered AS plaintext (not as TLS), and is not
/// reconnected by itself without the phone's opt-in.
#[test]
fn a_typed_plaintext_port_is_remembered_as_plaintext_and_not_reconnected_by_itself() {
    let f = FakeServer::start();
    let p = tcpip_phone(&f, "R58M12345", "29");
    let mut g = Gui::new(&f, "n2-remember");
    typed(&mut g, "192.168.1.50:5555");
    done(&mut g, "connected");
    assert!(g.listed("192.168.1.50:5555"), "{}", status(&g.app));
    let k = g.app.settings.wifi_phones[0].clone();
    assert!(k.tcpip, "stored as plaintext: {k:?}");
    assert!(!k.plain_ok, "no opt-in was given");
    drop_link(&f, "192.168.1.50:5555");
    g.until(Duration::from_secs(10), "dropped", |a| {
        !a.devices.iter().any(|e| e.serial == "192.168.1.50:5555")
    });
    // (what a dropped transport left of what was learnt goes with it)
    g.app.wifi.origin.clear();
    let n = g.app.wifi.tries("R58M12345");
    g.for_time(Duration::from_secs(5));
    assert!(g.app.wifi.tries("R58M12345") > n, "it is tried");
    assert!(!g.listed("192.168.1.50:5555"), "not without the opt-in");

    // an entry from before the mark existed (tcpip false, no Android
    // version) of a phone that is Android 14 now: the connect is checked
    // again, every time, and refused
    p.lock()
        .unwrap()
        .props
        .insert("ro.build.version.sdk".into(), "34".into());
    {
        let x = &mut g.app.settings.wifi_phones[0];
        x.tcpip = false;
        x.sdk = None;
        x.plain_ok = false;
    }
    // (the connect may be seen for a moment before the check refuses it;
    // what must never exist is the accepted transport: an origin)
    let n = g.app.wifi.tries("R58M12345");
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(8) {
        g.frame();
        assert!(
            !g.app.wifi.origin.contains_key("192.168.1.50:5555"),
            "an Android 14 phone's plaintext port was taken by itself"
        );
    }
    assert!(g.app.wifi.tries("R58M12345") > n, "it was tried");
    assert!(
        g.app.settings.wifi_phones[0].sdk.is_none(),
        "nothing was changed"
    );
}

fn drop_link(f: &FakeServer, serial: &str) {
    let addr = f.addr;
    let serial = serial.to_owned();
    std::thread::spawn(move || {
        Adb::new(Server::new(addr).unwrap())
            .disconnect(&serial, &buddy_adb::Ctl::timeout(Duration::from_secs(5)))
            .unwrap();
    })
    .join()
    .unwrap();
}

// --- N3 -------------------------------------------------------------------------------------

#[test]
fn a_finding_is_per_phone_per_link_and_expires() {
    let f = FakeServer::start();
    let mut g = Gui::new(&f, "n3-store");
    let w = &mut g.app.wifi;
    let now = Instant::now();
    w.tls_absent.insert(
        ("PHONE-A".into(), LinkKind::BluetoothNet),
        (now, "x".into()),
    );
    assert!(w.tls_absent_for("PHONE-A", LinkKind::BluetoothNet));
    assert!(
        !w.tls_absent_for("PHONE-B", LinkKind::BluetoothNet),
        "another phone"
    );
    assert!(
        !w.tls_absent_for("PHONE-A", LinkKind::Hotspot),
        "another link"
    );
    let old = now - tlsplan::ABSENCE_TTL - Duration::from_secs(1);
    w.tls_absent.insert(
        ("PHONE-A".into(), LinkKind::BluetoothNet),
        (old, "x".into()),
    );
    assert!(
        !w.tls_absent_for("PHONE-A", LinkKind::BluetoothNet),
        "it expired"
    );
    assert!(w.absent_links("PHONE-A").is_empty());
}

fn bluetooth() -> axross_android_buddy::hostnet::Snapshot {
    use axross_android_buddy::hostnet::{Iface, IfaceKind, Route, Snapshot};
    Snapshot {
        ifaces: vec![Iface {
            name: "bnep0".into(),
            label: String::new(),
            kind: IfaceKind::Bluetooth,
            addrs: vec![],
            gateway_serves: false,
            ssid: None,
        }],
        routes: vec![Route {
            iface: "bnep0".into(),
            dest: "192.168.44.0".parse().unwrap(),
            prefix: 24,
            gateway: None,
        }],
        ..Default::default()
    }
}

/// What a reading shows is stored for the phone it was about, on the link
/// it was read on - an address that answered "nothing listens" is a
/// finding; nothing read is not.
#[test]
fn the_doctor_stores_what_it_found_for_this_phone_on_this_link_only() {
    let f = FakeServer::start();
    f.set_mdns(MdnsMode::Off);
    let mut g = Gui::alone(&f, "n3-doctor");
    axross_android_buddy::hostnet::set_override(Some(bluetooth()));
    wifi::open(&mut g.app);
    // nothing to read (mDNS off, no address): not checked - no finding, and
    // the older way is not offered; the step says what to type
    axross_android_buddy::ui::doctor::open_for_subject(&mut g.app, None, Some("R58M12345".into()));
    g.until(Duration::from_secs(20), "a reading", |a| {
        a.wifi.doctor.diagnosis.is_some()
    });
    assert!(
        g.app.wifi.tls_absent.is_empty(),
        "no finding from no reading"
    );
    // (without an address the link is the default one: the check on the
    // phone's own network needs an address to place the link)
    // an address that was asked and answered "nothing listens": a finding
    tlsprobe::set_override("192.168.44.1:37999", Some(Probe::Refused));
    g.app.wifi.doctor.addr = "192.168.44.1:37999".into();
    g.app.wifi.doctor.diagnosis = None;
    g.app.wifi.doctor.want_read = true;
    g.until(Duration::from_secs(20), "the second reading", |a| {
        a.wifi.doctor.diagnosis.is_some()
    });
    tlsprobe::set_override("192.168.44.1:37999", None);
    assert!(
        g.app
            .wifi
            .tls_absent_for("R58M12345", LinkKind::BluetoothNet),
        "stored for the phone and the link: {:?}",
        g.app.wifi.tls_absent.keys().collect::<Vec<_>>()
    );
    assert!(!g.app.wifi.tls_absent_for("OTHER", LinkKind::BluetoothNet));
    assert!(!g.app.wifi.tls_absent_for("R58M12345", LinkKind::Wifi));
    let d = g.app.wifi.doctor.diagnosis.clone().unwrap();
    assert!(
        d.steps.iter().any(|s| matches!(
            s,
            Step::Do {
                action: Action::OlderWay,
                ..
            }
        )),
        "the finding offers the older way: {d:?}"
    );
    // an address that did not answer at all is no finding
    g.app.wifi.tls_absent.clear();
    tlsprobe::set_override("192.168.44.1:37998", Some(Probe::Unreachable("x".into())));
    g.app.wifi.doctor.addr = "192.168.44.1:37998".into();
    g.app.wifi.doctor.diagnosis = None;
    g.app.wifi.doctor.want_read = true;
    g.until(Duration::from_secs(20), "the third reading", |a| {
        a.wifi.doctor.diagnosis.is_some()
    });
    tlsprobe::set_override("192.168.44.1:37998", None);
    axross_android_buddy::hostnet::set_override(None);
    assert!(g.app.wifi.tls_absent.is_empty(), "silence is not a finding");
}

// --- N4 -------------------------------------------------------------------------------------

/// A plaintext port of a phone whose Android could not be read is neither
/// "new" nor "old": refused, with the way to read it (a cable) or to say it.
#[test]
fn an_unreadable_android_version_is_unknown_with_a_way_out() {
    let f = FakeServer::start();
    let p = tcpip_phone(&f, "R58M12345", "29");
    p.lock().unwrap().props.remove("ro.build.version.sdk");
    let mut g = Gui::new(&f, "n4-typed");
    typed(&mut g, "192.168.1.50:5555");
    done(&mut g, "the refusal");
    let t = status(&g.app);
    assert!(t.starts_with(tlsplan::SDK_UNKNOWN), "{t}");
    assert!(t.contains("cable"), "{t}");
    let m = msg(&g).unwrap();
    assert!(matches!(m, Msg::SdkUnknown(_)), "{m:?}");
    assert!(m.steps().contains(&nextstep::Step::Do(Act::OlderWay)));
    assert!(g.app.settings.wifi_phones.is_empty());
    // the user's word for the version - Android 10 or older - connects it
    wifi::run_act(&mut g.app, Act::ConfirmOld);
    done(&mut g, "connected on the user's word");
    g.until(Duration::from_secs(10), "listed", |a| {
        a.devices
            .iter()
            .any(|e| e.serial == "192.168.1.50:5555" && e.state.usable())
    });
    assert!(wifi::security(&g.app, "192.168.1.50:5555").plain());
    assert!(
        g.app.settings.wifi_phones[0].tcpip && !g.app.settings.wifi_phones[0].plain_ok,
        "remembered as plaintext, no opt-in"
    );
}

/// The older-way card: a version that cannot be read is shown as such (with
/// "Try again"), and the user's word - Android 10 or older - opens the
/// opt-in; the switch then works.
#[test]
fn the_older_way_card_retries_and_takes_the_users_word_for_the_version() {
    let f = FakeServer::start();
    let p = phone_sdk("R58M12345", "");
    f.add("R58M12345", "device", p.clone());
    let mut g = Gui::new(&f, "n4-card");
    g.until(Duration::from_secs(10), "the USB phone opened", |a| {
        a.selected
            .as_ref()
            .and_then(|k| a.sessions.get(k))
            .is_some_and(|s| s.device.is_some())
    });
    wifi::open(&mut g.app);
    g.app.wifi.tab = WifiTab::Tcpip;
    g.until(Duration::from_secs(20), "the read failed twice", |a| {
        a.wifi.sdk_of.get("R58M12345") == Some(&SdkRead::Failed)
    });
    // the user says so: Android 10 or older - the card now offers the opt-in
    g.app
        .wifi
        .sdk_of
        .insert("R58M12345".into(), SdkRead::Claimed(29));
    g.app.wifi.plain_optin.insert("R58M12345".into());
    wifi::switch_tcpip(&mut g.app);
    g.until(Duration::from_secs(30), "connected", |a| {
        a.wifi.busy.is_none()
            && a.devices
                .iter()
                .any(|e| e.serial == "192.168.1.50:5555" && e.state.usable())
    });
    let k = &g.app.settings.wifi_phones[0];
    assert!(k.tcpip && k.plain_ok, "{k:?}");
}

// --- N5 -------------------------------------------------------------------------------------

/// A paired phone, reached by its server-made name (the pairing's own
/// connect), then its origin taken away as if this run had not made the
/// connection - the state of a transport the server made by itself.
fn named_without_origin(f: &FakeServer, g: &mut Gui) {
    let p = phone_sdk("R58M12345", "34");
    p.lock().unwrap().android_id = "aaaabbbbccccdddd".into();
    f.wifi_phone(GUID, "192.168.1.20", 37123, p);
    paired(f, g, "123456");
    g.app.wifi.origin.remove(BY_NAME);
}

/// The server-made name is public: it starts the check, it is not the
/// check. A look-alike (another Android ID) with the name stays "Is this
/// your phone?".
#[test]
fn a_server_made_name_is_a_hint_not_the_proof() {
    let f = FakeServer::start();
    let mut g = Gui::new(&f, "n5-impostor");
    named_without_origin(&f, &mut g);
    // what is remembered of the phone is another Android ID than the one
    // that answers under the name now
    g.app.settings.wifi_phones[0].proof = axross_android_buddy::wifi::proof_of("1111222233334444");
    assert!(
        !wifi::trusted(&g.app, BY_NAME),
        "the name alone is no proof"
    );
    assert_eq!(wifi::gate(&g.app, BY_NAME), wifi::Gate::Unverified);
    g.for_time(Duration::from_secs(3));
    assert!(!wifi::trusted(&g.app, BY_NAME), "the check failed");
    assert_eq!(wifi::gate(&g.app, BY_NAME), wifi::Gate::Unverified);
}

#[test]
fn a_server_made_name_is_verified_by_the_checks_not_by_the_name() {
    let f = FakeServer::start();
    let mut g = Gui::new(&f, "n5-real");
    named_without_origin(&f, &mut g);
    assert!(!wifi::trusted(&g.app, BY_NAME), "not before the check");
    assert_eq!(wifi::gate(&g.app, BY_NAME), wifi::Gate::Unverified);
    g.until(Duration::from_secs(25), "checked and trusted", |a| {
        wifi::trusted(a, BY_NAME)
    });
    assert_eq!(wifi::gate(&g.app, BY_NAME), wifi::Gate::Open);
    assert!(g.app.wifi.origin[BY_NAME].verified);
}

// --- N6, N7 ---------------------------------------------------------------------------------

static KEYS: Mutex<()> = Mutex::new(());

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

struct World {
    g: Gui,
    key: DeviceKey,
    phone: Arc<Mutex<Phone>>,
}

/// A tcpip phone of Android 10 with a companion that holds a computer's key
/// like the real one (a paired phone serves only its sealed channel), the
/// window connected to it over the network, the companion's key made.
fn companion_world(f: &FakeServer, name: &str, pin_here: bool) -> World {
    use buddy_companion::secure;
    logs();
    // (the policy registry is the process's: nothing of an earlier test)
    buddy_companion::secure::set_policy("192.168.1.50:5555", None);
    buddy_companion::secure::set_enforcing(false);
    let key = buddy_key();
    let ident = buddy_fake::FakeIdentity::ed25519();
    let mut p = Phone::new("Pixel_8").with_companion(buddy_fake::FakeCompanion {
        identity: Some(ident),
        enforce_pin: true,
        ..buddy_fake::FakeCompanion::new()
    });
    p.props.insert("ro.serialno".into(), "R58M12345".into());
    p.props.insert("ro.build.version.sdk".into(), "29".into());
    let p = Arc::new(Mutex::new(p));
    let id = f.add("R58M12345", "device", p.clone());
    Adb::new(Server::new(f.addr).unwrap())
        .tcpip(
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
    // paired once, over the cable's plain session
    let adb = Adb::new(Server::new(f.addr).unwrap());
    let dev = buddy_device::Device::open(
        &adb,
        &buddy_adb::Transport {
            serial: "R58M12345".into(),
            transport_id: Some(back),
        },
        &buddy_adb::Ctl::timeout(Duration::from_secs(5)),
    )
    .unwrap();
    let trust = buddy_companion::setup::Trust {
        allow_unpinned: true,
        allow_debug: false,
        accept: None,
    };
    let inst = buddy_companion::setup::find(&dev, trust).unwrap();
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
    let mut g = Gui::new(f, name);
    if pin_here {
        g.app
            .settings
            .companion_pins
            .insert("R58M12345".into(), pin);
    }
    typed(&mut g, "192.168.1.50:5555");
    g.until(Duration::from_secs(20), "connected", |a| {
        a.wifi.busy.is_none() && a.devices.iter().any(|e| e.serial == "192.168.1.50:5555")
    });
    let dk = g
        .app
        .devices
        .iter()
        .find(|e| e.serial == "192.168.1.50:5555")
        .map(DeviceKey::of)
        .unwrap();
    g.app.selected = Some(dk.clone());
    g.until(Duration::from_secs(10), "opened", |a| {
        a.sessions.get(&dk).is_some_and(|s| s.device.is_some())
    });
    g.for_time(Duration::from_millis(300));
    World {
        g,
        key: dk,
        phone: p,
    }
}

fn trust() -> buddy_companion::setup::Trust {
    buddy_companion::setup::Trust {
        allow_unpinned: true,
        allow_debug: false,
        accept: None,
    }
}

fn start_pairing(w: &mut World) {
    let key = std::sync::Arc::new(
        buddy_companion::secure::BuddyKey::from_pkcs8(buddy_key().to_pkcs8()).unwrap(),
    );
    let dev = w.g.app.sessions[&w.key].device.clone().unwrap();
    let jobs = w.g.app.jobs.clone();
    w.g.app
        .sessions
        .get_mut(&w.key)
        .unwrap()
        .companion
        .start_pairing(&jobs, &w.key, &dev, trust(), key);
}

/// Runs a pairing to its end as the user would: the numbers compared, yes
/// here, yes on the phone (the fake's user confirms).
fn pair_to_the_end(w: &mut World) -> Result<(), String> {
    use axross_android_buddy::ui::companion_tab::Pairing;
    start_pairing(w);
    let k = w.key.clone();
    w.g.until(Duration::from_secs(25), "the number or a failure", |a| {
        let c = &a.sessions[&k].companion;
        matches!(c.pair, Pairing::Compare { .. }) || c.note.as_ref().is_some_and(|n| n.1)
    });
    let c = &w.g.app.sessions[&k].companion;
    if let Pairing::Compare { sas, answer, .. } = &c.pair {
        let shown = w
            .phone
            .lock()
            .unwrap()
            .companion
            .as_ref()
            .unwrap()
            .shown_sas
            .clone();
        assert_eq!(shown.as_deref(), Some(sas.as_str()), "the same number");
        answer.send(true).unwrap();
        w.g.until(Duration::from_secs(25), "the end", |a| {
            let c = &a.sessions[&k].companion;
            matches!(c.pair, Pairing::Idle) && c.note.is_some()
        });
    }
    let (t, err) = w.g.app.sessions[&k].companion.note.clone().unwrap();
    if err { Err(t) } else { Ok(()) }
}

fn paired_buddy_is(w: &World) -> bool {
    w.phone
        .lock()
        .unwrap()
        .companion
        .as_ref()
        .unwrap()
        .paired_buddy
        .is_some()
}

/// Forgetting the key here tells the phone too (over the sealed channel):
/// nothing is left half-forgotten, and the pairing that follows is clean.
#[test]
fn forgetting_the_key_here_forgets_it_on_the_phone_and_pairs_again() {
    let _k = KEYS.lock().unwrap_or_else(|e| e.into_inner());
    let f = FakeServer::start();
    let mut w = companion_world(&f, "n6-forget", true);
    assert!(paired_buddy_is(&w));
    let dev = w.g.app.sessions[&w.key].device.clone().unwrap();
    axross_android_buddy::companion_status::forget(&w.g.app.jobs, w.key.clone(), dev, trust());
    let t = Instant::now();
    while paired_buddy_is(&w) {
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "the phone was not told"
        );
        w.g.frame();
    }
    // (the window drops its pin when the tab shows the news)
    w.g.app.sessions.get_mut(&w.key).unwrap().tab = axross_android_buddy::ui::Tab::Companion;
    let k = w.key.clone();
    let t = Instant::now();
    while !w.g.app.settings.companion_pins.is_empty() {
        let s = &w.g.app.sessions[&k];
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "the pin was not dropped: identity {:?}, probe {}, note {:?}",
            s.identity.as_ref().map(|i| i.serialno.clone()),
            s.companion.probe.is_some(),
            s.companion.note
        );
        w.g.frame();
    }
    // pairing again: clean on both sides
    pair_to_the_end(&mut w).expect("paired again");
    assert!(paired_buddy_is(&w));
}

/// The phone forgot this program's key (its own screen): the exchange fails
/// ("does not know this program's key"), and Pair again - which used to be
/// refused - works: a plain session pairs a phone that holds no key.
#[test]
fn a_phone_that_forgot_the_key_pairs_again() {
    let _k = KEYS.lock().unwrap_or_else(|e| e.into_inner());
    let f = FakeServer::start();
    let mut w = companion_world(&f, "n6-phone-forgot", true);
    w.phone
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .paired_buddy = None;
    w.g.for_time(Duration::from_millis(400));
    pair_to_the_end(&mut w).expect("paired again");
    assert!(paired_buddy_is(&w));
}

/// This program no longer holds the phone's key but the phone holds this
/// program's: the pairing is refused, and the steps say to forget it on the
/// phone (and a button pairs again after).
#[test]
fn a_phone_that_holds_a_key_this_program_forgot_says_how_to_clear_it() {
    let _k = KEYS.lock().unwrap_or_else(|e| e.into_inner());
    let f = FakeServer::start();
    let mut w = companion_world(&f, "n6-holds", false);
    let r = pair_to_the_end(&mut w);
    let e = r.expect_err("a phone that holds a key refuses a plain pairing");
    assert!(e.contains("paired with a computer's key"), "{e}");
    let m = w.g.app.sessions[&w.key].companion.pair_msg.clone().unwrap();
    assert_eq!(m, Msg::PhoneHoldsKey);
    let steps = m.steps();
    assert!(steps.contains(&nextstep::Step::Do(Act::PairKey)));
    assert!(
        steps.iter().any(
            |s| matches!(s, nextstep::Step::Say(t) if t.contains("Forget the paired computer"))
        ),
        "the instruction for the phone: {steps:?}"
    );
    // on the phone: forgotten - the same button now works
    w.phone
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .paired_buddy = None;
    pair_to_the_end(&mut w).expect("clean after the phone forgot");
}

/// Both hold their keys (a re-pair after a key was changed, or just
/// again): "Pair again" goes over the sealed session, which the phone
/// takes - it used to be refused with "forget on the phone first".
#[test]
fn pair_again_over_the_sealed_channel_works() {
    let _k = KEYS.lock().unwrap_or_else(|e| e.into_inner());
    let f = FakeServer::start();
    let mut w = companion_world(&f, "n7-again", true);
    let before = w
        .phone
        .lock()
        .unwrap()
        .companion
        .as_ref()
        .unwrap()
        .sealed_sessions;
    pair_to_the_end(&mut w).expect("paired again");
    let after = w
        .phone
        .lock()
        .unwrap()
        .companion
        .as_ref()
        .unwrap()
        .sealed_sessions;
    assert!(after > before, "it went over the sealed channel");
}

/// A cancelled pairing: back to idle at once, with the way to go on, and the
/// late words of the old one are not taken for the next.
#[test]
fn a_pairing_can_be_cancelled_and_its_late_answers_are_ignored() {
    use axross_android_buddy::ui::companion_tab::Pairing;
    let _k = KEYS.lock().unwrap_or_else(|e| e.into_inner());
    let f = FakeServer::start();
    let mut w = companion_world(&f, "n8-cancel", true);
    start_pairing(&mut w);
    let k = w.key.clone();
    w.g.until(Duration::from_secs(25), "the number", |a| {
        matches!(a.sessions[&k].companion.pair, Pairing::Compare { .. })
    });
    w.g.app
        .sessions
        .get_mut(&k)
        .unwrap()
        .companion
        .cancel_pairing(None);
    assert!(matches!(w.g.app.sessions[&k].companion.pair, Pairing::Idle));
    w.g.for_time(Duration::from_secs(2));
    assert!(matches!(w.g.app.sessions[&k].companion.pair, Pairing::Idle));
    let n = w.g.app.sessions[&k].companion.note.clone().unwrap();
    assert!(n.0.starts_with("Cancelled"), "{n:?}");
}

// --- N8 -------------------------------------------------------------------------------------

/// A system restart over the network, against the fake: the phone is told
/// to restart, its transport goes (as a real phone's does), and the window
/// says it was the restart, with the way back - Wireless debugging may be
/// off after it.
#[test]
fn a_restart_over_the_network_says_how_to_come_back() {
    let f = FakeServer::start();
    let p = tcpip_phone(&f, "R58M12345", "29");
    let mut g = Gui::new(&f, "n8-reboot");
    typed(&mut g, "192.168.1.50:5555");
    done(&mut g, "connected");
    let dk = g
        .app
        .devices
        .iter()
        .find(|e| e.serial == "192.168.1.50:5555")
        .map(DeviceKey::of)
        .unwrap();
    g.app.selected = Some(dk.clone());
    g.until(Duration::from_secs(10), "opened", |a| {
        a.sessions.get(&dk).is_some_and(|s| s.device.is_some())
    });
    // (the link's question answered, as the user did on the Tools page: a
    // restart is asked on a phone that was accepted - review net-9 R9-1)
    wifi::acknowledge(&mut g.app, "192.168.1.50:5555");
    g.frame();
    g.app.open_ask(
        &dk,
        (
            "Restart the phone".into(),
            "Restart into: System.".into(),
            "Restart".into(),
            axross_android_buddy::ui::AskAction::Reboot(buddy_adb::RebootTarget::System),
        ),
    );
    g.frame();
    g.app.ask_yes();
    g.until(Duration::from_secs(10), "the phone was told", |_| {
        !p.lock().unwrap().reboots.is_empty()
    });
    // what a real phone does: its transport is gone
    let id = f.transport_of("192.168.1.50:5555").unwrap();
    f.remove(id);
    g.until(Duration::from_secs(20), "the restart is said", |a| {
        a.wifi.msg == Some(Msg::RestartedOverNetwork)
    });
    assert!(g.app.wifi.open, "the window with the way back is open");
    assert_eq!(g.app.wifi.tab, WifiTab::Known);
    let steps = Msg::RestartedOverNetwork.steps();
    assert!(steps.contains(&nextstep::Step::Do(Act::KnownPhones)));
    assert!(steps.contains(&nextstep::Step::Say(nextstep::AFTER_RESTART_HINT.into())));
    assert!(nextstep::AFTER_RESTART_HINT.contains("Wireless debugging"));
}

#[test]
fn the_pair_flow_failures_have_steps() {
    // (the window's own: a failed code is a Msg with the doctor beside it)
    let m = nextstep::classify_connect("Not connected: the connection failed: refused");
    assert!(m.steps().contains(&nextstep::Step::Do(Act::Doctor)));
    let _ = doctor::Cause::Ready;
}

// --- net-5 R5-4, R5-5 -----------------------------------------------------------------------

/// R5-5: the probe and the server's own connect are two connections. A peer
/// that says STLS to one and not the other is not "TLS": it is asked twice,
/// around the server's connect, and both must say STLS.
#[test]
fn a_peer_that_says_stls_once_and_plain_the_next_time_is_not_tls() {
    let f = FakeServer::start();
    f.set_mdns(MdnsMode::Off);
    f.wifi_phone(GUID, "192.168.1.20", 37125, phone_sdk("R58M12345", "34"));
    f.set_paired(GUID, true);
    let mut g = Gui::new(&f, "r55-flip");
    tlsprobe::set_override_sequence("192.168.1.20:37125", vec![Probe::Tls, Probe::Plain]);
    tlsprobe::set_override("192.168.1.20:37125", Some(Probe::Plain));
    typed(&mut g, "192.168.1.20:37125");
    done(&mut g, "the answer");
    tlsprobe::set_override("192.168.1.20:37125", None);
    let t = status(&g.app);
    assert!(
        t.starts_with(tlsplan::PLAIN_REFUSED),
        "an Android 14 phone that flips is refused as plain: {t}"
    );
    assert!(g.app.settings.wifi_phones.is_empty());
}

/// The label says what the "TLS" of an address rests on.
#[test]
fn an_address_is_called_tls_by_what_it_answered_not_by_encrypted_alone() {
    let (m, why) = axross_android_buddy::linksec::tls_mark("192.168.1.20:37125");
    assert!(m.contains("answered STLS"), "{m}");
    assert!(why.contains("peer's word"));
    let (m, _) = axross_android_buddy::linksec::tls_mark(BY_NAME);
    assert_eq!(m, "adb, announced as Wireless debugging");
}

fn want(stored: Option<u32>, seen: bool, claim: Option<u32>) -> axross_android_buddy::wifi::Expect {
    axross_android_buddy::wifi::Expect {
        stored_sdk: stored,
        tls_seen: seen,
        sdk_claim: claim,
        ..Default::default()
    }
}

/// R5-4: what the peer says of its Android never lowers what is known.
#[test]
fn a_self_reported_old_android_does_not_open_plaintext_for_a_phone_seen_with_tls() {
    use axross_android_buddy::wifi::effective_sdk;
    // a phone nothing is known of: its word stands (the card says so)
    assert_eq!(
        effective_sdk(Some(29), &want(None, false, None)),
        Ok(Some(29))
    );
    assert_eq!(
        effective_sdk(None, &want(None, false, Some(29))),
        Ok(Some(29))
    );
    // seen with TLS, or as Android 11+: a lower report is refused with the cable step
    for w in [want(None, true, None), want(Some(34), false, None)] {
        let e = effective_sdk(Some(29), &w).unwrap_err();
        assert!(e.starts_with(tlsplan::PLAIN_REFUSED), "{e}");
        assert!(e.contains("cable"), "{e}");
    }
    // the user's "it is Android 10" does not outweigh a phone seen with TLS
    assert_eq!(
        effective_sdk(None, &want(None, true, Some(29))),
        Ok(Some(30))
    );
    assert_eq!(
        effective_sdk(None, &want(Some(34), false, None)),
        Ok(Some(34))
    );
    assert_eq!(
        effective_sdk(Some(35), &want(Some(34), true, None)),
        Ok(Some(35))
    );
}

/// ... end to end: a known phone (Android 14, seen with TLS) whose address
/// is answered by a plain port that says "Android 10" is disconnected, not
/// accepted.
#[test]
fn a_plain_port_that_claims_android_10_at_a_known_phones_address_is_refused() {
    let f = FakeServer::start();
    let _p = tcpip_phone(&f, "R58M12345", "29");
    let _g = Gui::new(&f, "r54-known");
    let addr = f.addr;
    // (a worker's call: the window's thread may not block on adb)
    std::thread::spawn(move || {
        let adb = Adb::new(Server::new(addr).unwrap());
        let cancel = buddy_adb::Cancel::new();
        let r = axross_android_buddy::wifi::connect_checked(
            &adb,
            "192.168.1.50:5555",
            &want(Some(34), true, None),
            &cancel,
        );
        let e = r.unwrap_err();
        assert!(e.starts_with(tlsplan::PLAIN_REFUSED), "{e}");
        // and a phone nothing is known of is let in on its word (Android 10 has no TLS)
        let r = axross_android_buddy::wifi::connect_checked(
            &adb,
            "192.168.1.50:5555",
            &want(None, false, None),
            &cancel,
        );
        assert!(r.is_ok(), "{r:?}");
    })
    .join()
    .unwrap();
}
