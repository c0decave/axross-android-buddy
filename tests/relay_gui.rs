//! The encrypted connection through the program's own window and supervisor:
//! a paired phone on a plaintext link (`adb tcpip`), the fake companion's
//! relay, a fake adbd behind it. The window brings the relay up by itself,
//! goes over to it, marks every page, shuts the network connection, and after
//! a Stop on the phone stays down until the user acts.
#![cfg(unix)]

mod common;
#[path = "common/relay_world.rs"]
mod relay_world;

use std::time::{Duration, Instant};

use egui_kittest::kittest::{NodeT, Queryable};

use axross_android_buddy::jobs::DeviceKey;

use axross_android_buddy::linksec::{
    BESIDE_TITLE, CARRIER_TEXT, OVER_ADB_MARK, SEALED_CHIP, SEALED_STRIP, Security,
};
use axross_android_buddy::ui::Tab;
use axross_android_buddy::ui::fetch::PHONE_HELD;
use axross_android_buddy::ui::relay::{State as Relay, Step};
use axross_android_buddy::ui::wifi::Gate;
use buddy_companion::relay::end::EndReason;
use buddy_companion::relay::supervisor::{Blocked, Stage};
use common::reach::unreachable;
use relay_world::*;

#[test]
fn the_window_brings_it_up_marks_every_page_and_stays_down_after_stop() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let _net = axross_android_buddy::hostnet::Turn::exclusive();
    let mut w = world("up", true);
    until(&mut w.h, "the relay is up and shown", sealed_selected);
    let sealed = app(&w.h).selected.clone().unwrap();
    assert!(sealed.serial.starts_with("127.0.0.1:"));
    assert_eq!(state_of(app(&w.h)), Relay::On);
    // every page: no question, the chip, the strip, never the "in the clear" mark
    for tab in Tab::ALL {
        goto(&mut w, tab);
        assert!(!has_text(&w.h, CARD), "{tab:?} asks");
        assert!(!has_text(&w.h, OVER_ADB_MARK), "{tab:?}");
        assert!(has_text(&w.h, SEALED_CHIP), "{tab:?} has no chip");
        if tab != Tab::Boot {
            assert!(has_text(&w.h, SEALED_STRIP), "{tab:?} has no strip");
        }
    }
    until(&mut w.h, "the files are listed over it", |a| {
        a.sessions.get(&sealed).is_some_and(|s| s.device.is_some())
    });
    // the network connection under it carries nothing else
    let a = app(&w.h);
    assert_eq!(
        axross_android_buddy::ui::wifi::gate(a, CARRIER),
        Gate::Carrier
    );
    assert!(!axross_android_buddy::linkgate::private_adb_ok(CARRIER));
    assert!(axross_android_buddy::linkgate::private_adb_ok(
        &sealed.serial
    ));
    let carrier_key = w.carrier_key.clone();
    app_mut(&mut w.h).selected = Some(carrier_key.clone());
    steps(&mut w.h, 5);
    app_mut(&mut w.h)
        .sessions
        .get_mut(&carrier_key)
        .unwrap()
        .tab = Tab::Files;
    steps(&mut w.h, 5);
    assert!(has_text(&w.h, CARRIER_TEXT));
    assert!(!has_text(&w.h, CONTINUE));
    click(&mut w.h, "Go to the encrypted connection");
    assert!(sealed_selected(app(&w.h)));

    // Stop on the phone: down, held, the pages shut, nothing in the clear
    let opens = w.relay.opens();
    w.relay.end(EndReason::StoppedByUser);
    until(&mut w.h, "stopped", |a| state_of(a) == Relay::Stopped);
    steps(&mut w.h, 300);
    assert_eq!(
        state_of(app(&w.h)),
        Relay::Stopped,
        "it came back by itself"
    );
    assert_eq!(w.relay.opens(), opens);
    assert_eq!(w.relay.sessions(), 0);
    assert!(!axross_android_buddy::linkgate::private_adb_ok(
        &sealed.serial
    ));
    assert_eq!(
        axross_android_buddy::ui::wifi::security(app(&w.h), &sealed.serial),
        Security::Plaintext
    );
    // the selection did not move to the clear connection
    assert_eq!(app(&w.h).selected.as_ref().unwrap().serial, sealed.serial);
    assert!(has_text(&w.h, "Stop was pressed on the phone."));
    assert_eq!(
        app(&w.h).settings.relay_held.get(PHONE).map(String::as_str),
        Some("stopped_by_user")
    );
    // the network connection asks again, as before the relay
    app_mut(&mut w.h).selected = Some(carrier_key.clone());
    steps(&mut w.h, 5);
    assert_eq!(
        axross_android_buddy::ui::wifi::gate(app(&w.h), CARRIER),
        Gate::Plain
    );
    assert!(has_text(&w.h, CARD));
    assert!(has_text(&w.h, BRING_UP));
    // the user asks for it again: it comes up
    click(&mut w.h, BRING_UP);
    click(&mut w.h, "Start again");
    until(&mut w.h, "up again", sealed_selected);
    assert!(app(&w.h).settings.relay_held.is_empty());
    let _ = (&w.front, &w.inner, &w.carrier);
}

#[test]
fn the_setup_goes_step_by_step_and_turning_off_returns_to_the_question() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let _net = axross_android_buddy::hostnet::Turn::exclusive();
    let mut w = world("setup", false);
    goto(&mut w, Tab::Files);
    until(&mut w.h, "the switch is found off", |a| {
        state_of(a) == Relay::NotPossible
            && a.relay.snapshot(PHONE).is_some_and(|s| {
                axross_android_buddy::ui::relay::step_of(true, true, Some(&s.stage)) == Step::Switch
            })
    });
    assert!(has_text(&w.h, CARD));
    click(&mut w.h, BRING_UP);
    assert!(has_text(
        &w.h,
        "4. \"adb relay\" turned on in the app (now)"
    ));
    assert!(has_text(&w.h, "Only you can turn it on, there."));
    // the phone's user turns it on: the program sees it by itself
    w.carrier
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .set_optin("relay", true);
    until(&mut w.h, "up", sealed_selected);
    assert!(has_text(&w.h, "Now: on, encrypted and verified"));
    // the Companion tab and the phone list say the same
    goto(&mut w, Tab::Companion);
    assert!(has_text(
        &w.h,
        "Encrypted connection: on, encrypted and verified."
    ));
    click(&mut w.h, "Turn off");
    until(&mut w.h, "off", |a| state_of(a) == Relay::Off);
    steps(&mut w.h, 30);
    assert_eq!(w.relay.sessions(), 0);
    assert_eq!(app(&w.h).settings.relay_off, [PHONE.to_owned()]);
    let carrier_key = w.carrier_key.clone();
    app_mut(&mut w.h).selected = Some(carrier_key);
    goto(&mut w, Tab::Files);
    assert!(has_text(&w.h, CARD), "the clear connection asks again");
    click(&mut w.h, BRING_UP);
    click(&mut w.h, "Turn on");
    until(&mut w.h, "up again", sealed_selected);
}

/// An answer given for the clear connection before the relay does not stand
/// after it: when the relay goes, the connection asks again.
#[test]
fn an_earlier_continue_anyway_is_not_a_way_back() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let _net = axross_android_buddy::hostnet::Turn::exclusive();
    let mut w = world("ack", false);
    goto(&mut w, Tab::Files);
    until(&mut w.h, "the card", |a| {
        axross_android_buddy::ui::wifi::gate(a, CARRIER) == Gate::Plain
    });
    steps(&mut w.h, 5);
    click(&mut w.h, CONTINUE);
    assert_eq!(
        axross_android_buddy::ui::wifi::gate(app(&w.h), CARRIER),
        Gate::Open
    );
    w.carrier
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .set_optin("relay", true);
    axross_android_buddy::ui::relay::turn_on(app_mut(&mut w.h), PHONE);
    until(&mut w.h, "up", sealed_selected);
    w.relay.end(EndReason::SwitchedOff);
    until(&mut w.h, "stopped", |a| state_of(a) == Relay::Stopped);
    until(&mut w.h, "asks again", |a| {
        axross_android_buddy::ui::wifi::gate(a, CARRIER) == Gate::Plain
    });
    assert!(!axross_android_buddy::linkgate::private_adb_ok(CARRIER));
}

/// Every control of the setup, the cards and the marked pages is in reach at
/// 100, 125 and 150 % in the default window, and in the smallest one.
#[test]
fn the_relay_s_screens_keep_every_control_in_reach_at_every_scale() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let _net = axross_android_buddy::hostnet::Turn::exclusive();
    let mut w = world("layout", false);
    goto(&mut w, Tab::Files);
    until(&mut w.h, "the switch is found off", |a| {
        state_of(a) == Relay::NotPossible
            && a.relay
                .snapshot(PHONE)
                .is_some_and(|s| s.relay_serial.is_none())
            && axross_android_buddy::ui::wifi::gate(a, CARRIER) == Gate::Plain
    });
    reachable(&mut w, "the plain card");
    resize(&mut w, [1400.0, 1100.0]);
    click(&mut w.h, BRING_UP);
    reachable(&mut w, "the setup at the switch");
    w.carrier
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .set_optin("relay", true);
    resize(&mut w, [1400.0, 1100.0]);
    until(&mut w.h, "up", sealed_selected);
    reachable(&mut w, "the setup when on");
    app_mut(&mut w.h).relay.setup = None;
    for tab in [Tab::Files, Tab::Companion] {
        resize(&mut w, [1400.0, 1100.0]);
        goto(&mut w, tab);
        reachable(&mut w, "a sealed page");
    }
    resize(&mut w, [1400.0, 1100.0]);
    w.relay.end(EndReason::StoppedByUser);
    until(&mut w.h, "stopped", |a| state_of(a) == Relay::Stopped);
    reachable(&mut w, "the page of the stopped relay");
}

fn resize(w: &mut World, size: [f32; 2]) {
    w.h.set_size(size.into());
    steps(&mut w.h, 4);
}

fn reachable(w: &mut World, what: &str) {
    let mut bad = Vec::new();
    for (px, scale) in [
        ([1200.0, 780.0], 1.0_f32),
        ([1200.0, 780.0], 1.25),
        ([1200.0, 780.0], 1.5),
        ([720.0, 480.0], 1.0),
        ([720.0, 480.0], 1.5),
    ] {
        let size = [px[0] / scale, px[1] / scale];
        resize(w, size);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size.into());
        for b in unreachable(&mut w.h, screen) {
            bad.push(format!("{px:?} at {scale}: {b}"));
        }
    }
    assert!(bad.is_empty(), "{what}: out of reach:\n{}", bad.join("\n"));
}

/// What answers behind the relay names another serial number: it is never
/// marked sealed, and nothing of this phone's pages goes to it.
#[test]
fn another_phone_behind_the_relay_is_refused() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let _net = axross_android_buddy::hostnet::Turn::exclusive();
    let mut w = world("other", true);
    w.inner
        .lock()
        .unwrap()
        .props
        .insert("ro.serialno".into(), "SOMEONE-ELSE".into());
    goto(&mut w, Tab::Files);
    let t = Instant::now();
    loop {
        step(&mut w.h);
        let s = app(&w.h).relay.snapshot(PHONE);
        assert!(!sealed_selected(app(&w.h)));
        assert_ne!(state_of(app(&w.h)), Relay::On);
        if matches!(
            s.map(|s| s.stage),
            Some(Stage::Blocked(Blocked::OtherPhone))
        ) {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(30), "never refused");
    }
    let s = app(&w.h).relay.snapshot(PHONE).unwrap();
    assert!(!axross_android_buddy::linkgate::private_adb_ok(
        &s.relay_serial.unwrap()
    ));
}

/// The relay's frames slowed, so that a bring-up lasts long enough to act in
/// the middle of it; returns once the phone has enabled it (the notice with
/// Stop is on the phone from then on).
fn in_the_middle_of_a_bring_up(w: &mut World) {
    w.relay.set_delay(Duration::from_millis(300));
    let t = Instant::now();
    while w.relay.sessions() == 0 {
        assert!(t.elapsed() < Duration::from_secs(30), "never enabled");
        step(&mut w.h);
    }
}

fn stays_stopped(w: &mut World) {
    w.relay.set_delay(Duration::ZERO);
    until(&mut w.h, "the word is heard", |a| {
        a.relay.snapshot(PHONE).is_some_and(|s| s.held.is_some())
    });
    let asked = w.relay.asked().len();
    steps(&mut w.h, 300);
    assert_eq!(w.relay.sessions(), 0, "it came back by itself");
    assert_eq!(w.relay.asked().len(), asked);
    assert_eq!(
        app(&w.h).settings.relay_held.get(PHONE).map(String::as_str),
        Some("stopped_by_user")
    );
    let s = app(&w.h).relay.snapshot(PHONE).unwrap();
    assert!(!matches!(s.stage, Stage::Up | Stage::Starting), "{s:?}");
}

/// Review F1: Stop pressed on the phone while the relay is coming up.
#[test]
fn a_stop_during_the_bring_up_holds() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let _net = axross_android_buddy::hostnet::Turn::exclusive();
    let mut w = world("stop-early", true);
    in_the_middle_of_a_bring_up(&mut w);
    w.relay.end(EndReason::StoppedByUser);
    stays_stopped(&mut w);
    assert_eq!(state_of(app(&w.h)), Relay::Stopped);
}

/// ... and the user turns it off here (the try is cancelled), or presses
/// "Start again" before the phone's word is known: the Stop is not lost.
#[test]
fn a_stop_holds_against_a_cancel_and_an_earlier_click() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let _net = axross_android_buddy::hostnet::Turn::exclusive();
    let mut w = world("stop-cancel", true);
    in_the_middle_of_a_bring_up(&mut w);
    w.relay.end(EndReason::StoppedByUser);
    axross_android_buddy::ui::relay::turn_off(app_mut(&mut w.h), PHONE);
    stays_stopped(&mut w);
    drop(w);
    let mut w = world("stop-click", true);
    in_the_middle_of_a_bring_up(&mut w);
    axross_android_buddy::ui::relay::turn_on(app_mut(&mut w.h), PHONE);
    w.relay.end(EndReason::StoppedByUser);
    stays_stopped(&mut w);
}

/// Turned off in the middle of a bring-up: off, also in the settings kept
/// over a restart (review L4).
#[test]
fn a_turn_off_during_the_bring_up_is_kept() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let _net = axross_android_buddy::hostnet::Turn::exclusive();
    let mut w = world("off-early", true);
    in_the_middle_of_a_bring_up(&mut w);
    axross_android_buddy::ui::relay::turn_off(app_mut(&mut w.h), PHONE);
    for _ in 0..200 {
        step(&mut w.h);
        assert_eq!(app(&w.h).settings.relay_off, [PHONE.to_owned()]);
    }
    w.relay.set_delay(Duration::ZERO);
    until(&mut w.h, "off", |a| state_of(a) == Relay::Off);
    assert_eq!(w.relay.sessions(), 0);
}

/// The key forgotten on this computer in the middle of a bring-up: the relay
/// never becomes sealed, and nothing opens.
#[test]
fn a_forgotten_key_during_the_bring_up_ends_it() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let _net = axross_android_buddy::hostnet::Turn::exclusive();
    let mut w = world("forget-early", true);
    in_the_middle_of_a_bring_up(&mut w);
    let serial = app(&w.h).relay.snapshot(PHONE).unwrap().relay_serial;
    app_mut(&mut w.h).settings.companion_pins.clear();
    w.relay.set_delay(Duration::ZERO);
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(3) {
        step(&mut w.h);
        assert!(!sealed_selected(app(&w.h)));
        if let Some(s) = &serial {
            assert!(!axross_android_buddy::linkgate::private_adb_ok(s));
        }
    }
    until(&mut w.h, "ended", |_| w.relay.sessions() == 0);
    assert!(!axross_android_buddy::linkgate::private_adb_ok(CARRIER));
}

fn starts(w: &World) -> usize {
    w.carrier
        .lock()
        .unwrap()
        .commands
        .iter()
        .filter(|c| c.starts_with("am start"))
        .count()
}

/// Review F4: a paired phone whose connection was never set up gets nothing
/// started on it; one whose switch is off is looked at only while the setup
/// is on screen.
#[test]
fn nothing_is_started_on_a_phone_that_was_not_set_up() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let _net = axross_android_buddy::hostnet::Turn::exclusive();
    let mut w = world_of("unasked", false, false, true);
    goto(&mut w, Tab::Files);
    until(&mut w.h, "the worker has the connection", |a| {
        a.relay.snapshot(PHONE).is_some_and(|s| s.carrier.is_some())
    });
    let before = starts(&w);
    steps(&mut w.h, 300);
    assert_eq!(starts(&w), before, "started without being asked");
    assert!(w.relay.asked().is_empty());
    assert_eq!(state_of(app(&w.h)), Relay::Off);
    // the setup opened: now it is looked at
    click(&mut w.h, BRING_UP);
    until(&mut w.h, "the switch found off", |a| {
        a.relay
            .snapshot(PHONE)
            .is_some_and(|s| s.stage == Stage::Blocked(Blocked::SwitchOff))
    });
    assert!(starts(&w) > before);
    app_mut(&mut w.h).relay.setup = None;
    steps(&mut w.h, 30);
    let closed = starts(&w);
    // (longer than the watched interval and the old one)
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(33) {
        step(&mut w.h);
    }
    assert_eq!(starts(&w), closed, "started again behind the user's back");
    assert!(app(&w.h).settings.relay_ready.is_empty());
}

/// Review F3: a second network connection of the same phone, answered
/// "continue" earlier, is shut when the encrypted one comes up, says so, and
/// opens only on a new yes.
#[test]
fn a_second_network_connection_is_asked_again() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let _net = axross_android_buddy::hostnet::Turn::exclusive();
    const SECOND: &str = "192.168.1.51:5555";
    const THIRD: &str = "192.168.1.52:5555";
    let mut w = world("twice", false);
    w.front.add(SECOND, "device", w.carrier.clone());
    goto(&mut w, Tab::Files);
    until(&mut w.h, "both listed and asking", |a| {
        a.devices.iter().any(|e| e.serial == SECOND)
            && axross_android_buddy::ui::wifi::gate(a, CARRIER) == Gate::Plain
    });
    let key = |w: &World, serial: &str| {
        app(&w.h)
            .devices
            .iter()
            .find(|e| e.serial == serial)
            .map(DeviceKey::of)
            .unwrap()
    };
    for serial in [CARRIER, SECOND] {
        let k = key(&w, serial);
        app_mut(&mut w.h).selected = Some(k);
        steps(&mut w.h, 5);
        goto(&mut w, Tab::Files);
        steps(&mut w.h, 30);
        click(&mut w.h, CONTINUE);
        assert!(axross_android_buddy::linkgate::private_adb_ok(serial));
    }
    w.carrier
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .set_optin("relay", true);
    axross_android_buddy::ui::relay::turn_on(app_mut(&mut w.h), PHONE);
    until(&mut w.h, "up", sealed_selected);
    steps(&mut w.h, 30);
    for serial in [CARRIER, SECOND] {
        assert!(
            !axross_android_buddy::linkgate::private_adb_ok(serial),
            "{serial} stays open in clear"
        );
    }
    let carrier = app(&w.h).relay.snapshot(PHONE).unwrap().carrier.unwrap();
    let other = if carrier == CARRIER { SECOND } else { CARRIER };
    // (one that appears later, while it is up)
    w.front.add(THIRD, "device", w.carrier.clone());
    until(&mut w.h, "the third listed", |a| {
        a.devices.iter().any(|e| e.serial == THIRD)
    });
    steps(&mut w.h, 30);
    assert!(!axross_android_buddy::linkgate::private_adb_ok(THIRD));
    // its page tells the truth
    let k = key(&w, other);
    app_mut(&mut w.h).selected = Some(k);
    steps(&mut w.h, 10);
    goto(&mut w, Tab::Files);
    assert!(has_text(&w.h, BESIDE_TITLE));
    assert!(!has_text(&w.h, "Every page of this phone goes through"));
    goto(&mut w, Tab::Companion);
    assert!(!has_text(&w.h, "Every page of this phone goes through"));
    // the user says so again: open
    goto(&mut w, Tab::Files);
    click(&mut w.h, CONTINUE);
    assert!(axross_android_buddy::linkgate::private_adb_ok(other));
    steps(&mut w.h, 30);
    assert!(axross_android_buddy::linkgate::private_adb_ok(other));
}

/// Review L1 to L3: the setup's buttons lead somewhere that exists, and its
/// words fit a stopped relay.
#[test]
fn the_setup_s_buttons_and_words_fit_where_it_stands() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let _net = axross_android_buddy::hostnet::Turn::exclusive();
    let mut w = world("buttons", true);
    until(&mut w.h, "up", sealed_selected);
    let sealed = app(&w.h).selected.clone().unwrap().serial;
    w.relay.end(EndReason::StoppedByUser);
    until(&mut w.h, "stopped", |a| state_of(a) == Relay::Stopped);
    app_mut(&mut w.h).relay.setup = Some(sealed.clone());
    steps(&mut w.h, 5);
    assert!(!has_text(&w.h, "brings it up by itself"));
    // the companion gone from the phone: its setup step, from the down page
    w.carrier.lock().unwrap().packages.clear();
    w.carrier.lock().unwrap().companion = None;
    click(&mut w.h, "Start again");
    until(&mut w.h, "not installed", |a| {
        a.relay
            .snapshot(PHONE)
            .is_some_and(|s| s.stage == Stage::Blocked(Blocked::NotInstalled))
    });
    steps(&mut w.h, 5);
    click(&mut w.h, "Open the Companion tab");
    let k = app(&w.h).selected.clone().unwrap();
    assert_eq!(k.serial, CARRIER, "the button led nowhere");
    assert_eq!(app(&w.h).sessions[&k].tab, Tab::Companion);
    // no network connection: "Wireless debugging" opens the pairing
    let id = app(&w.h)
        .devices
        .iter()
        .find(|e| e.serial == CARRIER)
        .and_then(|e| e.transport_id)
        .unwrap();
    w.front.remove(id);
    until(&mut w.h, "gone", |a| {
        !a.devices.iter().any(|e| e.serial == CARRIER)
    });
    app_mut(&mut w.h).relay.setup = Some(sealed);
    steps(&mut w.h, 5);
    // (the window's own default is the QR code tab: start elsewhere)
    app_mut(&mut w.h).wifi.tab = axross_android_buddy::ui::wifi::WifiTab::Known;
    click(&mut w.h, "Wireless debugging");
    assert!(app(&w.h).wifi.open);
    assert_eq!(
        app(&w.h).wifi.tab,
        axross_android_buddy::ui::wifi::WifiTab::Qr
    );
}

/// Review F5: an install over the companion's own connection cuts it. It is
/// not reported as failed: the connection is waited for and the phone read
/// again. Removing the companion over it is not offered.
#[test]
fn an_install_over_its_own_relay_is_confirmed_once_it_is_back() {
    use axross_android_buddy::companion_update::send_apk;
    use buddy_fake::apk::FakeManifest;
    use buddy_fake::zipw::TestSigner;
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let _net = axross_android_buddy::hostnet::Turn::exclusive();
    let mut w = world("update", true);
    let signer = TestSigner::new("Companion Test");
    let apk = |version: &str, code: u64| {
        buddy_fake::apk::apk(
            &FakeManifest {
                package: buddy_fake::companion::PACKAGE.into(),
                version_code: code,
                version_name: version.into(),
                ..Default::default()
            },
            &signer,
            300_000,
        )
    };
    w.inner
        .lock()
        .unwrap()
        .install_now(vec![apk("0.4.1", 401)])
        .unwrap();
    until(&mut w.h, "up and opened", |a| {
        sealed_selected(a)
            && a.selected
                .as_ref()
                .is_some_and(|k| a.sessions.get(k).is_some_and(|s| s.device.is_some()))
    });
    goto(&mut w, Tab::Companion);
    until(&mut w.h, "the tab read", |_| true);
    steps(&mut w.h, 100);
    let buttons: Vec<bool> =
        w.h.query_all_by_label("Uninstall…")
            .map(|n| n.accesskit_node().is_disabled())
            .collect();
    assert!(!buttons.is_empty(), "no Uninstall button to judge");
    assert!(buttons.iter().all(|d| *d), "Uninstall offered over itself");
    let k = app(&w.h).selected.clone().unwrap();
    let dev = app(&w.h).sessions[&k].device.clone().unwrap();
    w.inner.lock().unwrap().replaced_kills = Some(w.relay.clone());
    let new = apk("0.5.0", 500);
    let worker = std::thread::spawn(move || {
        let opts = buddy_device::packages::InstallOptions {
            replace: true,
            downgrade: false,
            grant: false,
        };
        send_apk(&dev, &new, opts, &buddy_adb::Cancel::new())
    });
    let t = Instant::now();
    while !worker.is_finished() {
        assert!(t.elapsed() < Duration::from_secs(60), "never confirmed");
        step(&mut w.h);
    }
    let again = worker.join().unwrap().expect("a good update said to fail");
    assert_ne!(again.t.transport_id, k.transport_id);
}

/// Review L6: a Stop that cannot be written to the settings is said in the
/// window, and the save is made again by itself until it is kept.
#[test]
fn a_stop_that_cannot_be_saved_is_said_and_saved_later() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let _net = axross_android_buddy::hostnet::Turn::exclusive();
    let mut w = world("unsaved", true);
    until(&mut w.h, "up", sealed_selected);
    // (the settings "folder" is a file: nothing can be written there, as root
    // too)
    let good = app(&w.h).settings_file.clone();
    let blocker = tmp("unsaved-blocker").join("file");
    std::fs::write(&blocker, b"x").unwrap();
    app_mut(&mut w.h).settings_file = blocker.join("settings.json");
    w.relay.end(EndReason::StoppedByUser);
    until(&mut w.h, "stopped, and the failure said", |a| {
        state_of(a) == Relay::Stopped
            && axross_android_buddy::ui::relay::words_for(a, CARRIER)
                .why()
                .contains(axross_android_buddy::ui::relay::UNSAVED)
    });
    // the folder is writable again: saved without anything else changing
    app_mut(&mut w.h).settings_file = good.clone();
    until(&mut w.h, "saved", |a| {
        !axross_android_buddy::settings::save_failed()
            && !axross_android_buddy::ui::relay::words_for(a, CARRIER)
                .why()
                .contains(axross_android_buddy::ui::relay::UNSAVED)
    });
    let text = std::fs::read_to_string(&good).unwrap();
    let kept: axross_android_buddy::settings::Settings = serde_json::from_str(&text).unwrap();
    assert_eq!(
        kept.relay_held.get(PHONE).map(String::as_str),
        Some("stopped_by_user")
    );
}

/// A relay that was set up and is blocked (the switch off on the phone) is
/// not tried again while the setup is closed; with the setup open it is.
#[test]
fn a_blocked_relay_does_not_retry_while_the_setup_is_closed() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let _net = axross_android_buddy::hostnet::Turn::exclusive();
    let mut w = world("blocked", false);
    until(&mut w.h, "found off", |a| {
        a.relay
            .snapshot(PHONE)
            .is_some_and(|s| s.stage == Stage::Blocked(Blocked::SwitchOff))
    });
    assert!(app(&w.h).relay.setup.is_none());
    steps(&mut w.h, 30);
    let wait = |w: &mut World| {
        let t = Instant::now();
        while t.elapsed() < axross_android_buddy::relaysup::RECHECK_WATCHED * 3 {
            step(&mut w.h);
        }
    };
    let closed = starts(&w);
    wait(&mut w);
    assert_eq!(starts(&w), closed, "tried again behind the user's back");
    // (the other half: the same wait with the setup open does look again)
    app_mut(&mut w.h).relay.setup = Some(CARRIER.to_owned());
    wait(&mut w);
    assert!(starts(&w) > closed, "not looked at with the setup open");
}

/// Review F3's gate line: a second network entry of the same phone that is
/// announced as Wireless debugging and passed buddy's own check would open
/// by itself; while the encrypted connection is up it asks all the same.
#[test]
fn a_verified_wireless_entry_beside_the_relay_asks_too() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let _net = axross_android_buddy::hostnet::Turn::exclusive();
    const NAMED: &str = "adb-R58M12345-AbCdEf._adb-tls-connect._tcp";
    let mut w = world("beside", true);
    until(&mut w.h, "up", sealed_selected);
    // (a phone paired over Wireless debugging before: this program looks at
    // the entry by itself and takes it for that phone)
    app_mut(&mut w.h)
        .settings
        .wifi_phones
        .push(axross_android_buddy::wifi::KnownPhone {
            serial: PHONE.into(),
            guid: Some("adb-R58M12345-AbCdEf".into()),
            proof: axross_android_buddy::wifi::proof_of(&w.carrier.lock().unwrap().android_id),
            ..Default::default()
        });
    w.front.add(NAMED, "device", w.carrier.clone());
    until(&mut w.h, "listed, known to be beside, and checked", |a| {
        a.relay.is_beside(NAMED) && axross_android_buddy::ui::wifi::verified(a, NAMED)
    });
    steps(&mut w.h, 30);
    let a = app(&w.h);
    // (what would open it without the line)
    assert!(axross_android_buddy::ui::wifi::verified(a, NAMED));
    assert_eq!(
        axross_android_buddy::ui::wifi::security(a, NAMED),
        Security::Wireless
    );
    assert_eq!(axross_android_buddy::ui::wifi::gate(a, NAMED), Gate::Plain);
    assert!(!axross_android_buddy::linkgate::private_adb_ok(NAMED));
}

/// Fetch APK and the encrypted connection: the page reads the phone's device
/// profile through the sealed entry, and never through the network connection
/// underneath, which it says.
#[test]
fn the_fetch_page_reads_the_profile_over_the_relay_only() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let _net = axross_android_buddy::hostnet::Turn::exclusive();
    let mut w = world("fetch", true);
    until(&mut w.h, "up", sealed_selected);
    let sealed = app(&w.h).selected.clone().unwrap();
    let carrier_key = w.carrier_key.clone();
    let open_page = |w: &mut World, k: DeviceKey| {
        let a = app_mut(&mut w.h);
        a.selected = Some(k);
        a.pc_fetch_shown = true;
        steps(&mut w.h, 5);
        // (an open section can need a moment on a busy machine: a click then
        // would close it)
        let t = std::time::Instant::now();
        while !has_text(&w.h, PHONE_HELD)
            && !has_text(&w.h, "Also the split APKs")
            && t.elapsed() < Duration::from_secs(3)
        {
            step(&mut w.h);
        }
        let header = "Device profile";
        if !has_text(&w.h, PHONE_HELD) && !has_text(&w.h, "Also the split APKs") {
            w.h.query_all_by_label_contains(header)
                .next()
                .expect("the profile's header")
                .click();
            steps(&mut w.h, 8);
        }
    };
    // the carrier: listed and ready, but nothing is read through it
    open_page(&mut w, carrier_key);
    steps(&mut w.h, 100);
    let t = std::time::Instant::now();
    while !has_text(&w.h, PHONE_HELD) {
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "not said; selected: {:?}",
            app(&w.h).selected
        );
        step(&mut w.h);
    }
    assert!(app(&w.h).play.phone.is_none());
    // the sealed entry: read
    open_page(&mut w, sealed.clone());
    until(&mut w.h, "the profile read over the relay", |a| {
        a.play
            .phone
            .as_ref()
            .is_some_and(|(s, _)| *s == sealed.serial)
    });
    assert!(!has_text(&w.h, PHONE_HELD));
}
