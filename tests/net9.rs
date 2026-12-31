//! Review net-9 (fix round 9), the probes made permanent: R9-1 a drop on the
//! window is held by the same gate as the page, R8-1 the adb server's `usb:`
//! field is the proof of a cable, R9-3/R9-4 marks and the companion's
//! install behind the question. Each test is run against its mutation (the
//! fix removed) - see the round's notes.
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

#[derive(Debug)]
struct Dropped(PathBuf);
impl egui::DroppedFile for Dropped {
    fn path(&self) -> &std::path::Path {
        &self.0
    }
    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|e| e.to_string())
    }
}

fn copies(f: &FakeServer, id: u64, needle: &[u8]) -> Vec<String> {
    let p = f.phone(id);
    let p = p.lock().unwrap();
    p.files
        .iter()
        .filter_map(|(k, v)| match v {
            Node::File { data, .. } if data == needle => {
                Some(String::from_utf8_lossy(k).into_owned())
            }
            _ => None,
        })
        .collect()
}

fn drop_file(h: &mut Harness<'_, State>, path: PathBuf) {
    h.input_mut().dropped_files = vec![Arc::new(Dropped(path))];
    step(h);
    h.input_mut().dropped_files.clear();
    for _ in 0..30 {
        step(h);
    }
}

fn installed(f: &FakeServer, id: u64) -> usize {
    f.phone(id).lock().unwrap().installed.len()
}

/// R9-1: a file dropped on the window while the connection's question is
/// open (plaintext, or encrypted but unverified) is not taken on any tab -
/// not copied, not installed, not typed - and says what to do; after the
/// answer the same drop works.
fn a_drop_is_held_by_the_question(serial: &str, title: &str) {
    set_override(Some(wifi_net()));
    let f = FakeServer::start();
    let p = phone_at(&f, serial, false);
    let id = f.transport_of(serial).unwrap();
    let _ = p;
    let mut h = harness(f.addr, home(&format!("drop-{}", title.len())));
    let key = opened(&mut h);
    assert!(axross_android_buddy::ui::wifi::needs_plain_ack(
        app(&h),
        serial
    ));
    let src = home(&format!("drop-src-{}", title.len()));
    std::fs::write(src.join("secret.txt"), b"TOPSECRET-9").unwrap();
    let signer = buddy_fake::zipw::TestSigner::new("a");
    std::fs::write(
        src.join("x.apk"),
        buddy_fake::apk::base("org.example.leak", 1, &signer),
    )
    .unwrap();
    for (tab, file) in [
        (Tab::Shell, "secret.txt"),
        (Tab::Files, "secret.txt"),
        (Tab::Apps, "x.apk"),
        (Tab::Screen, "secret.txt"),
        (Tab::Tools, "secret.txt"),
    ] {
        app_mut(&mut h).sessions.get_mut(&key).unwrap().tab = tab;
        step(&mut h);
        step(&mut h);
        assert!(has_text(&h, title), "the card is up on {tab:?}");
        app_mut(&mut h).sessions.get_mut(&key).unwrap().notice = None;
        drop_file(&mut h, src.join(file));
        assert!(
            copies(&f, id, b"TOPSECRET-9").is_empty(),
            "{tab:?}: a file reached the phone"
        );
        assert_eq!(installed(&f, id), 0, "{tab:?}: an APK was installed");
        let s = &app(&h).sessions[&key];
        assert!(s.files.drop_choice.is_none(), "{tab:?}: a drop question");
        assert!(
            s.notice
                .as_ref()
                .is_some_and(|(t, bad)| *bad && t.contains("Nothing was dropped")),
            "{tab:?}: no notice with the next step: {:?}",
            s.notice
        );
        assert!(has_text(&h, title), "{tab:?}: the card is still up");
    }
    // the answer: the same drop is taken
    axross_android_buddy::ui::wifi::acknowledge(app_mut(&mut h), serial);
    app_mut(&mut h).sessions.get_mut(&key).unwrap().tab = Tab::Apps;
    step(&mut h);
    step(&mut h);
    drop_file(&mut h, src.join("x.apk"));
    until(&mut h, "the APK installed after the answer", |_| {
        installed(&f, id) == 1
    });
    set_override(None);
}

#[test]
fn r9_1_a_drop_over_a_plaintext_link_with_the_card_up_does_nothing() {
    let _t = turn();
    a_drop_is_held_by_the_question(PLAIN, "This phone's connection is not encrypted");
}

#[test]
fn r9_1_a_drop_over_an_unverified_link_with_the_card_up_does_nothing() {
    let _t = turn();
    a_drop_is_held_by_the_question(TLS_NAMED, axross_android_buddy::linksec::UNVERIFIED_TITLE);
}

/// R8-1 refinement (the probe's formats, through `devices-l` and the
/// window): the `usb:` field makes a cable - also for a serial with a colon
/// in it - and a listed transport without it is a network one whatever its
/// name looks like.
#[test]
fn r8_1_the_usb_field_of_the_list_is_the_proof_of_a_cable() {
    use axross_android_buddy::linksec::{Security, classify};
    use buddy_adb::devices::parse_devices_l;
    let serials = [
        "emulator-5554",
        "0123456789ABCDEF",
        "123456789",
        "adb-R58M12345-AbCdEf._adb-tls-connect._tcp",
        "ADB-R58M12345-AbCdEf._ADB-TLS-CONNECT._TCP",
        "adb-R58M12345-AbCdEf",
        "localhost:5555",
        "127.0.0.1:5555",
        "vsock:2:5555",
        "tcp:5555",
        "local:5555",
        "[::1]:5555",
        "[fe80::1%3]:5555",
        "fe80::1",
        "192.168.1.5",
        "00:11:22:33:44:55",
        "a4-ca-a0-11-22-33",
        "phone.local",
        "phone.lan:5555",
        "R58M12345:5555",
        "serial@host",
        "host.example.com",
        "10.0.0.5:5555-abc",
        "Android-TV_1.2",
    ];
    for s in serials {
        for with_usb in [true, false] {
            let line = format!(
                "{s}\tdevice {}transport_id:1\n",
                if with_usb { "usb:1-2 " } else { "" }
            );
            let (l, _) = parse_devices_l(line.as_bytes());
            let Some(e) = l.first() else { continue };
            let got = classify(&e.serial, Some(!e.usb.is_empty()), false, false);
            // (an emulator is local; the server's own mDNS name is a
            // network transport whatever a field says; else the list's
            // `usb:` field decides)
            let want = if axross_android_buddy::linksec::is_emulator(s) {
                Security::Usb
            } else if s == "adb-R58M12345-AbCdEf._adb-tls-connect._tcp" {
                Security::Wireless
            } else if with_usb {
                Security::Usb
            } else {
                Security::Plaintext
            };
            assert_eq!(got, want, "{s} (usb field: {with_usb})");
        }
    }
}

/// R8-1 in the window: a phone whose own serial holds a colon, on a cable
/// (it has the `usb:` field), asks nothing and carries no mark; a listed
/// transport without the field and without a colon (`192.168.1.5`) is a
/// network one and asks.
#[test]
fn r8_1_a_colon_serial_on_a_cable_asks_nothing_and_a_bare_address_asks() {
    use axross_android_buddy::linksec::OVER_ADB_MARK;
    let _t = turn();
    set_override(Some(wifi_net()));
    let f = FakeServer::start();
    let mac = phone_at(&f, "00:11:22:33:44:55", false);
    mac.lock().unwrap().usb = Some(true);
    let mut h = harness(f.addr, home("macserial"));
    let key = opened(&mut h);
    assert!(
        !axross_android_buddy::ui::wifi::needs_plain_ack(app(&h), "00:11:22:33:44:55"),
        "a cable asks nothing"
    );
    assert!(axross_android_buddy::linkgate::private_adb_ok(
        "00:11:22:33:44:55"
    ));
    app_mut(&mut h).sessions.get_mut(&key).unwrap().tab = Tab::Files;
    step(&mut h);
    step(&mut h);
    assert!(!has_text(&h, "is not encrypted"));
    assert!(!has_text(&h, OVER_ADB_MARK), "no mark on a cable");
    drop(h);
    let f = FakeServer::start();
    let bare = phone_at(&f, "192.168.1.5", false);
    bare.lock().unwrap().usb = Some(false);
    let mut h = harness(f.addr, home("bare"));
    let key = opened(&mut h);
    assert!(axross_android_buddy::ui::wifi::needs_plain_ack(
        app(&h),
        "192.168.1.5"
    ));
    assert!(!axross_android_buddy::linkgate::private_adb_ok(
        "192.168.1.5"
    ));
    app_mut(&mut h).sessions.get_mut(&key).unwrap().tab = Tab::Files;
    step(&mut h);
    step(&mut h);
    assert!(has_text(&h, "This phone's connection is not encrypted"));
    set_override(None);
}

fn has_button(h: &Harness<'_, State>, label: &str) -> bool {
    h.query_all_by_role_and_label(egui::accesskit::Role::Button, label)
        .next()
        .is_some()
}

fn buttons_with(h: &Harness<'_, State>, part: &str) -> usize {
    h.query_all_by_role(egui::accesskit::Role::Button)
        .filter(|n| {
            egui_kittest::kittest::NodeT::accesskit_node(n)
                .label()
                .is_some_and(|l| l.contains(part))
        })
        .count()
}

/// R9-4: the Companion tab over a plaintext link does not offer the install,
/// the update, the uninstall or the grants behind no card: it says why, names
/// the cable and the phone itself as the next step, and the explicit button
/// is the second way; the answer opens them. (The worker half: net9_install.)
#[test]
fn r9_4_the_companion_tab_asks_before_it_offers_an_install_over_a_plain_link() {
    use axross_android_buddy::linksec::COMPANION_ADB_TEXT;
    let _t = turn();
    set_override(Some(wifi_net()));
    let f = FakeServer::start();
    phone_at(&f, PLAIN, false);
    let mut h = harness(f.addr, home("p9inst"));
    let key = opened(&mut h);
    app_mut(&mut h).sessions.get_mut(&key).unwrap().tab = Tab::Companion;
    for _ in 0..40 {
        step(&mut h);
    }
    // no card in front of the pairing, the mark on the page
    assert!(!has_text(&h, "This phone's connection is not encrypted"));
    assert!(has_text(&h, axross_android_buddy::linksec::OVER_ADB_MARK));
    // the install is not offered; the way is said
    assert!(has_text(&h, &COMPANION_ADB_TEXT[..60]), "the reason");
    assert!(has_text(&h, "by cable"), "the next step");
    assert_eq!(buttons_with(&h, "Install 0."), 0, "an install button");
    assert_eq!(buttons_with(&h, "from this download"), 0);
    assert_eq!(buttons_with(&h, "Uninstall"), 0);
    assert_eq!(buttons_with(&h, "Update"), 0, "an update button");
    assert_eq!(buttons_with(&h, "Grant"), 0);
    let explicit = "Install or change over this link anyway (in the clear)";
    assert!(has_button(&h, explicit));
    // the explicit answer is the card's answer: it opens the page's adb part
    h.get_by_role_and_label(egui::accesskit::Role::Button, explicit)
        .click_accesskit();
    for _ in 0..4 {
        step(&mut h);
    }
    assert!(!axross_android_buddy::ui::wifi::needs_plain_ack(
        app(&h),
        PLAIN
    ));
    assert!(!has_button(&h, explicit));
    assert!(!has_text(&h, "by cable, or on the phone itself"));
    set_override(None);
}

/// R9-3: the Messages page marks its adb part and, while the question is
/// open, its Google Messages read is shut (said, with the way).
#[test]
fn r9_3_messages_marks_its_adb_part_and_shuts_it_with_the_question() {
    use axross_android_buddy::linksec::OVER_ADB_MARK;
    let _t = turn();
    set_override(Some(wifi_net()));
    let f = FakeServer::start();
    phone_at(&f, PLAIN, true);
    let mut h = harness(f.addr, home("p9msg"));
    let key = opened(&mut h);
    // (a paired key opens the page: pin one for this phone)
    let pk =
        buddy_companion::secure::PublicKey::new(buddy_companion::secure::Alg::Ed25519, vec![7; 32])
            .unwrap();
    app_mut(&mut h)
        .settings
        .companion_pins
        .insert("R58M12345".into(), pk.to_pin_string());
    app_mut(&mut h).sessions.get_mut(&key).unwrap().tab = Tab::Messages;
    for _ in 0..8 {
        step(&mut h);
    }
    // (the identity read decides which phone this is; wait for it)
    until(&mut h, "the page, no card", |a| {
        axross_android_buddy::ui::wifi::companion_paired(app(a), PLAIN)
    });
    assert!(!has_text(&h, "This phone's connection is not encrypted"));
    assert!(has_text(&h, OVER_ADB_MARK));
    assert!(!app(&h).sessions[&key].messages.adb_open);
    assert!(app(&h).sessions[&key].messages.over_adb);
    // answered: the part opens
    axross_android_buddy::ui::wifi::acknowledge(app_mut(&mut h), PLAIN);
    for _ in 0..4 {
        step(&mut h);
    }
    assert!(app(&h).sessions[&key].messages.adb_open);
    set_override(None);
}

/// R9-1: a confirmed dialog (a restart asked and said yes to) is another way
/// into an action: with the question open it does nothing and says why; after
/// the answer the same dialog restarts the phone.
#[test]
fn r9_1_a_confirmed_dialog_over_a_shut_link_does_nothing() {
    let _t = turn();
    set_override(Some(wifi_net()));
    let f = FakeServer::start();
    let p = phone_at(&f, PLAIN, false);
    let mut h = harness(f.addr, home("p9ask"));
    let key = opened(&mut h);
    let ask = || {
        (
            "Restart the phone".to_owned(),
            "Restart into: System.".to_owned(),
            "Restart".to_owned(),
            axross_android_buddy::ui::AskAction::Reboot(buddy_adb::RebootTarget::System),
        )
    };
    app_mut(&mut h).open_ask(&key, ask());
    step(&mut h);
    app_mut(&mut h).ask_yes();
    for _ in 0..30 {
        step(&mut h);
    }
    assert!(p.lock().unwrap().reboots.is_empty(), "a restart was sent");
    assert!(
        app(&h).sessions[&key]
            .notice
            .as_ref()
            .is_some_and(|(t, _)| t.contains("Nothing was done")),
        "{:?}",
        app(&h).sessions[&key].notice
    );
    axross_android_buddy::ui::wifi::acknowledge(app_mut(&mut h), PLAIN);
    step(&mut h);
    app_mut(&mut h).open_ask(&key, ask());
    step(&mut h);
    app_mut(&mut h).ask_yes();
    until(&mut h, "the restart after the answer", |_| {
        !p.lock().unwrap().reboots.is_empty()
    });
    set_override(None);
}

/// R9-3: the pages that are both - Screen, Messages, Companion, Clipboard -
/// are exactly
/// the ones that say which part runs over adb; no other page has such a line.
#[test]
fn r9_3_the_mixed_pages_say_which_part_runs_over_adb() {
    use axross_android_buddy::ui::wifi::{Channel, adb_part, tab_channel};
    let mixed: Vec<Tab> = Tab::ALL
        .into_iter()
        .filter(|t| tab_channel(*t) == Channel::Mixed)
        .collect();
    assert_eq!(
        mixed,
        [Tab::Screen, Tab::Messages, Tab::Companion, Tab::Clipboard]
    );
    for t in Tab::ALL {
        assert_eq!(
            tab_channel(t) == Channel::Mixed,
            !adb_part(t).is_empty(),
            "{t:?}"
        );
    }
}
