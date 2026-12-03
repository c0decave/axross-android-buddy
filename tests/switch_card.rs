//! One tap for a switch that is off on the phone: a refused swipe (or a
//! refused screen) brings one inline card, "Remote control is off on the
//! phone. [Open the switch on the phone]"; its button opens the companion
//! app at that switch (`am start ... ShellStartActivity --es show_optin
//! control`) and changes nothing; once the phone's user turns it on, the
//! companion's `optins.changed` takes the card away and input works at
//! once, without a reconnect - and what was refused is never done later.
#![cfg(unix)]

use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::jobs::DeviceKey;
use axross_android_buddy::link::{Cmd2, LinkState};
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeCompanion, FakeServer, Phone};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

type State = Option<App>;

const SHOW: &str = "am start -n io.github.c0decave.axross.companion/io.github.c0decave.axross.companion.ShellStartActivity --es show_optin";

fn harness(addr: std::net::SocketAddr) -> Harness<'static, State> {
    Harness::builder()
        .with_size([1300.0, 900.0])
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

fn until(h: &mut Harness<'_, State>, what: &str, done: impl Fn(&App) -> bool) {
    let t = Instant::now();
    while !h.state().as_ref().is_some_and(&done) {
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "not within 20 s: {what}"
        );
        h.step();
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn for_time(h: &mut Harness<'_, State>, d: Duration) {
    let t = Instant::now();
    while t.elapsed() < d {
        h.step();
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn app<'a>(h: &'a mut Harness<'_, State>) -> &'a mut App {
    h.state_mut().as_mut().unwrap()
}

/// A phone with `c`, opened on the Screen tab, the live view started.
fn live(f: &FakeServer, c: FakeCompanion) -> (Harness<'static, State>, DeviceKey, u64) {
    let id = f.add_phone("SWITCH1", Phone::new("Pixel_9").with_companion(c));
    let mut h = harness(f.addr);
    until(&mut h, "opened", |a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    let key = h.state().as_ref().unwrap().selected.clone().unwrap();
    {
        let a = app(&mut h);
        let s = a.sessions.get_mut(&key).unwrap();
        s.tab = Tab::Screen;
        s.screen.allow_unpinned = true;
        let dev = s.device.clone().unwrap();
        s.screen.start(&a.jobs, &key, &dev);
    }
    (h, key, id)
}

fn inputs(f: &FakeServer, id: u64) -> Vec<String> {
    let p = f.phone(id);
    let p = p.lock().unwrap();
    p.companion
        .as_ref()
        .unwrap()
        .inputs
        .iter()
        .map(|(m, _)| m.clone())
        .collect()
}

fn commands(f: &FakeServer, id: u64) -> Vec<String> {
    f.phone(id).lock().unwrap().commands.clone()
}

fn swipe() -> Cmd2 {
    Cmd2::Swipe(vec![(0.2, 0.5), (0.8, 0.5)], 300)
}

#[test]
fn a_refused_swipe_offers_the_switch_and_input_works_once_it_is_on() {
    let f = FakeServer::start();
    let c = FakeCompanion {
        control: false,
        ..FakeCompanion::new()
    };
    let (mut h, key, id) = live(&f, c);
    until(&mut h, "a picture", |a| {
        a.sessions[&key].screen.has_picture()
    });

    // the swipe: refused, and the card - once, inline
    app(&mut h).sessions[&key].screen.send(swipe());
    until(&mut h, "the card", |a| {
        a.sessions[&key].screen.switch_card == Some("control")
    });
    for_time(&mut h, Duration::from_millis(200));
    assert!(
        h.query_by_label_contains("Remote control is off on the phone")
            .is_some()
    );
    let n = h.query_all_by_label("Open the switch on the phone").count();
    assert_eq!(n, 1, "one card, one button");
    assert!(inputs(&f, id).is_empty());

    // the button: the companion opens at the switch; nothing is switched
    let sessions_before = f
        .phone(id)
        .lock()
        .unwrap()
        .companion
        .as_ref()
        .unwrap()
        .next_session;
    h.get_by_label("Open the switch on the phone").click();
    until(&mut h, "the am start", |_| {
        commands(&f, id)
            .iter()
            .any(|c| c == &format!("{SHOW} control"))
    });
    assert!(
        !f.phone(id)
            .lock()
            .unwrap()
            .companion
            .as_ref()
            .unwrap()
            .control,
        "opening the switch changed it"
    );
    // (one am start with the extra, and only for this switch)
    let shown: Vec<String> = commands(&f, id)
        .into_iter()
        .filter(|c| c.contains("show_optin"))
        .collect();
    assert_eq!(shown, vec![format!("{SHOW} control")]);

    // the phone's user turns it on: the card goes, no reconnect
    f.phone(id)
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .set_optin("control", true);
    until(&mut h, "the card gone", |a| {
        let s = &a.sessions[&key].screen;
        s.switch_card.is_none() && s.info.as_ref().is_some_and(|i| i.control)
    });
    assert!(
        app(&mut h).sessions[&key]
            .screen
            .notice
            .as_ref()
            .is_some_and(|(t, err)| !*err && t.contains("do it again")),
        "{:?}",
        app(&mut h).sessions[&key].screen.notice
    );
    // the refused swipe is not done now (no delayed input)
    for_time(&mut h, Duration::from_millis(600));
    assert!(inputs(&f, id).is_empty(), "{:?}", inputs(&f, id));
    assert!(h.query_by_label("Open the switch on the phone").is_none());

    // the next swipe works, on the same sessions
    app(&mut h).sessions[&key].screen.send(swipe());
    until(&mut h, "the swipe", |_| {
        inputs(&f, id).iter().any(|m| m == "input.swipe")
    });
    let p = f.phone(id);
    let p = p.lock().unwrap();
    let c = p.companion.as_ref().unwrap();
    assert_eq!(c.next_session, sessions_before, "a reconnect");
    assert_eq!(c.inputs.len(), 1, "{:?}", c.inputs);
    assert_eq!(c.streams_started, 1);
    drop(p);
    assert_eq!(
        app(&mut h).sessions[&key].screen.state,
        LinkState::Streaming
    );
}

/// A companion without `optins.show`: the card says where the switch is,
/// and nothing is started on the phone.
#[test]
fn an_older_companion_gets_where_the_switch_is() {
    let f = FakeServer::start();
    let c = FakeCompanion {
        control: false,
        can_show_optin: false,
        ..FakeCompanion::new()
    };
    let (mut h, key, id) = live(&f, c);
    until(&mut h, "a picture", |a| {
        a.sessions[&key].screen.has_picture()
    });
    app(&mut h).sessions[&key].screen.send(Cmd2::Tap(0.5, 0.5));
    until(&mut h, "the card", |a| {
        a.sessions[&key].screen.switch_card == Some("control")
    });
    for_time(&mut h, Duration::from_millis(200));
    assert!(
        h.query_by_label_contains(
            "Open the companion app on the phone and turn on \"Let the computer tap, swipe and type\""
        )
        .is_some()
    );
    assert!(h.query_by_label("Open the switch on the phone").is_none());
    // (a typed text refused the same way: still the one card)
    app(&mut h).sessions[&key]
        .screen
        .send(Cmd2::Text("hi".into()));
    for_time(&mut h, Duration::from_millis(400));
    assert_eq!(
        h.query_all_by_label_contains("Remote control is off on the phone")
            .count(),
        1
    );
    assert!(!commands(&f, id).iter().any(|c| c.contains("show_optin")));
    // Hide
    h.get_by_label("Hide").click();
    until(&mut h, "hidden", |a| {
        a.sessions[&key].screen.switch_card.is_none()
    });
}

/// The live view refused because screen sharing is off: the same card for
/// the screen switch; turned on on the phone, the view goes on by itself
/// (Android's capture dialog still asks there).
#[test]
fn screen_sharing_off_offers_its_switch_and_the_view_goes_on() {
    let f = FakeServer::start();
    let c = FakeCompanion {
        screen: false,
        ..FakeCompanion::new()
    };
    let (mut h, key, id) = live(&f, c);
    until(&mut h, "declined, with the card", |a| {
        let s = &a.sessions[&key].screen;
        s.state == LinkState::Declined && s.switch_card == Some("screen")
    });
    for_time(&mut h, Duration::from_millis(200));
    assert!(
        h.query_by_label_contains("Screen sharing is off on the phone")
            .is_some()
    );
    h.get_by_label("Open the switch on the phone").click();
    until(&mut h, "the am start", |_| {
        commands(&f, id)
            .iter()
            .any(|c| c == &format!("{SHOW} screen"))
    });
    assert!(
        !f.phone(id)
            .lock()
            .unwrap()
            .companion
            .as_ref()
            .unwrap()
            .screen
    );
    f.phone(id)
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .set_optin("screen", true);
    until(&mut h, "streaming, the card gone", |a| {
        let s = &a.sessions[&key].screen;
        s.state == LinkState::Streaming && s.has_picture() && s.switch_card.is_none()
    });
}
