//! Review net-10 (fix round 10): what crosses a network link before the
//! user's answer is exactly the allow-list of `buddy_adb::gate` - recorded
//! at the fake adb server, through app starts, a remembered phone, a
//! reconnect and a transport switch - and the smaller findings (R10-2 backup
//! on connect, R10-3 the Companion tab's settings reads, R10-4 the Screen
//! card, R10-5 a proved key does not answer the adb question, R10-6 the
//! pairing advice). Each test was run against its mutation (the fix removed)
//! - see the round's notes.
#![cfg(unix)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::hostnet::{Iface, IfaceKind, Route, Snapshot, set_override};
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeCompanion, FakeServer, Node, Phone};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

type State = Option<App>;

fn turn() -> axross_android_buddy::hostnet::Turn {
    axross_android_buddy::hostnet::Turn::exclusive()
}

const PLAIN: &str = "192.168.77.9:5555";
const TLS_NAMED: &str = "adb-R58M12345-AbCdEf._adb-tls-connect._tcp";

fn harness(addr: SocketAddr, home: PathBuf) -> Harness<'static, State> {
    Harness::builder()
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

fn app_mut<'a>(h: &'a mut Harness<'_, State>) -> &'a mut App {
    h.state_mut().as_mut().unwrap()
}

fn step(h: &mut Harness<'_, State>) {
    h.step();
    std::thread::sleep(Duration::from_millis(10));
}

fn until(
    h: &mut Harness<'_, State>,
    what: &str,
    mut done: impl FnMut(&Harness<'_, State>) -> bool,
) {
    let t = Instant::now();
    while !done(h) {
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

fn home(name: &str) -> PathBuf {
    let h = buddy_fake::scratch::shared(format!("buddy-gate-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&h);
    std::fs::create_dir_all(&h).unwrap();
    h
}

fn wifi_net() -> Snapshot {
    Snapshot {
        ifaces: vec![Iface {
            name: "wlan0".into(),
            label: String::new(),
            kind: IfaceKind::Wifi,
            addrs: vec![],
            gateway_serves: false,
            ssid: Some("home".into()),
        }],
        routes: vec![Route {
            iface: "wlan0".into(),
            dest: "192.168.77.0".parse().unwrap(),
            prefix: 24,
            gateway: None,
        }],
        ..Default::default()
    }
}

fn phone_at(f: &FakeServer, serial: &str, companion: bool) -> Arc<Mutex<Phone>> {
    axross_android_buddy::tlsprobe::set_override(
        "*",
        Some(axross_android_buddy::tlsprobe::Probe::Plain),
    );
    let mut p = Phone::new("Pixel_8");
    p.props.insert("ro.serialno".into(), "R58M12345".into());
    p.props.insert("ro.build.version.sdk".into(), "29".into());
    let p = if companion {
        p.with_companion(FakeCompanion::new())
    } else {
        p
    };
    let p = Arc::new(Mutex::new(p));
    f.add(serial, "device", p.clone());
    p
}

fn opened(h: &mut Harness<'_, State>) -> axross_android_buddy::jobs::DeviceKey {
    until(h, "the phone opened", |h| {
        app(h)
            .selected
            .as_ref()
            .and_then(|k| app(h).sessions.get(k))
            .is_some_and(|s| s.device.is_some())
    });
    app(h).selected.clone().unwrap()
}

/// A clean slate for the process-wide state this binary shares.
fn fresh() {
    buddy_adb::gate::forget_all();
}

/// Device services (not the server's own `host:` requests) logged from
/// `from` on.
fn device_services(f: &FakeServer, from: usize) -> Vec<String> {
    f.services()[from..]
        .iter()
        .filter(|s| !s.starts_with("host:") && !s.starts_with("host-"))
        .cloned()
        .collect()
}

/// What may never be seen on a closed link, by its words (a second line of
/// defence beside the allow-list's own classifier).
const NEVER: &[&str] = &[
    "sync:",
    "/sdcard",
    "dumpsys 'accessibility'",
    "dumpsys 'wifi'",
    "dumpsys 'deviceidle'",
    "enabled_notification_listeners",
    "'role'",
    "'list'",
    "shell,v2,TERM",
    "reboot",
    "tcpip",
    "/Download/",
    "/storage/",
    "/data/data/",
];

/// Every device service from `from` on is on the allow-list.
fn assert_only_the_allow_list(f: &FakeServer, from: usize, when: &str) {
    for s in device_services(f, from) {
        assert!(
            buddy_adb::gate::classify(s.as_bytes()).is_some(),
            "{when}: a service off the pre-answer allow-list reached the phone: {s}"
        );
        for n in NEVER {
            assert!(!s.contains(n), "{when}: {s} carries {n}");
        }
        // (the one file that may be summed is the companion's own APK)
        if s.contains("sha256sum") {
            assert!(
                s.contains("/data/app/") && s.contains("io.github.c0decave.axross.companion"),
                "{when}: {s} sums a file that is not the companion's APK"
            );
        }
    }
}

fn steps(h: &mut Harness<'_, State>, n: usize) {
    for _ in 0..n {
        step(h);
    }
}

const ALL_TABS: [Tab; 14] = [
    Tab::Companion,
    Tab::Screen,
    Tab::Messages,
    Tab::Health,
    Tab::Backup,
    Tab::Apps,
    Tab::Logcat,
    Tab::Shell,
    Tab::Files,
    Tab::Info,
    Tab::Network,
    Tab::Tools,
    Tab::Certs,
    Tab::Modem,
];

fn secret_phone(p: &Arc<Mutex<Phone>>) {
    let mut g = p.lock().unwrap();
    g.files.insert(
        b"/sdcard".to_vec(),
        Node::Dir {
            mode: 0o40770,
            mtime: 1,
        },
    );
    g.files.insert(
        b"/sdcard/divorce-lawyer-notes.txt".to_vec(),
        Node::File {
            data: b"x".to_vec(),
            mode: 0o100660,
            mtime: 1,
        },
    );
}

fn pin_a_key(h: &mut Harness<'_, State>) {
    let pk =
        buddy_companion::secure::PublicKey::new(buddy_companion::secure::Alg::Ed25519, vec![7; 32])
            .unwrap();
    app_mut(h)
        .settings
        .companion_pins
        .insert("R58M12345".into(), pk.to_pin_string());
}

/// R10-1: the window, started on a plain phone and left alone, sends the
/// phone nothing off the allow-list - on every tab, with a paired key, after
/// a restart of the program with the phone remembered, after a reconnect (a
/// new transport id) and after the phone switched from the cable to the
/// network. Then the answer: the listing arrives.
#[test]
fn r10_1_before_the_answer_only_the_allow_list_crosses() {
    let _t = turn();
    fresh();
    set_override(Some(wifi_net()));
    let f = FakeServer::start();
    let p = phone_at(&f, PLAIN, true);
    secret_phone(&p);
    let h0 = home("r10-1");
    let mut h = harness(f.addr, h0.clone());
    let key = opened(&mut h);
    steps(&mut h, 60);
    for tab in ALL_TABS {
        app_mut(&mut h).sessions.get_mut(&key).unwrap().tab = tab;
        steps(&mut h, 25);
    }
    assert_only_the_allow_list(&f, 0, "started and every tab shown");
    assert!(
        app(&h).sessions[&key].files.remote.items.is_empty(),
        "a listing of the phone's files is held before the answer"
    );
    // (what follows the open did not even start: the window does not ask
    // and get refused - it waits)
    assert!(
        !app(&h).sessions[&key].work_started,
        "the open's work started before the answer"
    );
    assert!(
        app(&h).sessions[&key].notice.is_none(),
        "{:?}",
        app(&h).sessions[&key].notice
    );
    // (a paired key opens Messages and the Companion tab: still only the list)
    pin_a_key(&mut h);
    for tab in [Tab::Messages, Tab::Companion, Tab::Messages] {
        app_mut(&mut h).sessions.get_mut(&key).unwrap().tab = tab;
        steps(&mut h, 40);
    }
    assert_only_the_allow_list(&f, 0, "a paired key");
    // (the program started again with the phone remembered)
    drop(h);
    let from = f.services().len();
    let mut h = harness(f.addr, h0.clone());
    let key = opened(&mut h);
    steps(&mut h, 60);
    for tab in ALL_TABS {
        app_mut(&mut h).sessions.get_mut(&key).unwrap().tab = tab;
        steps(&mut h, 10);
    }
    assert_only_the_allow_list(&f, from, "after a restart of the program");
    assert!(
        device_services(&f, from).len() >= 2,
        "the restart did open the phone"
    );
    // (a reconnect: the same address under a new transport id)
    let from = f.services().len();
    let old = app(&h).selected.clone().unwrap();
    let tid = app(&h)
        .devices
        .iter()
        .find(|e| e.serial == PLAIN)
        .unwrap()
        .transport_id
        .unwrap();
    f.replug(tid);
    until(&mut h, "the new transport", |a| {
        app(a)
            .devices
            .iter()
            .any(|e| e.serial == PLAIN && e.transport_id != Some(tid))
    });
    steps(&mut h, 60);
    for tab in ALL_TABS {
        if let Some(k) = app(&h).selected.clone()
            && let Some(s) = app_mut(&mut h).sessions.get_mut(&k)
        {
            s.tab = tab;
        }
        steps(&mut h, 8);
    }
    let _ = old;
    assert_only_the_allow_list(&f, from, "after a reconnect");
    // (the answer: now the listing comes, and the sweep and the backup state)
    let key = app(&h).selected.clone().unwrap();
    axross_android_buddy::ui::wifi::acknowledge(app_mut(&mut h), PLAIN);
    until(&mut h, "the listing after the answer", |h| {
        app(h).sessions[&key]
            .files
            .remote
            .items
            .iter()
            .any(|e| e.name == b"divorce-lawyer-notes.txt")
    });
    assert!(
        f.services().iter().any(|s| s.starts_with("sync:")),
        "sync after the answer"
    );
    assert!(app(&h).sessions[&key].work_started);
    drop(h);
    set_override(None);
}

/// R10-1, the transport switch: a phone on the cable goes to the network
/// (adb tcpip, then unplugged): its network transport is asked nothing off
/// the list although the cable's was open.
#[test]
fn r10_1_a_switch_from_the_cable_to_the_network_asks_first() {
    let _t = turn();
    fresh();
    set_override(Some(wifi_net()));
    let f = FakeServer::start();
    let p = phone_at(&f, "R58M12345", true);
    secret_phone(&p);
    let mut h = harness(f.addr, home("r10-1-switch"));
    let key = opened(&mut h);
    until(&mut h, "the cable's listing", |h| {
        !app(h).sessions[&key].files.remote.items.is_empty()
    });
    // (the cable goes, the network transport of the same phone appears)
    let cable = app(&h)
        .devices
        .iter()
        .find(|e| e.serial == "R58M12345")
        .unwrap()
        .transport_id
        .unwrap();
    f.unplug(cable);
    steps(&mut h, 20);
    let from = f.services().len();
    f.add(PLAIN, "device", p.clone());
    until(&mut h, "the network transport listed", |a| {
        app(a).sessions.keys().any(|k| k.serial == PLAIN)
    });
    let key = app(&h)
        .sessions
        .keys()
        .find(|k| k.serial == PLAIN)
        .cloned()
        .unwrap();
    app_mut(&mut h).selected = Some(key.clone());
    until(&mut h, "the network transport opened", |a| {
        app(a).sessions[&key].device.is_some()
    });
    for tab in ALL_TABS {
        app_mut(&mut h).sessions.get_mut(&key).unwrap().tab = tab;
        steps(&mut h, 15);
    }
    assert_only_the_allow_list(&f, from, "after a switch to the network");
    assert!(app(&h).sessions[&key].files.remote.items.is_empty());
    set_override(None);
}

/// R10-1 at the lowest layer: the adb layer itself refuses a service that is
/// not on the list - whoever asks - and the server never sees it.
#[test]
fn r10_1_the_adb_layer_refuses_what_is_not_on_the_list() {
    let _t = turn();
    fresh();
    let f = FakeServer::start();
    let p = phone_at(&f, PLAIN, false);
    secret_phone(&p);
    let adb = Adb::new(Server::new(f.addr).unwrap());
    let t = buddy_adb::devices::Transport {
        serial: PLAIN.into(),
        transport_id: Some(1),
    };
    let ctl = buddy_adb::Ctl::timeout(Duration::from_secs(5));
    let dev = buddy_device::Device::open(&adb, &t, &ctl).expect("features are the server's");
    // (not said open: closed)
    for svc in [
        &b"sync:"[..],
        b"shell,v2,raw:ls '/sdcard'",
        b"exec:cat '/sdcard/divorce-lawyer-notes.txt'",
        b"shell:",
        b"localabstract:something",
    ] {
        let e = adb.open(&t, svc, &ctl).err().expect("refused");
        assert!(e.to_string().contains("not been accepted"), "{e}");
    }
    assert!(buddy_device::files::list(&dev, b"/sdcard", &ctl).is_err());
    assert!(
        !f.services()
            .iter()
            .any(|s| s.contains("sdcard") || s.starts_with("sync:"))
    );
    // (what is on the list goes)
    assert!(dev.text(&buddy_device::Cmd::new("true")).is_ok());
    // (said open: the same call goes)
    buddy_adb::gate::set(PLAIN, true);
    assert!(buddy_device::files::list(&dev, b"/sdcard", &ctl).is_ok());
    buddy_adb::gate::set(PLAIN, false);
    fresh();
}

/// The doc prints the list the adb layer enforces, item for item.
#[test]
fn r10_1_the_doc_prints_the_allow_list() {
    let doc = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/PHONE-NETWORK.md"),
    )
    .unwrap();
    for it in buddy_adb::gate::ALLOWED {
        assert!(
            doc.contains(it.what),
            "docs/PHONE-NETWORK.md lacks: {}",
            it.what
        );
        assert!(
            doc.contains(it.why),
            "docs/PHONE-NETWORK.md lacks the reason: {}",
            it.why
        );
    }
    // (and the claim that was false: nothing sent until you answer)
    for f in ["docs/PHONE-NETWORK.md", "CHANGELOG.md", "src/nextstep.rs"] {
        let t = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(f))
            .unwrap();
        assert!(
            !t.contains("nothing is sent to it, and nothing is read from it"),
            "{f} still says nothing is sent before the answer"
        );
    }
}

/// Review net-11 R11-3: what crosses before the answer is said as it is -
/// in the clear, with the serial number and the Android ID named - on the
/// card, in the doc and in the release notes; no "not public", no "nothing
/// else".
#[test]
fn r11_3_the_words_say_what_crosses_in_the_clear() {
    let card = axross_android_buddy::nextstep::Msg::PhoneWaitsForAnswer.text();
    for w in ["in the clear", "serial number", "Android ID", "model"] {
        assert!(card.contains(w), "the card does not say {w:?}: {card}");
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let doc = std::fs::read_to_string(root.join("docs/PHONE-NETWORK.md")).unwrap();
    assert!(
        !doc.contains("(not public)"),
        "the doc calls the Android ID not public"
    );
    assert!(
        !doc.contains("Exactly this list"),
        "the doc says the list is all that crosses"
    );
    for w in ["in the clear", "raw Android ID", "adb's own", "public key"] {
        assert!(doc.contains(w), "the doc does not say {w:?}");
    }
    assert!(
        axross_android_buddy::linksec::BACKUP_WAITS.contains("No files or settings are read"),
        "Nothing is read ... is false: the identity is"
    );
    assert!(!axross_android_buddy::linksec::BACKUP_WAITS.contains("Nothing is read"));
}

/// The companion's package names the gate lets through are the companion's.
#[test]
fn r10_1_the_gate_knows_the_companion_s_package() {
    assert_eq!(
        buddy_adb::gate::COMPANION_PACKAGES,
        [
            buddy_companion::setup::PACKAGE,
            buddy_companion::setup::DEBUG_PACKAGE
        ]
    );
    assert!(buddy_companion::setup::CLASS_PREFIX == buddy_companion::setup::PACKAGE);
}

/// R10-2: "Backup on connect" on a network phone waits for the answer, says
/// so on the card, and runs right after it.
#[test]
fn r10_2_backup_on_connect_waits_for_the_answer_and_then_runs() {
    let _t = turn();
    fresh();
    let state = home("r10-2-state");
    // SAFETY: set before any worker of this test reads it; every test of
    // this binary takes the turn first
    unsafe { std::env::set_var("BUDDY_STATE_DIR", &state) };
    set_override(Some(wifi_net()));
    let f = FakeServer::start();
    let p = phone_at(&f, PLAIN, true);
    {
        let mut g = p.lock().unwrap();
        for k in 0..5u32 {
            g.files.insert(
                format!("/sdcard/DCIM/Camera/IMG_{k:04}.jpg").into_bytes(),
                Node::File {
                    data: vec![k as u8; 1000],
                    mode: 0o660,
                    mtime: 1_700_000_000 + k,
                },
            );
        }
        g.files.insert(b"/sdcard/DCIM/Camera".to_vec(), Node::dir());
    }
    let aid = p.lock().unwrap().android_id.clone();
    let target = state.join("Backups");
    let id = axross_android_buddy::backup::PhoneId::new("R58M12345", &aid, "Pixel_8");
    axross_android_buddy::backup::save_state(
        &id,
        &axross_android_buddy::backup::PhoneState {
            config: axross_android_buddy::backup::Config {
                target: Some(target.clone()),
                auto: true,
                ..Default::default()
            },
            interrupted: false,
            last: None,
        },
    )
    .unwrap();
    let mut h = harness(f.addr, home("r10-2"));
    let key = opened(&mut h);
    app_mut(&mut h).sessions.get_mut(&key).unwrap().tab = Tab::Files;
    steps(&mut h, 80);
    assert!(
        app(&h).sessions[&key].backup.outcome.is_none(),
        "ran before the answer"
    );
    assert!(
        !target.join(id.folder()).exists(),
        "wrote before the answer"
    );
    assert!(
        has_text(&h, axross_android_buddy::linksec::BACKUP_WAITS),
        "the card does not say the backup waits"
    );
    assert!(app(&h).sessions[&key].backup.waits_for_answer());
    axross_android_buddy::ui::wifi::acknowledge(app_mut(&mut h), PLAIN);
    until(&mut h, "the backup after the answer", |h| {
        app(h).sessions[&key].backup.outcome.is_some()
    });
    let o = app(&h).sessions[&key]
        .backup
        .outcome
        .clone()
        .unwrap()
        .unwrap();
    assert_eq!(o.copied, 5, "{o:?}");
    assert!(!app(&h).sessions[&key].backup.waits_for_answer());
    set_override(None);
}

/// R10-3: the Companion tab reads the phone's settings (accessibility,
/// notification listeners, battery exemption, default SMS app) only after the
/// answer; before it says so, with the way.
#[test]
fn r10_3_the_companion_tab_reads_settings_after_the_answer() {
    let _t = turn();
    fresh();
    set_override(Some(wifi_net()));
    let f = FakeServer::start();
    phone_at(&f, PLAIN, true);
    let mut h = harness(f.addr, home("r10-3"));
    let key = opened(&mut h);
    app_mut(&mut h).sessions.get_mut(&key).unwrap().tab = Tab::Companion;
    steps(&mut h, 60);
    let seen = f.services();
    assert!(
        seen.iter().any(|s| s.contains("pm 'path'")),
        "the package read is the list's"
    );
    for n in [
        "accessibility",
        "enabled_notification_listeners",
        "deviceidle",
        "'role'",
        "sms_default",
    ] {
        assert!(
            !seen.iter().any(|s| s.contains(n)),
            "{n} was read before the answer"
        );
    }
    assert!(has_text(
        &h,
        "read once you answer the connection's question"
    ));
    let from = f.services().len();
    axross_android_buddy::ui::wifi::acknowledge(app_mut(&mut h), PLAIN);
    until(&mut h, "the settings read after the answer", |_| {
        f.services()[from..]
            .iter()
            .any(|s| s.contains("accessibility"))
    });
    set_override(None);
}

/// R10-5: a Wireless-debugging transport whose companion key was proved is
/// still not open: only the user answers the adb question; the key opens the
/// companion's own pages.
#[test]
fn r10_5_a_proved_key_does_not_answer_the_adb_question() {
    use axross_android_buddy::ui::wifi::{Gate, gate};
    let _t = turn();
    fresh();
    set_override(Some(wifi_net()));
    let f = FakeServer::start();
    phone_at(&f, TLS_NAMED, true);
    let mut h = harness(f.addr, home("r10-5"));
    let _key = opened(&mut h);
    assert_eq!(gate(app(&h), TLS_NAMED), Gate::Unverified);
    let pk =
        buddy_companion::secure::PublicKey::new(buddy_companion::secure::Alg::Ed25519, vec![7; 32])
            .unwrap();
    let _guard = buddy_companion::secure::note_authenticated(
        TLS_NAMED,
        buddy_companion::secure::Authenticated {
            phone: "R58M12345".into(),
            key: pk,
        },
    );
    assert!(axross_android_buddy::ui::wifi::companion_authenticated(
        TLS_NAMED
    ));
    steps(&mut h, 30);
    assert_eq!(
        gate(app(&h), TLS_NAMED),
        Gate::Unverified,
        "a proved key answered the adb question"
    );
    assert!(!axross_android_buddy::linkgate::private_adb_ok(TLS_NAMED));
    axross_android_buddy::ui::wifi::acknowledge(app_mut(&mut h), TLS_NAMED);
    steps(&mut h, 5);
    assert_eq!(gate(app(&h), TLS_NAMED), Gate::Open);
    set_override(None);
}

/// R10-4: the Screen card says why the live view needs the adb answer even
/// with a paired key, that no encrypted-only way exists today, and the next
/// step.
#[test]
fn r10_4_the_screen_card_explains() {
    let _t = turn();
    fresh();
    set_override(Some(wifi_net()));
    let f = FakeServer::start();
    phone_at(&f, PLAIN, true);
    let mut h = harness(f.addr, home("r10-4"));
    let key = opened(&mut h);
    for paired in [false, true] {
        if paired {
            pin_a_key(&mut h);
        }
        app_mut(&mut h).sessions.get_mut(&key).unwrap().tab = Tab::Screen;
        steps(&mut h, 10);
        assert!(
            has_text(&h, "Why this page waits for your answer"),
            "paired: {paired}"
        );
        assert!(has_text(&h, "unlock PIN"), "what rides on adb");
        assert!(has_text(
            &h,
            "The encrypted connection through the companion carries those parts too"
        ));
        assert!(has_text(&h, "Next: set up the encrypted connection"));
        assert!(
            has_button_text(&h, "Continue anyway (this phone, this session)"),
            "the way on is a button"
        );
    }
    // (the other cards do not carry the Screen text)
    app_mut(&mut h).sessions.get_mut(&key).unwrap().tab = Tab::Files;
    steps(&mut h, 10);
    assert!(!has_text(&h, "Why this page waits for your answer"));
    set_override(None);
}

fn has_button_text(h: &Harness<'_, State>, label: &str) -> bool {
    h.query_all_by_role_and_label(egui::accesskit::Role::Button, label)
        .next()
        .is_some()
}

/// R10-6: the pairing advice does not call a link encrypted that cannot be
/// (Bluetooth-PAN): it says what protects the pairing there.
#[test]
fn r10_6_the_pairing_advice_names_what_protects_it() {
    let e = buddy_companion::Error::NotAuthenticated("x".into()).to_string();
    assert!(!e.contains("encrypted connection"), "{e}");
    assert!(e.contains("on this link") && e.contains("number"), "{e}");
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    for f in [
        "src/ui/companion_tab.rs",
        "crates/buddy-companion/src/session.rs",
    ] {
        let t = std::fs::read_to_string(root.join(f)).unwrap();
        assert!(!t.contains("or an encrypted connection"), "{f}");
    }
}

/// R10-9: after `tcpip:` the fake's adbd leaves the list and comes back under
/// a new id a moment later; a caller that looks in between (a loaded
/// machine) found "device not found". The wait is for the new id, not for a
/// lucky moment.
#[test]
fn r10_9_a_tcpip_restart_is_waited_for() {
    let _t = turn();
    fresh();
    let f = FakeServer::start();
    let p = phone_at(&f, "R58M12345", false);
    let id = f.transport_of("R58M12345").unwrap();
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
    // (a slow machine: the caller comes late, inside the restart)
    std::thread::sleep(Duration::from_millis(90));
    let back = f
        .wait_listed_anew("R58M12345", id, Duration::from_secs(10))
        .expect("adbd came back");
    assert_ne!(back, id);
    let t = buddy_adb::Transport {
        serial: "R58M12345".into(),
        transport_id: Some(back),
    };
    buddy_device::Device::open(&adb, &t, &buddy_adb::Ctl::timeout(Duration::from_secs(5)))
        .expect("the phone is there under its new id");
    let _ = p;
}
