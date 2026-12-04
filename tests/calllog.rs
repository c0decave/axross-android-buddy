//! The call log (src/calllog.rs) against the fake phone: through the
//! companion's `calls.list` (every page), through the ADB shell's
//! `content query` when the companion has none or lacks the permission,
//! and the path where Android refuses both - with the grant offered when
//! the companion can be given READ_CALL_LOG. The CSV keeps every call.
#![cfg(unix)]

use std::time::Duration;

use axross_android_buddy::calllog::{self, CallError, CallKind, Via};
use buddy_adb::{Adb, Cancel, Ctl, Server, Transport};
use buddy_companion::setup::Trust;
use buddy_device::Device;
use buddy_fake::{FakeCall, FakeCompanion, FakeServer, Phone};
use serde_json::json;

const TRUST: Trust = Trust {
    allow_unpinned: true,
    allow_debug: false,
    accept: None,
};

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

fn shell_log() -> Vec<FakeCall> {
    vec![
        FakeCall {
            id: 1,
            number: Some("+15555215554".into()),
            name: Some("Ada, Countess".into()),
            kind: 1,
            date: 1_700_000_000_000,
            duration: 125,
            account: Some("8901260000000000001".into()),
            video: false,
        },
        FakeCall {
            id: 2,
            number: Some("".into()),
            name: None,
            kind: 3,
            date: 1_700_000_100_000,
            duration: 0,
            account: Some("8901260000000000002".into()),
            video: false,
        },
        FakeCall {
            id: 3,
            number: Some("+15550000000".into()),
            name: None,
            kind: 6,
            date: 1_700_000_200_000,
            duration: 0,
            account: None,
            video: true,
        },
    ]
}

#[test]
fn through_the_shell_when_there_is_no_companion() {
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel_8");
    p.call_log = shell_log();
    let tid = f.add_phone("CL1", p);
    let dev = device(&f, "CL1", tid);
    let log = calllog::read(&dev, TRUST, &Cancel::new()).unwrap();
    assert_eq!(log.via, Via::Shell);
    assert!(log.note.as_deref().unwrap().contains("not installed"));
    assert_eq!(log.calls.len(), 3);
    assert_eq!(log.calls[0].kind, CallKind::Blocked);
    assert!(log.calls[0].video);
    assert_eq!(log.calls[2].name, "Ada, Countess");
    assert_eq!(log.calls[2].duration, 125);
    assert_eq!(log.calls[2].sim, "SIM 1", "SIMs numbered in a fixed order");
    assert_eq!(log.calls[1].sim, "SIM 2");
    assert_eq!(log.calls[1].kind, CallKind::Missed);
    // (the account ids - ICCIDs - are not kept)
    assert!(!format!("{:?}", log.calls).contains("89012600"));
    // nothing written on the phone
    let cmds = f.phone(tid).lock().unwrap().commands.clone();
    assert!(
        cmds.iter()
            .all(|c| !c.starts_with("rm") && !c.starts_with("content insert")),
        "{cmds:?}"
    );
    // CSV
    let csv = String::from_utf8(calllog::csv(&log.calls)).unwrap();
    assert_eq!(csv.lines().count(), 4);
    assert!(csv.contains("\"Ada, Countess\""));
    assert!(csv.contains("+15555215554"));
}

const KINDS: [&str; 4] = ["incoming", "outgoing", "missed", "rejected"];

#[test]
fn through_the_companion_every_page() {
    let f = FakeServer::start();
    let c = FakeCompanion {
        calls: Some(
            (0..1234u64)
                .map(|k| {
                    json!({"id": k + 1, "number": format!("+1555{k:07}"), "name": null,
                        "type": KINDS[k as usize % 4],
                        "date": 1_700_000_000_000u64 + k, "duration": k % 60,
                        "sim_slot": k % 2, "video": false})
                })
                .collect(),
        ),
        ..FakeCompanion::new()
    };
    let mut p = Phone::new("Pixel_8").with_companion(c);
    // (the shell would refuse: the companion's list is used)
    p.call_log_denied = true;
    let tid = f.add_phone("CL2", p);
    let dev = device(&f, "CL2", tid);
    let log = calllog::read(&dev, TRUST, &Cancel::new()).unwrap();
    assert_eq!(log.via, Via::Companion);
    assert_eq!(log.calls.len(), 1234, "three pages");
    assert_eq!(log.calls[0].id, 1234, "newest first");
    assert!(log.calls.iter().any(|c| c.sim == "SIM 2"));
    assert_eq!(
        log.calls
            .iter()
            .filter(|c| c.kind == CallKind::Rejected)
            .count(),
        308
    );
}

#[test]
fn the_companion_lacks_the_permission_the_shell_has_it() {
    let f = FakeServer::start();
    let c = FakeCompanion {
        calls: Some(Vec::new()),
        denied: vec!["READ_CALL_LOG".into()],
        ..FakeCompanion::new()
    };
    let mut p = Phone::new("Pixel_8").with_companion(c);
    p.call_log = shell_log();
    let tid = f.add_phone("CL3", p);
    let dev = device(&f, "CL3", tid);
    let log = calllog::read(&dev, TRUST, &Cancel::new()).unwrap();
    assert_eq!(log.via, Via::Shell);
    assert!(log.note.unwrap().contains("READ_CALL_LOG"));
}

#[test]
fn refused_both_ways_says_what_is_missing() {
    let f = FakeServer::start();
    // an Android 11 phone: the shell has no READ_CALL_LOG; the companion
    // has calls.list but not the permission - the grant is offered
    let c = FakeCompanion {
        calls: Some(Vec::new()),
        denied: vec!["READ_CALL_LOG".into()],
        ..FakeCompanion::new()
    };
    let mut p = Phone::new("Pixel_5").with_companion(c);
    p.call_log_denied = true;
    for pkg in p.packages.iter_mut() {
        if pkg.name == buddy_companion::setup::PACKAGE {
            pkg.runtime
                .push(("android.permission.READ_CALL_LOG".into(), false));
        }
    }
    let tid = f.add_phone("CL4", p);
    let dev = device(&f, "CL4", tid);
    match calllog::read(&dev, TRUST, &Cancel::new()) {
        Err(CallError::Permission { text, grant_to }) => {
            assert!(text.contains("Android 12"), "{text}");
            assert_eq!(grant_to.as_deref(), Some(buddy_companion::setup::PACKAGE));
        }
        other => panic!("{other:?}"),
    }
    // the grant goes over ADB to the companion only
    calllog::grant(&dev, buddy_companion::setup::PACKAGE).unwrap();
    assert!(calllog::grant(&dev, "com.evil").is_err());
    let cmds = f.phone(tid).lock().unwrap().commands.clone();
    assert!(
        cmds.iter()
            .any(|c| c.contains("grant") && c.contains("READ_CALL_LOG")),
        "{cmds:?}"
    );

    // no companion at all: install one, it says
    let f = FakeServer::start();
    let mut p = Phone::new("Pixel_5");
    p.call_log_denied = true;
    let tid = f.add_phone("CL5", p);
    let dev = device(&f, "CL5", tid);
    match calllog::read(&dev, TRUST, &Cancel::new()) {
        Err(CallError::Permission { text, grant_to }) => {
            assert!(
                text.contains("Install or update the axross companion"),
                "{text}"
            );
            assert!(grant_to.is_none());
        }
        other => panic!("{other:?}"),
    }
}
