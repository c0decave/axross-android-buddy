//! Wireless debugging in the window against the fake server, frame by frame
//! (the freeze rule's budgets on every frame): pairing by code (a wrong
//! code, then the right one) and by QR code (one pairing per code, a wrong
//! password, an old code not used again), the server's mDNS off, connect
//! and the user's disconnect (not reconnected), a Wi-Fi drop reconnected
//! and the selection following, an address change found by the phone's ID,
//! a service that vanishes and comes back, a hanging pairing cancelled by
//! closing, `adb tcpip` and back to USB, another phone at a known address,
//! and the log: no code, no password, no address.
#![cfg(unix)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::ui::wifi::{self, RowAction, WifiTab};
use axross_android_buddy::wifi::KnownPhone;
use buddy_adb::wifi::MdnsStatus;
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

struct Gui {
    ctx: egui::Context,
    app: App,
    frames: u32,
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
        // (the network this computer is on is the process's, and every
        // test here writes it - the override below - so each takes the lock
        // alone: a shared holder may not write one, review net-9 R8-8)
        let _ = alone;
        let turn = axross_android_buddy::hostnet::Turn::exclusive();
        // (the fakes' phones are at 192.168.1.x: this computer is on that
        // network, as far as the reconnect's check of a remembered address
        // asks - review wifi F1)
        // (the fakes' tcpip ports answer plain adb: no network probe needed)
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

#[test]
fn a_wrong_code_then_the_right_one() {
    let f = FakeServer::start();
    f.wifi_phone(GUID, "192.168.1.20", 37123, phone("R58M12345"));
    f.open_pairing_code(GUID, 41001, "123456");
    let mut g = Gui::new(&f, "code");
    wifi::open(&mut g.app);
    g.app.wifi.tab = WifiTab::Code;
    g.frame();
    // not an address: said, nothing sent
    g.app.wifi.pair_addr = "192.168.1.20".into();
    g.app.wifi.pair_code = "123456".into();
    wifi::start_code_pairing(&mut g.app, &g.ctx.clone());
    assert!(status(&g.app).contains("port"), "{}", status(&g.app));
    // a wrong code: said in words, the code field empty again
    g.app.wifi.pair_addr = "192.168.1.20:41001".into();
    g.app.wifi.pair_code = "654321".into();
    wifi::start_code_pairing(&mut g.app, &g.ctx.clone());
    assert!(g.app.wifi.pair_code.is_empty());
    g.until(Duration::from_secs(10), "the wrong code said", |a| {
        a.wifi.busy.is_none() && a.wifi.status.as_ref().is_some_and(|s| s.1)
    });
    assert!(status(&g.app).contains("wrong code"), "{}", status(&g.app));
    assert!(!f.is_paired(GUID));
    // the right one
    g.app.wifi.pair_code = "123 456".into();
    wifi::start_code_pairing(&mut g.app, &g.ctx.clone());
    g.until(Duration::from_secs(20), "paired and connected", |a| {
        a.wifi.busy.is_none() && a.devices.iter().any(|e| e.serial == BY_NAME)
    });
    assert!(status(&g.app).contains("Paired with"), "{}", status(&g.app));
    // remembered by its ID and serial - never the code
    let k = &g.app.settings.wifi_phones;
    assert_eq!(k.len(), 1);
    assert_eq!(k[0].guid.as_deref(), Some(GUID));
    assert_eq!(k[0].serial, "R58M12345");
    assert!(!k[0].tcpip);
    let json = serde_json::to_string(&g.app.settings).unwrap();
    assert!(!json.contains("123456") && !json.contains("654321"));
    assert!(g.app.wifi.wanted(GUID));
}

#[test]
fn a_qr_code_pairs_once() {
    let f = FakeServer::start();
    f.wifi_phone(GUID, "192.168.1.20", 37123, phone("R58M12345"));
    let mut g = Gui::new(&f, "qr");
    wifi::open(&mut g.app);
    g.app.wifi.tab = WifiTab::Qr;
    g.until(Duration::from_secs(5), "a QR code and mDNS", |a| {
        a.wifi.qr.is_some() && matches!(a.wifi.mdns, Some(Ok(MdnsStatus::Available(_))))
    });
    let (name, pw) = {
        let q = g.app.wifi.qr.as_ref().unwrap();
        (q.name.clone(), q.password.expose().to_owned())
    };
    // a phone that scanned it with another password (not this code's)
    f.qr_scanned(GUID, 42001, &name, "WrongPassword123");
    g.until(Duration::from_secs(10), "the failed pairing said", |a| {
        a.wifi.status.as_ref().is_some_and(|s| s.1)
    });
    assert!(status(&g.app).contains("Not paired"), "{}", status(&g.app));
    // a new code for the next try
    let (name2, pw2) = {
        let q = g.app.wifi.qr.as_ref().expect("a new code");
        (q.name.clone(), q.password.expose().to_owned())
    };
    assert_ne!(name, name2);
    assert_ne!(pw, pw2);
    // the old code scanned again: not this program's any more - unused
    f.qr_scanned(GUID, 42002, &name, &pw);
    g.for_time(Duration::from_millis(2500));
    assert!(!f.is_paired(GUID));
    // the new code, scanned
    f.qr_scanned(GUID, 42003, &name2, &pw2);
    g.until(Duration::from_secs(15), "paired by QR and connected", |a| {
        a.devices.iter().any(|e| e.serial == BY_NAME) && a.wifi.busy.is_none()
    });
    assert!(f.is_paired(GUID));
    assert!(status(&g.app).contains("Paired with"), "{}", status(&g.app));
    // used up: the next code is another
    let q3 = g.app.wifi.qr.as_ref().map(|q| q.name.clone());
    assert_ne!(q3.as_deref(), Some(name2.as_str()));
    // closing drops the code
    wifi::close(&mut g.app, &g.ctx.clone());
    assert!(g.app.wifi.qr.is_none());
}

#[test]
fn mdns_off_is_said_and_code_pairing_still_works() {
    let f = FakeServer::start();
    f.wifi_phone(GUID, "192.168.1.20", 37123, phone("R58M12345"));
    f.set_mdns(MdnsMode::Off);
    f.set_auto_connect(false);
    let mut g = Gui::new(&f, "mdnsoff");
    wifi::open(&mut g.app);
    g.until(Duration::from_secs(5), "mDNS said to be off", |a| {
        matches!(a.wifi.mdns, Some(Ok(MdnsStatus::Unavailable(_))))
    });
    f.open_pairing_code(GUID, 41001, "123456");
    g.app.wifi.pair_addr = "192.168.1.20:41001".into();
    g.app.wifi.pair_code = "123456".into();
    wifi::start_code_pairing(&mut g.app, &g.ctx.clone());
    g.until(Duration::from_secs(20), "paired", |a| {
        a.wifi.busy.is_none() && a.wifi.status.is_some()
    });
    // paired, but not found to connect: the address is asked for
    assert!(f.is_paired(GUID));
    assert!(
        status(&g.app).contains("IP address & port"),
        "{}",
        status(&g.app)
    );
    g.app.wifi.connect_addr = "192.168.1.20:37123".into();
    wifi::connect_typed(&mut g.app);
    g.until(Duration::from_secs(15), "connected by address", |a| {
        a.devices.iter().any(|e| e.serial == "192.168.1.20:37123") && a.wifi.busy.is_none()
    });
    assert_eq!(g.app.settings.wifi_phones.len(), 1);
    assert_eq!(
        g.app.settings.wifi_phones[0].last_addr.as_deref(),
        Some("192.168.1.20:37123")
    );
}

#[test]
fn a_drop_is_reconnected_and_followed_but_a_disconnect_is_not() {
    let f = FakeServer::start();
    f.wifi_phone(GUID, "192.168.1.20", 37123, phone("R58M12345"));
    let mut g = Gui::new(&f, "drop");
    paired(&f, &mut g, "123456");
    wifi::close(&mut g.app, &g.ctx.clone());
    // the phone opened
    let key = g
        .app
        .devices
        .iter()
        .find(|e| e.serial == BY_NAME)
        .map(axross_android_buddy::jobs::DeviceKey::of)
        .unwrap();
    g.app.selected = Some(key.clone());
    g.until(Duration::from_secs(10), "opened", |a| {
        a.sessions.get(&key).is_some_and(|s| s.device.is_some())
    });
    // the Wi-Fi drops: reconnected (the window open, its panel closed)
    f.wifi_drop(GUID);
    g.until(Duration::from_secs(20), "reconnected", |a| {
        a.devices
            .iter()
            .any(|e| e.serial == "192.168.1.20:37123" && e.state.usable())
    });
    // (the connection log's line comes with the worker's word, a frame or
    // more after the device list shows the phone: macOS CI looked between)
    g.until(Duration::from_secs(10), "the reconnect logged", |a| {
        a.conn_log
            .about("192.168.1.20:37123", 5)
            .iter()
            .any(|n| n.text.contains("reconnected over Wi-Fi"))
    });
    // the selection followed it to its new serial, its identity checked
    g.until(Duration::from_secs(10), "followed and opened", |a| {
        a.selected
            .as_ref()
            .is_some_and(|k| k.serial == "192.168.1.20:37123")
            && a.selected
                .as_ref()
                .and_then(|k| a.sessions.get(k))
                .is_some_and(|s| {
                    s.notice
                        .as_ref()
                        .is_some_and(|n| n.0.contains("The phone is back"))
                })
    });
    // the user's own disconnect: not reconnected
    wifi::row_action(
        &mut g.app,
        RowAction::Disconnect("192.168.1.20:37123".into()),
    );
    g.until(Duration::from_secs(10), "disconnected", |a| {
        !a.devices.iter().any(|e| e.serial == "192.168.1.20:37123")
    });
    g.for_time(Duration::from_secs(3));
    assert!(!g.listed("192.168.1.20:37123") && !g.listed(BY_NAME));
    assert!(!g.app.wifi.wanted(GUID));
    assert_eq!(g.app.wifi.tries(GUID), 0);
}

#[test]
fn a_new_address_is_found_by_the_phones_id() {
    let f = FakeServer::start();
    f.wifi_phone(GUID, "192.168.1.20", 37123, phone("R58M12345"));
    let mut g = Gui::new(&f, "dhcp");
    paired(&f, &mut g, "123456");
    // DHCP gave it another address and adbd another port
    f.set_ip(GUID, "192.168.1.77", 40111);
    g.until(Duration::from_secs(20), "found at the new address", |a| {
        a.devices
            .iter()
            .any(|e| e.serial == "192.168.1.77:40111" && e.state.usable())
    });
    // (the known phone's address is kept when its worker says so - a
    // frame or more after the device list: macOS CI looked in between)
    g.until(Duration::from_secs(10), "the new address kept", |a| {
        a.settings
            .wifi_phones
            .first()
            .and_then(|k| k.last_addr.as_deref())
            == Some("192.168.1.77:40111")
    });
    let k = &g.app.settings.wifi_phones[0];
    assert_eq!(k.last_addr.as_deref(), Some("192.168.1.77:40111"));
    assert_eq!(k.guid.as_deref(), Some(GUID), "still the same phone");
    assert_eq!(g.app.settings.wifi_phones.len(), 1);
}

#[test]
fn a_vanished_service_is_retried_with_pauses() {
    let f = FakeServer::start();
    f.wifi_phone(GUID, "192.168.1.20", 37123, phone("R58M12345"));
    let mut g = Gui::new(&f, "vanish");
    paired(&f, &mut g, "123456");
    wifi::close(&mut g.app, &g.ctx.clone());
    // Wireless debugging off on the phone: gone from the network
    f.set_advertise(GUID, false);
    f.wifi_drop(GUID);
    g.for_time(Duration::from_secs(3));
    let tries = g.app.wifi.tries(GUID);
    assert!(tries >= 1, "tried");
    // the pauses grow: never several tries a second
    assert!(tries <= 4, "{tries} tries in 3 s");
    assert!(!g.listed(BY_NAME) && !g.listed("192.168.1.20:37123"));
    // back on
    f.set_advertise(GUID, true);
    g.until(Duration::from_secs(30), "reconnected once announced", |a| {
        a.devices
            .iter()
            .any(|e| e.serial == "192.168.1.20:37123" && e.state.usable())
    });
}

#[test]
fn a_hanging_pairing_never_slows_the_window_and_ends_with_it() {
    let f = FakeServer::start();
    f.wifi_phone(GUID, "192.168.1.20", 37123, phone("R58M12345"));
    f.open_pairing_code(GUID, 41001, "123456");
    f.set_pair_hang(true);
    let mut g = Gui::new(&f, "hang");
    wifi::open(&mut g.app);
    g.app.wifi.tab = WifiTab::Code;
    g.app.wifi.pair_addr = "192.168.1.20:41001".into();
    g.app.wifi.pair_code = "123456".into();
    wifi::start_code_pairing(&mut g.app, &g.ctx.clone());
    // (every frame within the budget meanwhile)
    g.for_time(Duration::from_millis(1500));
    assert!(g.app.wifi.busy.is_some());
    // closing the window cancels it
    wifi::close(&mut g.app, &g.ctx.clone());
    // (the window does not wait for the job's word: busy is gone at once;
    // the word still comes)
    assert!(g.app.wifi.busy.is_none());
    g.until(Duration::from_secs(5), "the pairing ended", |a| {
        a.wifi
            .status
            .as_ref()
            .is_some_and(|s| s.0.contains("cancelled"))
    });
}

#[test]
fn adb_tcpip_and_back_to_usb() {
    let f = FakeServer::start();
    let p = phone("R58M12345");
    // (an Android 10 phone: no Wireless debugging, so the older way is the
    // one there is - and the user opted in to it)
    p.lock()
        .unwrap()
        .props
        .insert("ro.build.version.sdk".into(), "29".into());
    f.add("R58M12345", "device", p.clone());
    let mut g = Gui::new(&f, "tcpip");
    g.until(Duration::from_secs(10), "the USB phone opened", |a| {
        a.selected
            .as_ref()
            .and_then(|k| a.sessions.get(k))
            .is_some_and(|s| s.device.is_some())
    });
    wifi::open(&mut g.app);
    g.app.wifi.tab = WifiTab::Tcpip;
    g.frame();
    assert!(g.app.wifi.tcpip_phone.is_some());
    g.app.wifi.plain_optin.insert("R58M12345".into());
    wifi::switch_tcpip(&mut g.app);
    g.until(Duration::from_secs(25), "connected over Wi-Fi", |a| {
        a.wifi.busy.is_none()
            && a.devices
                .iter()
                .any(|e| e.serial == "192.168.1.50:5555" && e.state.usable())
    });
    assert_eq!(f.tcpip_port(&p), Some(5555));
    assert!(g.app.wifi.origin["192.168.1.50:5555"].tcpip);
    let k = &g.app.settings.wifi_phones[0];
    assert!(k.tcpip && k.guid.is_none() && k.serial == "R58M12345");
    // one phone, two links: said as such
    g.until(
        Duration::from_secs(10),
        "the USB phone back and opened",
        |a| {
            a.devices
                .iter()
                .any(|e| e.serial == "R58M12345" && e.state.usable())
                && a.sessions
                    .values()
                    .any(|s| s.key.serial == "R58M12345" && s.present && s.identity.is_some())
        },
    );
    assert_eq!(
        wifi::twin_of(&g.app, "192.168.1.50:5555").as_deref(),
        Some("R58M12345")
    );
    // back to USB: the phone stops listening, its Wi-Fi link goes
    let key = g
        .app
        .devices
        .iter()
        .find(|e| e.serial == "192.168.1.50:5555")
        .map(axross_android_buddy::jobs::DeviceKey::of)
        .unwrap();
    wifi::row_action(&mut g.app, RowAction::BackToUsb(key));
    g.until(Duration::from_secs(10), "back to USB", |a| {
        !a.devices.iter().any(|e| e.serial == "192.168.1.50:5555")
            && a.wifi
                .status
                .as_ref()
                .is_some_and(|s| s.0.contains("Back to USB"))
    });
    assert_eq!(f.tcpip_port(&p), None);
    // and not reconnected
    g.for_time(Duration::from_secs(2));
    assert!(!g.listed("192.168.1.50:5555"));
}

#[test]
fn another_phone_at_a_known_address_is_let_go() {
    let f = FakeServer::start();
    // a phone in adb tcpip mode at 192.168.1.50 - not the known one
    let other = phone("OTHER0001");
    let id = f.add("OTHER0001", "device", other.clone());
    let adb = Adb::new(Server::new(f.addr).unwrap());
    adb.tcpip(
        &buddy_adb::Transport {
            serial: "OTHER0001".into(),
            transport_id: Some(id),
        },
        5555,
        &buddy_adb::Ctl::timeout(Duration::from_secs(5)),
    )
    .unwrap();
    let mut g = Gui::new(&f, "other");
    let known = KnownPhone {
        serial: "R58M12345".into(),
        guid: None,
        model: "Pixel 8".into(),
        last_addr: Some("192.168.1.50:5555".into()),
        reconnect: true,
        tcpip: true,
        cache_id: None,
        proof: None,
        ..Default::default()
    };
    g.app.settings.wifi_phones.push(known.clone());
    wifi::connect_known(&mut g.app, &known);
    g.until(Duration::from_secs(20), "refused", |a| {
        a.wifi.busy.is_none() && a.wifi.status.is_some()
    });
    assert!(
        status(&g.app).contains("another phone"),
        "{}",
        status(&g.app)
    );
    g.until(Duration::from_secs(5), "let go", |a| {
        !a.devices.iter().any(|e| e.serial == "192.168.1.50:5555")
    });
    assert_eq!(g.app.settings.wifi_phones.len(), 1);
    assert_eq!(g.app.settings.wifi_phones[0].serial, "R58M12345");
}

#[test]
fn the_log_holds_no_code_password_or_address() {
    let f = FakeServer::start();
    f.wifi_phone(GUID, "192.168.1.20", 37123, phone("R58M12345"));
    let mut g = Gui::new(&f, "log");
    // a wrong code, the right code, and a QR code's password
    f.open_pairing_code(GUID, 41001, "975310");
    wifi::open(&mut g.app);
    g.app.wifi.tab = WifiTab::Code;
    g.app.wifi.pair_addr = "192.168.1.20:41001".into();
    g.app.wifi.pair_code = "864200".into();
    wifi::start_code_pairing(&mut g.app, &g.ctx.clone());
    g.until(Duration::from_secs(10), "refused", |a| {
        a.wifi.busy.is_none()
    });
    g.app.wifi.pair_code = "975310".into();
    wifi::start_code_pairing(&mut g.app, &g.ctx.clone());
    g.until(Duration::from_secs(20), "paired", |a| {
        a.wifi.busy.is_none() && a.devices.iter().any(|e| e.serial == BY_NAME)
    });
    g.app.wifi.tab = WifiTab::Qr;
    g.until(Duration::from_secs(5), "a QR code", |a| a.wifi.qr.is_some());
    let pw = g.app.wifi.qr.as_ref().unwrap().password.expose().to_owned();
    let file = logs().join(axross_android_buddy::logfile::FILE_NAME);
    let t = Instant::now();
    let text = loop {
        let t2 = std::fs::read_to_string(&file).unwrap_or_default();
        if t2.contains("wifi: pairing failed") && t2.contains("wifi: paired") {
            break t2;
        }
        assert!(
            t.elapsed() < Duration::from_secs(10),
            "the log lacks its lines"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    for secret in [
        "975310",
        "864200",
        pw.as_str(),
        "192.168.1.20",
        "R58M12345",
        GUID,
    ] {
        assert!(!text.contains(secret), "{secret} in the log");
    }
}

// --- the wireless review's holes (review wifi F1-F11) --------------------------------------------

/// A phone in `adb tcpip` mode at 192.168.1.50:5555 (the fake's address
/// for a phone that listens).
fn listening(f: &FakeServer, serial: &str) -> Arc<Mutex<Phone>> {
    let p = phone(serial);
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

fn known_tcpip(proof: Option<String>) -> KnownPhone {
    KnownPhone {
        serial: "R58M12345".into(),
        guid: None,
        model: "Pixel 8".into(),
        last_addr: Some("192.168.1.50:5555".into()),
        reconnect: true,
        tcpip: true,
        cache_id: None,
        proof,
        // (an Android 10 phone that was opted in to the older way: TLS
        // cannot run for it)
        sdk: Some(29),
        plain_ok: true,
        ..Default::default()
    }
}

fn connect_known_and_wait(g: &mut Gui, k: &KnownPhone) {
    g.app.settings.wifi_phones.push(k.clone());
    wifi::connect_known(&mut g.app, k);
    g.until(Duration::from_secs(20), "the connect's word", |a| {
        a.wifi.busy.is_none() && a.wifi.status.is_some()
    });
}

#[test]
fn an_answer_with_no_serial_is_not_the_known_phone() {
    let f = FakeServer::start();
    let other = listening(&f, "OTHER0001");
    // the look-alike says nothing for its serial
    other
        .lock()
        .unwrap()
        .props
        .insert("ro.serialno".into(), String::new());
    let mut g = Gui::new(&f, "emptyserial");
    connect_known_and_wait(&mut g, &known_tcpip(None));
    assert!(
        status(&g.app).contains("another phone"),
        "{}",
        status(&g.app)
    );
    g.until(Duration::from_secs(5), "let go", |a| {
        !a.devices.iter().any(|e| e.serial == "192.168.1.50:5555")
    });
}

#[test]
fn a_phone_with_the_right_serial_but_another_android_id_is_not_it() {
    let f = FakeServer::start();
    let p = listening(&f, "R58M12345");
    p.lock().unwrap().android_id = "aaaabbbbccccdddd".into();
    let mut g = Gui::new(&f, "proof");
    // remembered with the hash of another Android ID: a look-alike with the
    // public serial
    let wrong = axross_android_buddy::wifi::proof_of("1111222233334444");
    connect_known_and_wait(&mut g, &known_tcpip(wrong));
    assert!(status(&g.app).contains("Android ID"), "{}", status(&g.app));
    g.until(Duration::from_secs(5), "let go", |a| {
        !a.devices.iter().any(|e| e.serial == "192.168.1.50:5555")
    });
    // the right one: connected, and the proof kept as it was
    let right = axross_android_buddy::wifi::proof_of("aaaabbbbccccdddd");
    g.app.settings.wifi_phones.clear();
    connect_known_and_wait(&mut g, &known_tcpip(right.clone()));
    g.until(Duration::from_secs(10), "listed", |a| {
        a.devices
            .iter()
            .any(|e| e.serial == "192.168.1.50:5555" && e.state.usable())
    });
    assert_eq!(g.app.settings.wifi_phones[0].proof, right);
}

#[test]
fn the_first_connect_keeps_the_proof_for_the_next() {
    let f = FakeServer::start();
    let p = listening(&f, "R58M12345");
    p.lock().unwrap().android_id = "aaaabbbbccccdddd".into();
    let mut g = Gui::new(&f, "firstproof");
    g.app.wifi.connect_addr = "192.168.1.50:5555".into();
    wifi::connect_typed(&mut g.app);
    g.until(Duration::from_secs(15), "connected", |a| {
        a.wifi.busy.is_none() && !a.settings.wifi_phones.is_empty()
    });
    let k = &g.app.settings.wifi_phones[0];
    assert_eq!(
        k.proof,
        axross_android_buddy::wifi::proof_of("aaaabbbbccccdddd")
    );
    // (a hash: the ID itself is nowhere in the settings)
    let json = serde_json::to_string(&g.app.settings).unwrap();
    assert!(!json.contains("aaaabbbbccccdddd"));
}

#[test]
fn an_unauthorized_answer_is_not_the_known_phone_and_keeps_no_address() {
    let f = FakeServer::start();
    let p = listening(&f, "R58M12345");
    f.set_unauthorized(&p, true);
    let mut g = Gui::new(&f, "unauth");
    let mut k = known_tcpip(None);
    k.last_addr = Some("192.168.1.50:5555".into());
    connect_known_and_wait(&mut g, &k);
    assert!(
        status(&g.app).contains("does not accept this computer's key"),
        "{}",
        status(&g.app)
    );
    assert!(!g.app.wifi.origin.contains_key("192.168.1.50:5555"));
    g.until(Duration::from_secs(5), "let go", |a| {
        !a.devices.iter().any(|e| e.serial == "192.168.1.50:5555")
    });
    // typed by hand (no phone is claimed): listed as waiting for the
    // phone's question, and no address is kept for a phone nobody knows
    g.app.settings.wifi_phones.clear();
    g.app.wifi.connect_addr = "192.168.1.50:5555".into();
    wifi::connect_typed(&mut g.app);
    g.until(
        Duration::from_secs(15),
        "refused: its version cannot be read",
        |a| a.wifi.busy.is_none() && a.wifi.status.is_some(),
    );
    // (a phone that waits for its question has no Android version to read:
    // plain and unknown is refused, with the way - net-3 N4)
    assert!(
        status(&g.app).starts_with(axross_android_buddy::tlsplan::SDK_UNKNOWN),
        "{}",
        status(&g.app)
    );
    // the user's word - Android 10 or older - connects it, waiting for the
    // phone's question
    wifi::run_act(&mut g.app, axross_android_buddy::nextstep::Act::ConfirmOld);
    g.until(Duration::from_secs(15), "connected, waiting", |a| {
        a.wifi.busy.is_none() && a.wifi.status.is_some() && a.wifi.origin.len() == 1
    });
    assert!(
        status(&g.app).contains("Allow USB debugging"),
        "{}",
        status(&g.app)
    );
    assert!(g.app.settings.wifi_phones.is_empty());
    assert!(
        g.app.wifi.origin["192.168.1.50:5555"]
            .reached
            .hw_serial
            .is_none()
    );
}

#[test]
fn a_new_transport_under_an_old_address_does_not_inherit_its_identity() {
    let f = FakeServer::start();
    let _p = listening(&f, "R58M12345");
    let mut g = Gui::new(&f, "reused");
    g.app.wifi.connect_addr = "192.168.1.50:5555".into();
    wifi::connect_typed(&mut g.app);
    g.until(Duration::from_secs(15), "connected", |a| {
        a.wifi.busy.is_none() && a.wifi.origin.contains_key("192.168.1.50:5555")
    });
    // seen under its transport once
    g.for_time(Duration::from_millis(300));
    // whatever has that address now is another transport: the old
    // identity is not its
    let tid = f.transport_of("192.168.1.50:5555").expect("listed");
    f.replug(tid);
    g.until(Duration::from_secs(10), "the origin dropped", |a| {
        !a.wifi.origin.contains_key("192.168.1.50:5555")
    });
}

#[test]
fn ipv6_transports_connect_and_are_listed() {
    let f = FakeServer::start();
    f.wifi_phone(GUID, "[fd00::1]", 37123, phone("R58M12345"));
    f.set_paired(GUID, true);
    f.set_auto_connect(false);
    let mut g = Gui::new(&f, "v6");
    g.app.wifi.connect_addr = "[fd00::1]:37123".into();
    wifi::connect_typed(&mut g.app);
    g.until(Duration::from_secs(15), "connected over IPv6", |a| {
        a.wifi.busy.is_none()
            && a.devices
                .iter()
                .any(|e| e.serial == "[fd00::1]:37123" && e.state.usable())
    });
    assert!(
        status(&g.app).starts_with("Connected"),
        "{}",
        status(&g.app)
    );
    // the ambiguous form and a plus are refused before anything is sent
    g.app.wifi.connect_addr = "fe80::1:37123".into();
    wifi::connect_typed(&mut g.app);
    assert!(
        status(&g.app).contains("not an IP address"),
        "{}",
        status(&g.app)
    );
    g.app.wifi.connect_addr = "192.168.1.5:+5".into();
    wifi::connect_typed(&mut g.app);
    assert!(
        status(&g.app).contains("not an IP address"),
        "{}",
        status(&g.app)
    );
}

#[test]
fn a_known_phone_is_not_tried_by_itself_on_another_network() {
    let f = FakeServer::start();
    let _p = listening(&f, "R58M12345");
    let mut g = Gui::alone(&f, "elsewhere");
    g.until(Duration::from_secs(10), "the USB phone opened", |a| {
        a.selected
            .as_ref()
            .and_then(|k| a.sessions.get(k))
            .is_some_and(|s| s.device.is_some())
    });
    // connected once over the network (remembered, watched)
    g.app.wifi.connect_addr = "192.168.1.50:5555".into();
    wifi::connect_typed(&mut g.app);
    g.until(Duration::from_secs(15), "connected", |a| {
        a.wifi.busy.is_none() && a.wifi.wanted("R58M12345")
    });
    // (a plaintext phone is not reconnected by itself without its own
    // opt-in - net-3 N2; Android 10, so the older way is allowed for it)
    g.app.settings.wifi_phones[0].plain_ok = true;
    // this computer moves to another network; the phone's link drops
    let mut elsewhere = lan();
    elsewhere.routes[0].dest = "10.7.7.0".parse().unwrap();
    axross_android_buddy::hostnet::set_override(Some(elsewhere));
    // (from a thread of its own: the window's thread never calls the server)
    let addr = f.addr;
    std::thread::spawn(move || {
        Adb::new(Server::new(addr).unwrap())
            .disconnect(
                "192.168.1.50:5555",
                &buddy_adb::Ctl::timeout(Duration::from_secs(5)),
            )
            .unwrap();
    })
    .join()
    .unwrap();
    g.until(Duration::from_secs(10), "the link gone", |a| {
        !a.devices.iter().any(|e| e.serial == "192.168.1.50:5555")
    });
    let n = g.app.wifi.tries("R58M12345");
    g.for_time(Duration::from_secs(4));
    assert!(g.app.wifi.tries("R58M12345") > n, "it is tried");
    assert!(
        !g.listed("192.168.1.50:5555"),
        "a remembered address on another network is never tried by itself"
    );
    // back on its network: found again
    axross_android_buddy::hostnet::set_override(Some(lan()));
    g.until(
        Duration::from_secs(40),
        "reconnected on its own network",
        |a| {
            a.devices
                .iter()
                .any(|e| e.serial == "192.168.1.50:5555" && e.state.usable())
        },
    );
}

#[test]
fn a_qr_code_expires_and_a_public_address_is_not_paired_with() {
    let f = FakeServer::start();
    f.wifi_phone(GUID, "8.8.8.8", 37123, phone("R58M12345"));
    let mut g = Gui::new(&f, "qrexpiry");
    wifi::open(&mut g.app);
    g.app.wifi.tab = WifiTab::Qr;
    g.until(Duration::from_secs(5), "a QR code and mDNS", |a| {
        a.wifi.qr.is_some() && matches!(a.wifi.mdns, Some(Ok(MdnsStatus::Available(_))))
    });
    let (name, pw) = {
        let q = g.app.wifi.qr.as_ref().unwrap();
        (q.name.clone(), q.password.expose().to_owned())
    };
    // the phone that scanned it is announced from a public address: nothing
    // is paired with it
    f.qr_scanned(GUID, 42001, &name, &pw);
    g.for_time(Duration::from_millis(2500));
    assert!(!f.is_paired(GUID));
    assert!(g.app.wifi.busy.is_none());
    // nobody scanned for three minutes: a new code
    g.app.wifi.qr.as_mut().unwrap().made = Instant::now() - Duration::from_secs(200);
    g.frame();
    let again = g.app.wifi.qr.as_ref().unwrap();
    assert_ne!(again.name, name);
    assert!(status(&g.app).contains("expired"), "{}", status(&g.app));
}

#[test]
fn closing_the_window_clears_what_it_waited_for() {
    let f = FakeServer::start();
    f.wifi_phone(GUID, "192.168.1.20", 37123, phone("R58M12345"));
    let mut g = Gui::new(&f, "closeclear");
    wifi::open(&mut g.app);
    g.until(Duration::from_secs(5), "the server's services", |a| {
        a.wifi.mdns.is_some()
    });
    wifi::close(&mut g.app, &g.ctx.clone());
    assert!(g.app.wifi.mdns.is_none() && g.app.wifi.services.is_empty());
    assert!(g.app.wifi.busy.is_none());
}

// --- review net-1: identity and plaintext (N1, N2, N3, N9, N12, N13) ---------------------------------

fn tcpip_entry(proof: Option<String>) -> KnownPhone {
    KnownPhone {
        // (the phone's own address is another one: an impostor answers at .50)
        last_addr: Some("192.168.1.99:5555".into()),
        ..known_tcpip(proof)
    }
}

/// N1: a typed Connect to a device that claims a known phone's serial
/// changes nothing remembered, and is not taken for the known phone.
#[test]
fn a_typed_connect_to_an_impostor_changes_nothing_remembered() {
    let f = FakeServer::start();
    let imp = listening(&f, "R58M12345");
    imp.lock().unwrap().android_id = "ffffeeeeddddcccc".into();
    let mut g = Gui::new(&f, "n1");
    let real = axross_android_buddy::wifi::proof_of("aaaabbbbccccdddd");
    let known = tcpip_entry(real.clone());
    g.app.settings.wifi_phones.push(known.clone());
    g.app.wifi.connect_addr = "192.168.1.50:5555".into();
    wifi::connect_typed(&mut g.app);
    g.until(Duration::from_secs(20), "the impostor connected", |a| {
        a.wifi.busy.is_none() && a.devices.iter().any(|e| e.serial == "192.168.1.50:5555")
    });
    g.for_time(Duration::from_millis(300));
    // nothing remembered moved
    assert_eq!(g.app.settings.wifi_phones, vec![known]);
    // the transport is nobody's: unverified, not the known phone, not
    // followed, no twin, and said so
    let o = &g.app.wifi.origin["192.168.1.50:5555"];
    assert!(!o.verified && !o.new_phone, "{o:?}");
    assert!(!wifi::trusted(&g.app, "192.168.1.50:5555"));
    assert!(wifi::verified_hw_serial(&g.app, "192.168.1.50:5555").is_none());
    let label = axross_android_buddy::ui::netlink::label(&g.app, "192.168.1.50:5555");
    assert!(label.contains("not verified"), "{label}");
    assert!(label.contains("not encrypted"), "{label}");
    assert!(status(&g.app).contains("Android ID"), "{}", status(&g.app));
}

/// N1: the tcpip mark is sticky: a connect never clears it.
#[test]
fn the_tcpip_mark_stays_through_a_verified_typed_connect() {
    let f = FakeServer::start();
    let p = listening(&f, "R58M12345");
    p.lock().unwrap().android_id = "aaaabbbbccccdddd".into();
    let mut g = Gui::new(&f, "n1sticky");
    let right = axross_android_buddy::wifi::proof_of("aaaabbbbccccdddd");
    g.app.settings.wifi_phones.push(KnownPhone {
        last_addr: Some("192.168.1.50:5555".into()),
        ..known_tcpip(right)
    });
    g.app.wifi.connect_addr = "192.168.1.50:5555".into();
    wifi::connect_typed(&mut g.app);
    g.until(Duration::from_secs(20), "connected", |a| {
        a.wifi.busy.is_none() && a.devices.iter().any(|e| e.serial == "192.168.1.50:5555")
    });
    // (the typed address gave the serial and the remembered Android ID: it IS the phone)
    assert!(g.app.wifi.origin["192.168.1.50:5555"].verified);
    assert!(
        g.app.settings.wifi_phones[0].tcpip,
        "never cleared by a connect"
    );
    assert!(g.app.wifi.origin["192.168.1.50:5555"].tcpip);
    assert!(wifi::security(&g.app, "192.168.1.50:5555").plain());
}

/// N2 (review net-6 R6-6): a known phone without a stored proof never takes
/// the first claimant's: no question that stores it (a yes was a trust on
/// first use), the claimant stays unverified, and the message names the
/// way to a proof.
#[test]
fn a_legacy_entry_never_takes_a_claimants_proof() {
    let f = FakeServer::start();
    let imp = listening(&f, "R58M12345");
    imp.lock().unwrap().android_id = "ffffeeeeddddcccc".into();
    let mut g = Gui::new(&f, "n2");
    let known = tcpip_entry(None);
    g.app.settings.wifi_phones.push(known.clone());
    g.app.wifi.connect_addr = "192.168.1.50:5555".into();
    wifi::connect_typed(&mut g.app);
    g.until(Duration::from_secs(20), "told", |a| {
        a.wifi
            .status
            .as_ref()
            .is_some_and(|s| s.0.contains("Next: pair the companion"))
    });
    let t = status(&g.app);
    assert!(t.contains("not taken for that phone"), "{t}");
    // (review net-7 R7-6: the ways out are the actions that really refresh
    // the entry - plugging a cable in alone changes nothing)
    assert!(t.contains("Switch to Wi-Fi"), "{t}");
    assert!(t.contains("Forget it"), "{t}");
    assert!(!t.contains("by cable once"), "{t}");
    assert_eq!(g.app.settings.wifi_phones, vec![known], "nothing adopted");
    assert!(!g.app.wifi.origin["192.168.1.50:5555"].verified);
    // a frame stays within the freeze budgets
    g.frame();
}

/// N3: a server-made `ip:port` (no origin) and a tcpip phone are plaintext;
/// wireless debugging by its service name is not; a tab with private data
/// asks first, once per phone and session.
#[test]
fn plaintext_transports_are_found_and_ask_once() {
    let f = FakeServer::start();
    let _p = listening(&f, "R58M12345");
    f.wifi_phone(GUID, "192.168.1.20", 37123, phone("R58M12345"));
    // connected by the CLI, not by buddy: no origin at all
    let adb = Adb::new(Server::new(f.addr).unwrap());
    adb.connect(
        "192.168.1.50:5555",
        &buddy_adb::Ctl::timeout(Duration::from_secs(5)),
    )
    .unwrap();
    let mut g = Gui::new(&f, "n3");
    g.until(Duration::from_secs(10), "listed", |a| {
        a.devices.iter().any(|e| e.serial == "192.168.1.50:5555")
    });
    assert!(g.app.wifi.origin.is_empty());
    assert!(
        wifi::security(&g.app, "192.168.1.50:5555").plain(),
        "unknown is plaintext"
    );
    assert!(wifi::needs_plain_ack(&g.app, "192.168.1.50:5555"));
    assert_eq!(
        wifi::security(&g.app, "R58M12345"),
        axross_android_buddy::linksec::Security::Usb
    );
    assert_eq!(
        wifi::security(&g.app, BY_NAME),
        axross_android_buddy::linksec::Security::Wireless
    );
    for tab in [
        axross_android_buddy::ui::Tab::Screen,
        axross_android_buddy::ui::Tab::Messages,
        axross_android_buddy::ui::Tab::Files,
        axross_android_buddy::ui::Tab::Backup,
        axross_android_buddy::ui::Tab::Apps,
    ] {
        assert!(wifi::tab_is_private(tab), "{tab:?}");
    }
    // the phone is selected on a private tab: frames run (the card is
    // drawn in the tab's place, within the freeze budgets)
    let key = g
        .app
        .devices
        .iter()
        .find(|e| e.serial == "192.168.1.50:5555")
        .map(axross_android_buddy::jobs::DeviceKey::of)
        .unwrap();
    g.app.selected = Some(key.clone());
    g.until(Duration::from_secs(10), "its session", |a| {
        a.sessions.contains_key(&key)
    });
    g.app.sessions.get_mut(&key).unwrap().tab = axross_android_buddy::ui::Tab::Files;
    g.for_time(Duration::from_millis(300));
    assert!(
        wifi::needs_plain_ack(&g.app, "192.168.1.50:5555"),
        "asked, not yet answered"
    );
    // the user's word, for this phone and session
    g.app.wifi.plain_ack.insert("192.168.1.50:5555".into());
    g.for_time(Duration::from_millis(200));
    assert!(!wifi::needs_plain_ack(&g.app, "192.168.1.50:5555"));
    // and gone with the transport: the next one at that address asks again
    wifi::row_action(
        &mut g.app,
        RowAction::Disconnect("192.168.1.50:5555".into()),
    );
    g.until(Duration::from_secs(10), "gone", |a| {
        !a.devices.iter().any(|e| e.serial == "192.168.1.50:5555")
    });
    g.for_time(Duration::from_millis(100));
    assert!(g.app.wifi.plain_ack.is_empty());
}

/// N13: something else answering at a remembered address stops the
/// automatic reconnect for that phone (it would knock on another phone
/// twenty times); the user's own Connect is still there.
#[test]
fn an_impostor_at_the_address_stops_the_automatic_reconnect() {
    let f = FakeServer::start();
    let _other = listening(&f, "OTHER0001");
    let mut g = Gui::new(&f, "n13");
    let known = KnownPhone {
        last_addr: Some("192.168.1.50:5555".into()),
        // (it was reached on this network: a network that can be told from
        // another one - review net-2 R5.2)
        nets: vec![
            lan()
                .facts_for("192.168.1.50".parse().unwrap())
                .unwrap()
                .hash(),
        ],
        ..known_tcpip(axross_android_buddy::wifi::proof_of("aaaabbbbccccdddd"))
    };
    let id = known.id();
    g.app.settings.wifi_phones.push(known);
    // it was wanted (connected earlier in this run) and is not listed now
    g.app.wifi.watch_want(&id);
    g.until(Duration::from_secs(30), "the impostor noticed", |a| {
        !a.wifi.wanted(&id)
    });
    assert!(
        g.app.wifi.tries(&id) <= 2,
        "{} tries",
        g.app.wifi.tries(&id)
    );
    assert!(
        g.app
            .conn_log
            .notes()
            .any(|n| n.text.contains("another device answers"))
    );
}

// --- review net-1 N4: the companion's key proves the phone ------------------------------------------

/// A tcpip phone with a companion that has its own key.
fn listening_with_companion(
    f: &FakeServer,
    serial: &str,
    c: buddy_fake::FakeCompanion,
) -> Arc<Mutex<Phone>> {
    let mut p = Phone::new("Pixel_8").with_companion(c);
    p.props.insert("ro.serialno".into(), serial.into());
    p.props.insert("ro.build.version.sdk".into(), "29".into());
    let p = Arc::new(Mutex::new(p));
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
    // (adbd restarts after `tcpip:` and comes back under a new id: wait for
    // it - review net-10 R10-9)
    f.wait_listed_anew(serial, id, Duration::from_secs(20))
        .expect("adbd came back after tcpip");
    p
}

/// The key file and the policy registry are the process's: the tests that
/// pair a companion take turns.
static KEYS: Mutex<()> = Mutex::new(());

/// This program's key, put where the program reads it (as a first run
/// would have made it), and the phone's companion paired with it - the
/// number on both screens compared.
fn paired_companion(f: &FakeServer, serial: &str) -> (String, Arc<Mutex<Phone>>) {
    use buddy_companion::secure;
    logs();
    // (the program reads its key once per process: one key for the binary)
    static KEY: OnceLock<secure::BuddyKey> = OnceLock::new();
    let key = KEY.get_or_init(|| {
        let key = secure::BuddyKey::generate();
        let path = axross_android_buddy::settings::path().with_file_name("companion-key.pk8");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, secure::hex(key.to_pkcs8())).unwrap();
        key
    });
    let ident = buddy_fake::FakeIdentity::ed25519();
    let p = listening_with_companion(
        f,
        serial,
        buddy_fake::FakeCompanion {
            identity: Some(ident.clone()),
            ..buddy_fake::FakeCompanion::new()
        },
    );
    // pair over a plain session (a cable's, here)
    let adb = Adb::new(Server::new(f.addr).unwrap());
    let dev = buddy_device::Device::open(
        &adb,
        &buddy_adb::Transport {
            serial: serial.into(),
            transport_id: f.transport_of(serial),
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
    assert_eq!(
        p.lock().unwrap().companion.as_ref().unwrap().shown_sas,
        Some(offer.sas.clone())
    );
    let pin = secure::pair_confirm(&s, &offer).unwrap();
    (pin.to_pin_string(), p)
}

fn test_companion(g: &mut Gui, key: &axross_android_buddy::jobs::DeviceKey) {
    let dev = g.app.sessions[key].device.clone().unwrap();
    axross_android_buddy::companion_status::test(
        &g.app.jobs,
        key.clone(),
        dev,
        buddy_companion::setup::Trust {
            allow_unpinned: true,
            allow_debug: false,
            accept: None,
        },
    );
    g.app.sessions.get_mut(key).unwrap().companion.hello = None;
    g.until(Duration::from_secs(20), "the test's word", |a| {
        a.sessions[key].companion.hello.is_some()
    });
}

#[test]
fn a_pinned_key_verifies_the_phone_and_an_impostor_is_refused() {
    let _k = KEYS.lock().unwrap_or_else(|e| e.into_inner());
    let f = FakeServer::start();
    let (pin, _p) = paired_companion(&f, "R58M12345");
    let mut g = Gui::new(&f, "n4");
    g.app
        .settings
        .companion_pins
        .insert("R58M12345".into(), pin);
    g.app.wifi.connect_addr = "192.168.1.50:5555".into();
    wifi::connect_typed(&mut g.app);
    g.until(Duration::from_secs(20), "connected", |a| {
        a.wifi.busy.is_none() && a.devices.iter().any(|e| e.serial == "192.168.1.50:5555")
    });
    let key = g
        .app
        .devices
        .iter()
        .find(|e| e.serial == "192.168.1.50:5555")
        .map(axross_android_buddy::jobs::DeviceKey::of)
        .unwrap();
    g.app.selected = Some(key.clone());
    g.until(Duration::from_secs(10), "opened", |a| {
        a.sessions.get(&key).is_some_and(|s| s.device.is_some())
    });
    // the first contact: not verified (nothing to hold it to yet)
    assert!(!wifi::verified(&g.app, "192.168.1.50:5555"));
    // the Messages tab's session proves the key, and the transport is
    // verified while it lives
    let dev = g.app.sessions[&key].device.clone().unwrap();
    let jobs = g.app.jobs.clone();
    {
        let m = &mut g.app.sessions.get_mut(&key).unwrap().messages;
        m.allow_unpinned = true;
        m.start(&jobs, &key, &dev);
    }
    g.until(Duration::from_secs(20), "the session", |a| {
        buddy_companion::secure::authenticated("192.168.1.50:5555").is_some()
            && a.sessions[&key].messages.connected
    });
    g.for_time(Duration::from_millis(300));
    assert!(
        wifi::verified(&g.app, "192.168.1.50:5555"),
        "authenticated by its key"
    );
    assert!(wifi::companion_authenticated("192.168.1.50:5555"));
    // (and it is a sealed session: the phone counts it)
    let sealed = {
        let p = _p.lock().unwrap();
        p.companion.as_ref().unwrap().sealed_sessions
    };
    assert!(sealed >= 1, "{sealed}");
    // the tab that goes through the companion alone asks nothing, though
    // the adb connection is plaintext
    assert!(wifi::needs_plain_ack(&g.app, "192.168.1.50:5555"));
    g.app.sessions.get_mut(&key).unwrap().messages.stop();
}

#[test]
fn a_device_that_claims_a_pinned_serial_but_has_no_key_gets_no_companion_session() {
    let _k = KEYS.lock().unwrap_or_else(|e| e.into_inner());
    let f = FakeServer::start();
    let (pin, p) = paired_companion(&f, "R58M12345");
    // the device at the address is another one: same serial, its own key
    p.lock().unwrap().companion.as_mut().unwrap().identity =
        Some(buddy_fake::FakeIdentity::ed25519());
    let mut g = Gui::new(&f, "n4imp");
    g.app
        .settings
        .companion_pins
        .insert("R58M12345".into(), pin);
    g.app.wifi.connect_addr = "192.168.1.50:5555".into();
    wifi::connect_typed(&mut g.app);
    g.until(Duration::from_secs(20), "connected", |a| {
        a.wifi.busy.is_none() && a.devices.iter().any(|e| e.serial == "192.168.1.50:5555")
    });
    let key = g
        .app
        .devices
        .iter()
        .find(|e| e.serial == "192.168.1.50:5555")
        .map(axross_android_buddy::jobs::DeviceKey::of)
        .unwrap();
    g.app.selected = Some(key.clone());
    g.until(Duration::from_secs(10), "opened", |a| {
        a.sessions.get(&key).is_some_and(|s| s.device.is_some())
    });
    test_companion(&mut g, &key);
    let r = g.app.sessions[&key].companion.hello.clone().unwrap();
    assert!(
        r.as_ref()
            .is_err_and(|e| e.contains("something else answers")),
        "{r:?}"
    );
    assert!(buddy_companion::secure::authenticated("192.168.1.50:5555").is_none());
    assert!(!wifi::verified(&g.app, "192.168.1.50:5555"));
}

// --- review net-1 N6: the same numbers are not the same network ---------------------------------------

/// This computer on 192.168.1.0/24 behind a router with this MAC, on this
/// Wi-Fi.
fn lan_of(ssid: &str, router_mac: &str) -> axross_android_buddy::hostnet::Snapshot {
    use axross_android_buddy::hostnet::{Neighbor, Route};
    let mut s = lan();
    s.ifaces[0].ssid = Some(ssid.into());
    s.routes.push(Route {
        iface: "wlan0".into(),
        dest: "0.0.0.0".parse().unwrap(),
        prefix: 0,
        gateway: Some("192.168.1.1".parse().unwrap()),
    });
    s.neighbors.push(Neighbor {
        ip: "192.168.1.1".parse().unwrap(),
        mac: router_mac.into(),
        iface: "wlan0".into(),
    });
    s
}

#[test]
fn a_remembered_address_is_not_tried_on_another_network_with_the_same_numbers() {
    let f = FakeServer::start();
    let _p = listening(&f, "R58M12345");
    let home = lan_of("Home", "10:20:30:40:50:60");
    let mut g = Gui::alone(&f, "samenumbers");
    axross_android_buddy::hostnet::set_override(Some(home.clone()));
    g.until(Duration::from_secs(10), "the USB phone opened", |a| {
        a.selected
            .as_ref()
            .and_then(|k| a.sessions.get(k))
            .is_some_and(|s| s.device.is_some())
    });
    g.app.wifi.connect_addr = "192.168.1.50:5555".into();
    wifi::connect_typed(&mut g.app);
    g.until(Duration::from_secs(15), "connected", |a| {
        a.wifi.busy.is_none() && a.wifi.wanted("R58M12345")
    });
    // the network it was reached on is remembered as a hash: no SSID, no MAC
    let k = g.app.settings.wifi_phones[0].clone();
    assert_eq!(k.nets.len(), 1, "{k:?}");
    let json = serde_json::to_string(&g.app.settings).unwrap();
    assert!(!json.contains("Home") && !json.contains("10:20:30:40:50:60"));
    // a café with the same 192.168.1.0/24: another router, another name
    axross_android_buddy::hostnet::set_override(Some(lan_of("Cafe", "aa:bb:cc:dd:ee:ff")));
    let addr = f.addr;
    std::thread::spawn(move || {
        Adb::new(Server::new(addr).unwrap())
            .disconnect(
                "192.168.1.50:5555",
                &buddy_adb::Ctl::timeout(Duration::from_secs(5)),
            )
            .unwrap();
    })
    .join()
    .unwrap();
    g.until(Duration::from_secs(10), "the link gone", |a| {
        !a.devices.iter().any(|e| e.serial == "192.168.1.50:5555")
    });
    let n = g.app.wifi.tries("R58M12345");
    g.for_time(Duration::from_secs(4));
    assert!(g.app.wifi.tries("R58M12345") > n, "it is tried");
    assert!(
        !g.listed("192.168.1.50:5555"),
        "the same numbers on another network are not the phone's network"
    );
    // the user's own click is theirs to make
    let k = g.app.settings.wifi_phones[0].clone();
    wifi::connect_known(&mut g.app, &k);
    g.until(Duration::from_secs(15), "connected by the click", |a| {
        a.devices
            .iter()
            .any(|e| e.serial == "192.168.1.50:5555" && e.state.usable())
    });
    // and back home it is found by itself again
    axross_android_buddy::hostnet::set_override(Some(home));
    assert!(g.listed("192.168.1.50:5555"));
}

/// N4: over a Bluetooth network the peer's address is the phone's own,
/// authenticated by the Bluetooth pairing: another device at the same
/// address is not the phone.
#[test]
fn a_bluetooth_peer_that_is_not_the_remembered_one_is_not_the_phone() {
    use axross_android_buddy::hostnet::{IfaceKind, Neighbor, Route};
    let f = FakeServer::start();
    let p = listening(&f, "R58M12345");
    p.lock().unwrap().android_id = "aaaabbbbccccdddd".into();
    let bt = |mac: &str| {
        let mut s = lan();
        s.ifaces[0].name = "bnep0".into();
        s.ifaces[0].kind = IfaceKind::Bluetooth;
        s.routes = vec![Route {
            iface: "bnep0".into(),
            dest: "192.168.1.0".parse().unwrap(),
            prefix: 24,
            gateway: None,
        }];
        s.neighbors = vec![Neighbor {
            ip: "192.168.1.50".parse().unwrap(),
            mac: mac.into(),
            iface: "bnep0".into(),
        }];
        s
    };
    let mut g = Gui::alone(&f, "btaddr");
    axross_android_buddy::hostnet::set_override(Some(bt("a4:c3:f0:11:22:33")));
    let right = axross_android_buddy::wifi::proof_of("aaaabbbbccccdddd");
    let known = KnownPhone {
        last_addr: Some("192.168.1.50:5555".into()),
        bt_addr: Some("a4:c3:f0:11:22:33".into()),
        ..known_tcpip(right)
    };
    g.app.settings.wifi_phones.push(known.clone());
    // another Bluetooth device at the address: serial and Android ID are
    // right (a relay), the link-layer address is not
    axross_android_buddy::hostnet::set_override(Some(bt("de:ad:be:ef:00:01")));
    wifi::connect_known(&mut g.app, &known);
    g.until(Duration::from_secs(20), "the word", |a| {
        a.wifi.busy.is_none() && a.wifi.status.is_some()
    });
    assert!(
        status(&g.app).contains("Bluetooth device"),
        "{}",
        status(&g.app)
    );
    g.until(Duration::from_secs(5), "let go", |a| {
        !a.devices.iter().any(|e| e.serial == "192.168.1.50:5555")
    });
    // the right one
    axross_android_buddy::hostnet::set_override(Some(bt("a4:c3:f0:11:22:33")));
    wifi::connect_known(&mut g.app, &known);
    g.until(Duration::from_secs(20), "connected", |a| {
        a.devices
            .iter()
            .any(|e| e.serial == "192.168.1.50:5555" && e.state.usable())
    });
    g.until(Duration::from_secs(5), "kept", |a| {
        a.settings.wifi_phones[0].bt_addr.as_deref() == Some("a4:c3:f0:11:22:33")
    });
}

// --- review net-2 Part B: TLS first, plaintext only as a last resort ------------------------------

fn usb_phone_with_sdk(f: &FakeServer, sdk: &str) -> Arc<Mutex<Phone>> {
    let p = phone("R58M12345");
    p.lock()
        .unwrap()
        .props
        .insert("ro.build.version.sdk".into(), sdk.into());
    f.add("R58M12345", "device", p.clone());
    p
}

fn open_tcpip_tab(g: &mut Gui) {
    g.until(Duration::from_secs(10), "the USB phone opened", |a| {
        a.selected
            .as_ref()
            .and_then(|k| a.sessions.get(k))
            .is_some_and(|s| s.device.is_some())
    });
    wifi::open(&mut g.app);
    g.app.wifi.tab = WifiTab::Tcpip;
    g.frame();
}

/// Android 11 and newer: Wireless debugging is the way. Whatever the user
/// ticked, the worker does not switch the phone to adb tcpip.
#[test]
fn an_android_11_phone_is_never_switched_to_adb_tcpip() {
    let f = FakeServer::start();
    let p = usb_phone_with_sdk(&f, "34");
    let mut g = Gui::new(&f, "tls-first-11");
    open_tcpip_tab(&mut g);
    g.app.wifi.plain_optin.insert("R58M12345".into());
    wifi::switch_tcpip(&mut g.app);
    g.until(Duration::from_secs(20), "the refusal", |a| {
        a.wifi.busy.is_none() && a.wifi.status.as_ref().is_some_and(|s| s.1)
    });
    let t = status(&g.app);
    assert!(t.contains("TLS is possible"), "{t}");
    assert!(
        t.contains("Wireless debugging"),
        "it says what to do instead: {t}"
    );
    assert_eq!(f.tcpip_port(&p), None, "adb tcpip was not done");
    assert!(g.app.settings.wifi_phones.is_empty());
}

/// Android 10 and older: no Wireless debugging exists, so the older way is
/// allowed - with the phone's own opt-in, never without it.
#[test]
fn an_android_10_phone_needs_the_opt_in_for_adb_tcpip() {
    let f = FakeServer::start();
    let p = usb_phone_with_sdk(&f, "29");
    let mut g = Gui::new(&f, "tls-first-10");
    open_tcpip_tab(&mut g);
    wifi::switch_tcpip(&mut g.app);
    g.until(Duration::from_secs(20), "the refusal", |a| {
        a.wifi.busy.is_none() && a.wifi.status.as_ref().is_some_and(|s| s.1)
    });
    assert!(status(&g.app).contains("opt-in"), "{}", status(&g.app));
    assert_eq!(f.tcpip_port(&p), None);
    // opted in (the window's box): switched, connected, remembered as opted in
    g.app.wifi.plain_optin.insert("R58M12345".into());
    wifi::switch_tcpip(&mut g.app);
    g.until(Duration::from_secs(25), "connected over Wi-Fi", |a| {
        a.wifi.busy.is_none()
            && a.devices
                .iter()
                .any(|e| e.serial == "192.168.1.50:5555" && e.state.usable())
    });
    assert_eq!(f.tcpip_port(&p), Some(5555));
    let k = &g.app.settings.wifi_phones[0];
    assert!(k.tcpip && k.plain_ok && k.sdk == Some(29), "{k:?}");
}

/// A reconnect never picks the older way by itself where TLS can run: a
/// phone remembered from before the opt-in existed (or of Android 11+) is
/// left to the user, with the words that say how.
#[test]
fn a_tcpip_phone_is_not_reconnected_by_itself_unless_opted_in_and_tls_cannot_run() {
    let f = FakeServer::start();
    let _p = listening(&f, "R58M12345");
    let mut g = Gui::alone(&f, "tls-first-reconnect");
    g.until(Duration::from_secs(10), "the USB phone opened", |a| {
        a.selected
            .as_ref()
            .and_then(|k| a.sessions.get(k))
            .is_some_and(|s| s.device.is_some())
    });
    let mut k = known_tcpip(None);
    // the nets it was reached on: this one
    g.app.wifi.connect_addr = "192.168.1.50:5555".into();
    wifi::connect_typed(&mut g.app);
    g.until(Duration::from_secs(15), "connected once", |a| {
        a.wifi.busy.is_none() && !a.settings.wifi_phones.is_empty()
    });
    // dropped; the entry is Android 11+ and not opted in
    k.sdk = Some(34);
    k.plain_ok = false;
    k.nets = g.app.settings.wifi_phones[0].nets.clone();
    g.app.settings.wifi_phones[0] = k;
    let addr = f.addr;
    std::thread::spawn(move || {
        Adb::new(Server::new(addr).unwrap())
            .disconnect(
                "192.168.1.50:5555",
                &buddy_adb::Ctl::timeout(Duration::from_secs(5)),
            )
            .unwrap();
    })
    .join()
    .unwrap();
    g.until(Duration::from_secs(10), "the link gone", |a| {
        !a.devices.iter().any(|e| e.serial == "192.168.1.50:5555")
    });
    let n = g.app.wifi.tries("R58M12345");
    g.for_time(Duration::from_secs(4));
    assert!(g.app.wifi.tries("R58M12345") > n, "it is tried");
    assert!(
        !g.listed("192.168.1.50:5555"),
        "TLS comes first: the older way is not picked by itself"
    );
    // the same phone, Android 10 and opted in: reconnected as before
    g.app.settings.wifi_phones[0].sdk = Some(29);
    g.app.settings.wifi_phones[0].plain_ok = true;
    g.until(
        Duration::from_secs(40),
        "reconnected (opted in, TLS cannot run)",
        |a| {
            a.devices
                .iter()
                .any(|e| e.serial == "192.168.1.50:5555" && e.state.usable())
        },
    );
}

// ===================== net-8 probes =====================
fn tcpip_known(proof: Option<String>) -> KnownPhone {
    KnownPhone {
        serial: "R58M12345".into(),
        guid: None,
        model: "Pixel 8".into(),
        last_addr: Some("192.168.1.50:5555".into()),
        reconnect: true,
        tcpip: true,
        cache_id: None,
        proof,
        sdk: Some(29),
        plain_ok: true,
        ..Default::default()
    }
}

/// Review net-8 R8-1: a network transport the adb server lists under a HOST
/// NAME (`adb connect phone.lan:5555` typed in a terminal), `localhost`, or a
/// zone that no longer parses is a network transport: a card, plaintext,
/// not trusted - never a cable that opens every private tab.
#[test]
fn host_named_and_unparsable_serials_are_not_a_cable() {
    let serials = [
        "phone.lan:5555",
        "pixel.local:5555",
        "localhost:5555",
        "myphone:5555",
        "[fe80::1%gone0]:5555",
    ];
    let f = FakeServer::start();
    for s in serials {
        f.add(s, "device", phone("R58M12345"));
    }
    f.add("USBSERIAL1", "device", phone("USBSERIAL1"));
    let mut g = Gui::new(&f, "n8host");
    g.until(Duration::from_secs(10), "listed", |a| a.devices.len() >= 6);
    for s in serials {
        assert!(axross_android_buddy::wifi::is_wireless(s), "{s}");
        assert_eq!(
            wifi::security(&g.app, s),
            axross_android_buddy::linksec::Security::Plaintext,
            "{s}"
        );
        assert_eq!(
            wifi::gate(&g.app, s),
            wifi::Gate::Plain,
            "{s}: private tabs open in the clear"
        );
        assert!(!wifi::trusted(&g.app, s), "{s} is trusted as a cable");
        assert!(!buddy_adb::wifi::is_wireless_serial("USBSERIAL1"));
    }
    assert_eq!(
        wifi::gate(&g.app, "USBSERIAL1"),
        wifi::Gate::Open,
        "a cable stays open"
    );
    // (and the worker's gate: no private adb until the question is answered)
    for s in serials {
        assert!(!axross_android_buddy::linkgate::private_adb_ok(s), "{s}");
    }
}

/// R7-6 probe: "Switch to Wi-Fi" refreshes a proof-less legacy entry (the way
/// out the message names).
#[test]
fn switch_to_wifi_refreshes_a_proofless_legacy_entry() {
    let f = FakeServer::start();
    let p = phone("R58M12345");
    p.lock().unwrap().android_id = "aaaabbbbccccdddd".into();
    f.add("R58M12345", "device", p.clone());
    let mut g = Gui::new(&f, "n8sw");
    g.until(Duration::from_secs(10), "usb opened", |a| {
        a.selected
            .as_ref()
            .and_then(|k| a.sessions.get(k))
            .is_some_and(|s| s.device.is_some())
    });
    g.app.settings.wifi_phones.push(tcpip_known(None));
    wifi::open(&mut g.app);
    g.app.wifi.tab = WifiTab::Tcpip;
    g.frame();
    assert!(g.app.wifi.tcpip_phone.is_some());
    g.app.wifi.plain_optin.insert("R58M12345".into());
    wifi::switch_tcpip(&mut g.app);
    g.until(Duration::from_secs(25), "connected over Wi-Fi", |a| {
        a.wifi.busy.is_none()
            && a.devices
                .iter()
                .any(|e| e.serial == "192.168.1.50:5555" && e.state.usable())
    });
    g.for_time(Duration::from_millis(400));
    let k = g.app.settings.wifi_phones.clone();
    let want = axross_android_buddy::wifi::proof_of("aaaabbbbccccdddd");
    assert_eq!(k.len(), 1, "one entry");
    assert_eq!(
        k[0].proof, want,
        "the proof-less entry got the cable's proof"
    );
    assert!(
        g.app.wifi.origin["192.168.1.50:5555"].verified,
        "and the transport is verified"
    );
}

/// R7-6 probe: connect through the fake to a zoned link-local address.
#[test]
fn zoned_link_local_connects_end_to_end() {
    use axross_android_buddy::hostnet::{Iface, IfaceKind, Snapshot, set_override};
    let f = FakeServer::start();
    f.wifi_phone(GUID, "[fe80::1%1]", 37123, phone("R58M12345"));
    f.set_paired(GUID, true);
    f.set_auto_connect(false);
    let mut g = Gui::alone(&f, "n8zone");
    set_override(Some(Snapshot {
        ifaces: vec![Iface {
            name: "lo".into(),
            label: String::new(),
            kind: IfaceKind::Wifi,
            addrs: vec![],
            gateway_serves: false,
            ssid: Some("x".into()),
        }],
        ..Default::default()
    }));
    g.app.wifi.connect_addr = "[fe80::1%lo]:37123".into();
    wifi::connect_typed(&mut g.app);
    g.for_time(Duration::from_secs(4));
    assert!(
        g.app
            .devices
            .iter()
            .any(|e| e.serial.contains("fe80") && e.state.usable()),
        "{}",
        status(&g.app)
    );
}
