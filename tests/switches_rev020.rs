//! Review 0.2.0 (correctness F3, L5): the quick switches read and restore
//! radios by their values' meaning, a custom dark-theme schedule, and
//! mobile data per subscription on a multi-SIM phone.

use std::path::PathBuf;
use std::time::Duration;

use axross_android_buddy::switches::{self, Change, Journal};
use buddy_adb::{Adb, Ctl, Server, Transport};
use buddy_device::Device;
use buddy_fake::{FakeServer, Phone};

fn device(f: &FakeServer, serial: &str, id: u64) -> Device {
    let adb = Adb::new(Server::new(f.addr).unwrap());
    Device::open(
        &adb,
        &Transport {
            serial: serial.into(),
            transport_id: Some(id),
        },
        &Ctl::timeout(Duration::from_secs(5)),
    )
    .unwrap()
}

fn journal(name: &str) -> PathBuf {
    let d = buddy_fake::scratch::shared(format!("sw-rev020-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d.join("switch-journal.json")
}

/// (the review's repro) Android 13+ names a custom schedule
/// `custom_schedule` / `custom_bedtime`; 11-12's `custom` can be restored.
#[test]
fn a_custom_dark_theme_schedule_is_read_and_can_be_put_back() {
    assert_eq!(
        switches::parse_night("Night mode: custom_schedule\n").as_deref(),
        Some("custom_schedule")
    );
    assert_eq!(
        switches::parse_night("Night mode: custom_bedtime\n").as_deref(),
        Some("custom_bedtime")
    );
    let raw = switches::parse_night("Night mode: custom\n").unwrap();
    assert!(
        switches::valid("dark", &raw),
        "the journal's original {raw:?} can't be restored"
    );
    assert!(!switches::valid("dark", "custom;reboot"));
    assert!(switches::parse_night("Night mode: a b").is_none());
}

/// (the review's repro) wifi_on 3 is "off because airplane mode is on".
#[test]
fn wifi_off_in_airplane_mode_is_off_and_its_restore_is_checked() {
    assert_eq!(switches::current("wifi", "3").on, Some(false));
    assert!(!switches::current("wifi", "3").shown.contains("scanning"));
    assert!(
        !switches::took("wifi", "3", "2"),
        "Wi-Fi on (2) is taken as the original 'off in airplane mode' (3) put back"
    );
    assert!(switches::took("wifi", "3", "0"));
    assert!(switches::took("wifi", "2", "1"));
    // bluetooth_on 2: off now (airplane mode), on again after it
    assert_eq!(switches::current("bluetooth", "2").on, Some(false));
    assert!(!switches::took("bluetooth", "2", "1"));
    assert!(switches::took("bluetooth", "2", "0"));
}

/// The restore of Wi-Fi "off in airplane mode" switches Wi-Fi off on the
/// phone (it was written as "on" before) and is then forgotten.
#[test]
fn the_restore_of_wifi_3_turns_wifi_off() {
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel_9");
    p.tools.set("global", "wifi_on", "3");
    p.tools.set("global", "bluetooth_on", "2");
    let id = f.add_phone("SWF1", p);
    let dev = device(&f, "SWF1", id);
    let j = journal("wifi");
    for sw in ["wifi", "bluetooth"] {
        assert_eq!(
            switches::current(sw, &switches::read_raw(&dev, sw).unwrap()).on,
            Some(false),
            "{sw}"
        );
        switches::change(
            &dev,
            "SWF1",
            &j,
            35,
            &Change {
                id: sw,
                value: "1".into(),
            },
        )
        .unwrap_or_else(|e| panic!("{sw}: {e}"));
    }
    assert_eq!(
        f.phone(id).lock().unwrap().tools.get("global", "wifi_on"),
        "1"
    );
    let out = switches::restore(&dev, "SWF1", &j, 35).unwrap();
    for (sw, r) in &out {
        assert!(r.is_ok(), "{sw}: {r:?}");
    }
    {
        let p = f.phone(id);
        let p = p.lock().unwrap();
        assert_eq!(p.tools.get("global", "wifi_on"), "0", "Wi-Fi is off again");
        assert_eq!(p.tools.get("global", "bluetooth_on"), "0");
    }
    assert!(Journal::load(&j).unwrap().phones.is_empty());
}

/// A custom schedule on Android 13+: switched, and put back as it was.
/// On 11-12 (`custom`, no way back from ADB) the change is refused before
/// anything is written.
#[test]
fn a_custom_schedule_is_restored_on_13_and_refused_on_12() {
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel_9");
    p.tools.night = "custom_schedule".into();
    let id = f.add_phone("SWN1", p);
    let dev = device(&f, "SWN1", id);
    let j = journal("night13");
    let yes = Change {
        id: "dark",
        value: "yes".into(),
    };
    switches::change(&dev, "SWN1", &j, 35, &yes).unwrap();
    assert_eq!(f.phone(id).lock().unwrap().tools.night, "yes");
    let out = switches::restore(&dev, "SWN1", &j, 35).unwrap();
    assert!(out.iter().all(|(_, r)| r.is_ok()), "{out:?}");
    assert_eq!(f.phone(id).lock().unwrap().tools.night, "custom_schedule");

    f.phone(id).lock().unwrap().tools.night = "custom".into();
    let j = journal("night12");
    let e = switches::change(&dev, "SWN1", &j, 32, &yes).unwrap_err();
    assert!(e.contains("custom schedule"), "{e}");
    assert_eq!(f.phone(id).lock().unwrap().tools.night, "custom");
    assert!(
        Journal::load(&j).unwrap().phones.is_empty(),
        "nothing journaled"
    );
}

/// A multi-SIM phone keeps mobile data per subscription: the switch reads
/// and restores the default data subscription's key (the legacy key is
/// stale there).
#[test]
fn mobile_data_is_read_per_subscription_on_a_multi_sim_phone() {
    assert_eq!(switches::data_subscription("3"), Some(3));
    assert_eq!(switches::data_subscription("-1"), None);
    assert_eq!(switches::data_subscription("null"), None);
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel_9");
    p.tools.set("global", "multi_sim_data_call", "3");
    p.tools.set("global", "mobile_data", "0");
    p.tools.set("global", "mobile_data3", "1");
    let id = f.add_phone("SWD1", p);
    let dev = device(&f, "SWD1", id);
    assert_eq!(switches::read_raw(&dev, "data").unwrap(), "1");
    let j = journal("data");
    switches::change(
        &dev,
        "SWD1",
        &j,
        35,
        &Change {
            id: "data",
            value: "0".into(),
        },
    )
    .unwrap();
    assert_eq!(
        f.phone(id)
            .lock()
            .unwrap()
            .tools
            .get("global", "mobile_data3"),
        "0"
    );
    let out = switches::restore(&dev, "SWD1", &j, 35).unwrap();
    assert!(out.iter().all(|(_, r)| r.is_ok()), "{out:?}");
    assert_eq!(
        f.phone(id)
            .lock()
            .unwrap()
            .tools
            .get("global", "mobile_data3"),
        "1"
    );
}
