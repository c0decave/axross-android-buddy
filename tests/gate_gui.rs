//! The gate in front of private data (review net-2 R4), in the real window:
//! every tab that carries private data asks first over a connection that is
//! not encrypted, and over an encrypted one nothing has verified - and the
//! workers' half of the gate holds where a tab went on by itself (the
//! Messages tab's Google Messages read), and the other pane of Files.
#![cfg(unix)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::hostnet::{Iface, IfaceKind, Route, Snapshot, set_override};
use axross_android_buddy::messages::MsgCmd;
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeCompanion, FakeServer, Phone};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

type State = Option<App>;

/// The computer's network and the gate's registry are the process's: the
/// tests of this binary take turns.
static TURN: Mutex<()> = Mutex::new(());

fn turn() -> (
    std::sync::MutexGuard<'static, ()>,
    axross_android_buddy::hostnet::Turn,
) {
    let g = TURN.lock().unwrap_or_else(|e| e.into_inner());
    (g, axross_android_buddy::hostnet::Turn::exclusive())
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

/// Every private tab asks first; none shows its content; the answer opens it.
fn every_private_tab_asks(serial: &str, title: &str, yes: &str) {
    set_override(Some(wifi_net()));
    let f = FakeServer::start();
    phone_at(&f, serial, false);
    let mut h = harness(f.addr, home(&format!("tabs-{}", title.len())));
    let key = opened(&mut h);
    assert!(axross_android_buddy::ui::wifi::needs_plain_ack(
        app(&h),
        serial
    ));
    let tabs = [
        Tab::Screen,
        Tab::Messages,
        Tab::Companion,
        Tab::Files,
        Tab::Network,
        Tab::Modem,
        Tab::Certs,
        Tab::Apps,
        Tab::Logcat,
        Tab::Shell,
        Tab::Health,
        Tab::Info,
        Tab::Tools,
        Tab::Backup,
    ];
    for tab in tabs {
        if tab == Tab::Companion {
            // (the way to the proof, over either card: open, see below and
            // the plaintext test)
            continue;
        }
        assert!(
            axross_android_buddy::ui::wifi::tab_is_private(tab),
            "{tab:?} is not gated"
        );
        app_mut(&mut h).sessions.get_mut(&key).unwrap().tab = tab;
        step(&mut h);
        step(&mut h);
        assert!(has_text(&h, title), "{tab:?}: no question");
        assert!(
            h.query_all_by_role_and_label(egui::accesskit::Role::Button, yes)
                .next()
                .is_some(),
            "{tab:?}: no button"
        );
    }
    // the workers' half: closed until answered
    assert!(!axross_android_buddy::linkgate::private_adb_ok(serial));
    // the answer, on the Tools tab (the bug report): the card goes
    app_mut(&mut h).sessions.get_mut(&key).unwrap().tab = Tab::Tools;
    step(&mut h);
    if title == axross_android_buddy::linksec::UNVERIFIED_TITLE {
        // (net-5 R5-3: nothing to type, nothing printed to copy: the card
        // says what the connection says as its own word, and leads with
        // the proof - the companion's key)
        step(&mut h);
        assert!(has_text(&h, "proves nothing either way"));
        assert!(has_text(&h, "first contact"));
        assert!(
            !has_text(&h, "ends in"),
            "the card must not print an answer to type"
        );
        assert!(
            h.query_all_by_role_and_label(
                egui::accesskit::Role::Button,
                "Pair the companion's key (the proof)"
            )
            .next()
            .is_some()
        );
        assert!(
            h.query_all_by_role(egui::accesskit::Role::TextInput)
                .next()
                .is_none(),
            "no field to type a serial into"
        );
        // the proof's button leads to the Companion tab, which is open
        h.get_by_role_and_label(
            egui::accesskit::Role::Button,
            "Pair the companion's key (the proof)",
        )
        .click_accesskit();
        step(&mut h);
        step(&mut h);
        assert_eq!(app(&h).sessions[&key].tab, Tab::Companion);
        step(&mut h);
        assert!(
            !has_text(&h, title),
            "the Companion tab is the way to the proof: no card in front of it"
        );
        app_mut(&mut h).sessions.get_mut(&key).unwrap().tab = Tab::Tools;
        step(&mut h);
        step(&mut h);
        assert!(has_text(&h, title));
    }
    h.get_by_role_and_label(egui::accesskit::Role::Button, yes)
        .click_accesskit();
    step(&mut h);
    step(&mut h);
    assert!(!has_text(&h, title), "answered: the card is gone");
    assert!(axross_android_buddy::linkgate::private_adb_ok(serial));
    set_override(None);
}

#[test]
fn over_plaintext_every_private_tab_asks_and_the_workers_are_closed_until_answered() {
    let _turn = turn();
    every_private_tab_asks(
        PLAIN,
        "This phone's connection is not encrypted",
        "Continue anyway (this phone, this session)",
    );
}

#[test]
fn over_an_encrypted_connection_nobody_verified_every_private_tab_asks_is_this_your_phone() {
    let _turn = turn();
    // (a server-made TLS name nobody remembers: encrypted to whoever answered)
    every_private_tab_asks(
        TLS_NAMED,
        axross_android_buddy::linksec::UNVERIFIED_TITLE,
        "Continue without verification (this session)",
    );
}

#[test]
fn a_phone_that_asks_is_not_offered_to_the_panes_that_carry_data_to_it() {
    let _turn = turn();
    set_override(Some(wifi_net()));
    let f = FakeServer::start();
    phone_at(&f, PLAIN, false);
    let mut h = harness(f.addr, home("panes"));
    let key = opened(&mut h);
    // (the Files tab's other pane, an install's targets: the tags)
    let tags = app(&h).tags();
    let t = tags.iter().find(|t| t.key == key).unwrap();
    assert!(t.dev.is_none(), "an unanswered phone is not a pane's phone");
    axross_android_buddy::ui::wifi::acknowledge(app_mut(&mut h), PLAIN);
    step(&mut h);
    let tags = app(&h).tags();
    assert!(tags.iter().find(|t| t.key == key).unwrap().dev.is_some());
    // an acknowledgement belongs to its transport: a different phone that
    // took the address (a new transport id) is asked again
    assert!(!axross_android_buddy::ui::wifi::needs_plain_ack(
        app(&h),
        PLAIN
    ));
    set_override(None);
}

/// The Messages tab goes through the companion's sealed channel without a
/// question - and what it still does over ADB itself is held by the same
/// gate: Google Messages' database (a root copy and a pull) is refused.
#[test]
fn the_messages_tab_does_not_read_google_messages_over_a_connection_that_asked() {
    let _turn = turn();
    set_override(Some(wifi_net()));
    let f = FakeServer::start();
    phone_at(&f, PLAIN, true);
    let mut h = harness(f.addr, home("rcs"));
    let key = opened(&mut h);
    // (answered once, so that the tab's worker is started)
    axross_android_buddy::ui::wifi::acknowledge(app_mut(&mut h), PLAIN);
    app_mut(&mut h).sessions.get_mut(&key).unwrap().tab = Tab::Messages;
    // (the worker starts on the user's "Connect to the companion")
    let dev = app(&h).sessions[&key].device.clone().unwrap();
    let jobs = app(&h).jobs.clone();
    {
        let m = &mut app_mut(&mut h).sessions.get_mut(&key).unwrap().messages;
        // (the fake's companion is no released build)
        m.allow_unpinned = true;
        m.start(&jobs, &key, &dev);
    }
    until(&mut h, "the messages worker", |h| {
        app(h).sessions[&key].messages.handle.is_some()
    });
    // the question is asked again (the user took the answer back), and the
    // worker says so on its own: closed
    app_mut(&mut h).wifi.plain_ack.remove(PLAIN);
    until(&mut h, "the gate closed", |_| {
        !axross_android_buddy::linkgate::private_adb_ok(PLAIN)
    });
    let sent = app(&h).sessions[&key]
        .messages
        .handle
        .as_ref()
        .unwrap()
        .send(MsgCmd::ReadRcs);
    assert!(sent);
    until(&mut h, "the refusal", |h| {
        app(h).sessions[&key]
            .messages
            .errors
            .iter()
            .any(|(w, t)| w == "Google Messages" && t.contains("not been accepted"))
    });
    set_override(None);
}

/// Net-4 R4-4: a phone that waits for its answer is not "not ready" with
/// no step: the several-phones view and the Files tab's pane say it waits,
/// where the answer is given, and offer the phone's page.
#[test]
fn a_phone_that_waits_for_its_answer_says_so_with_its_step_everywhere() {
    use axross_android_buddy::multi::MultiAct;
    use axross_android_buddy::nextstep::{Act, PhoneState, Step};
    let _turn = turn();
    set_override(Some(wifi_net()));
    let f = FakeServer::start();
    phone_at(&f, PLAIN, false);
    let mut h = harness(f.addr, home("waits"));
    let key = opened(&mut h);
    let tags = app(&h).tags();
    let t = tags.iter().find(|t| t.key == key).unwrap();
    assert_eq!(t.state, PhoneState::WaitingForAnswer);
    let m = t.why_not_ready().expect("it waits");
    assert!(m.steps().contains(&Step::Do(Act::OpenPhonePage)));
    // the several-phones view: the row says it, with the step
    app_mut(&mut h).multi.checked.insert(key.clone());
    app_mut(&mut h).multi_run(MultiAct::Screenshot(std::env::temp_dir()));
    let rows: Vec<String> = app(&h)
        .multi
        .runs
        .iter()
        .flat_map(|r| r.rows.iter())
        .filter_map(|r| match &r.result {
            Some(Err(e)) => Some(e.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(rows[0].contains("waits for your answer"), "{}", rows[0]);
    assert!(rows[0].contains("Open the phone's page"), "{}", rows[0]);
    assert!(!rows[0].starts_with("not ready"), "{}", rows[0]);
    // after the answer the same phone is ready
    axross_android_buddy::ui::wifi::acknowledge(app_mut(&mut h), PLAIN);
    step(&mut h);
    let tags = app(&h).tags();
    assert_eq!(
        tags.iter().find(|t| t.key == key).unwrap().state,
        PhoneState::Ready
    );
    set_override(None);
}

/// Net-4 R4-6: the page of a network phone that is gone says how to get it
/// back (Known phones, the doctor, switching Wireless debugging off and on).
#[test]
fn a_lost_network_phone_says_how_to_get_it_back() {
    let _turn = turn();
    set_override(Some(wifi_net()));
    let f = FakeServer::start();
    phone_at(&f, PLAIN, false);
    let mut h = harness(f.addr, home("lost"));
    let key = opened(&mut h);
    app_mut(&mut h).sessions.get_mut(&key).unwrap().present = false;
    step(&mut h);
    step(&mut h);
    assert!(has_text(&h, "does not come back by itself"));
    assert!(has_text(&h, "Wireless debugging"));
    assert!(
        h.query_all_by_role_and_label(egui::accesskit::Role::Button, "Known phones")
            .next()
            .is_some()
    );
    assert!(
        h.query_all_by_role_and_label(egui::accesskit::Role::Button, "Connection doctor")
            .next()
            .is_some()
    );
    // the doctor button opens the doctor for that address
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Connection doctor")
        .click_accesskit();
    step(&mut h);
    step(&mut h);
    assert!(app(&h).wifi.open);
    set_override(None);
}

/// Review net-8 R8-2: over a plaintext link the card leads with pairing the
/// companion's key - the way to the encrypted channel that is not "Continue
/// anyway" - and the Companion tab opens behind no card.
#[test]
fn over_plaintext_the_card_offers_the_companions_key_and_its_tab_is_open() {
    let _turn = turn();
    set_override(Some(wifi_net()));
    let f = FakeServer::start();
    phone_at(&f, PLAIN, true);
    let mut h = harness(f.addr, home("plainpair"));
    let key = opened(&mut h);
    app_mut(&mut h).sessions.get_mut(&key).unwrap().tab = Tab::Tools;
    step(&mut h);
    step(&mut h);
    assert!(has_text(&h, "This phone's connection is not encrypted"));
    assert!(
        has_text(&h, "only encrypted and verified")
            || has_text(&h, "an encrypted and verified connection here"),
        "the card names the way"
    );
    // the way is a button, and it leads to the Companion tab without a card
    h.get_by_role_and_label(
        egui::accesskit::Role::Button,
        "Pair the companion's key (encrypted and verified)",
    )
    .click_accesskit();
    step(&mut h);
    step(&mut h);
    step(&mut h);
    assert_eq!(app(&h).sessions[&key].tab, Tab::Companion);
    assert!(
        !has_text(&h, "This phone's connection is not encrypted"),
        "no card in front of the pairing"
    );
    assert!(
        h.query_all_by_role_and_label(
            egui::accesskit::Role::Button,
            "Continue anyway (this phone, this session)"
        )
        .next()
        .is_none(),
        "no \"Continue anyway\" needed to reach the pairing"
    );
    // (the page's note comes with the probe's answer: as long as it takes)
    until(&mut h, "the pairing's note", |h| {
        has_text(h, "protected by the number you compare")
    });
    // (and nothing else was opened by it: the workers' gate is still shut)
    assert!(!axross_android_buddy::linkgate::private_adb_ok(PLAIN));
    set_override(None);
}

/// Review net-8 R8-5: a page that runs over adb on a network connection
/// carries the same mark - also after the companion proved its key - and a
/// cable does not (net-9 R9-3: Messages and Companion carry it too).
#[test]
fn adb_only_pages_carry_the_over_adb_mark_even_after_the_companion_proved_its_key() {
    use axross_android_buddy::linksec::OVER_ADB_MARK;
    let _turn = turn();
    set_override(Some(wifi_net()));
    let f = FakeServer::start();
    phone_at(&f, PLAIN, true);
    let mut h = harness(f.addr, home("overadb"));
    let key = opened(&mut h);
    axross_android_buddy::ui::wifi::acknowledge(app_mut(&mut h), PLAIN);
    let adb_only = [
        Tab::Files,
        Tab::Shell,
        Tab::Apps,
        Tab::Backup,
        Tab::Logcat,
        Tab::Info,
        Tab::Network,
        Tab::Certs,
        Tab::Health,
        Tab::Tools,
        Tab::Modem,
        Tab::Screen,
    ];
    let pk =
        buddy_companion::secure::PublicKey::new(buddy_companion::secure::Alg::Ed25519, vec![7; 32])
            .expect("a key");
    for proved in [false, true] {
        let _guard = proved.then(|| {
            buddy_companion::secure::note_authenticated(
                PLAIN,
                buddy_companion::secure::Authenticated {
                    phone: "R58M12345".into(),
                    key: pk.clone(),
                },
            )
        });
        for tab in adb_only {
            app_mut(&mut h).sessions.get_mut(&key).unwrap().tab = tab;
            step(&mut h);
            step(&mut h);
            assert!(
                has_text(&h, OVER_ADB_MARK),
                "{tab:?} (proved: {proved}): no mark"
            );
        }
        // (review net-9 R9-3: Messages and Companion run partly over adb -
        // the database read, the install and the grants - and say so)
        for tab in [Tab::Messages, Tab::Companion] {
            app_mut(&mut h).sessions.get_mut(&key).unwrap().tab = tab;
            step(&mut h);
            step(&mut h);
            assert!(
                has_text(&h, OVER_ADB_MARK),
                "{tab:?} (proved: {proved}): no mark"
            );
        }
    }
    set_override(None);
}

#[test]
fn a_cable_carries_no_over_adb_mark() {
    use axross_android_buddy::linksec::OVER_ADB_MARK;
    let _turn = turn();
    set_override(Some(wifi_net()));
    let f = FakeServer::start();
    phone_at(&f, "R58M12345", false);
    let mut h = harness(f.addr, home("cable"));
    let key = opened(&mut h);
    app_mut(&mut h).sessions.get_mut(&key).unwrap().tab = Tab::Files;
    step(&mut h);
    step(&mut h);
    assert!(!has_text(&h, OVER_ADB_MARK));
    set_override(None);
}
