//! The root CA overlay when the connection goes in the middle: the
//! program must never say "the system store was not changed" unless it
//! knows - the script, once adbd started it, runs on without the program
//! (HUP and PIPE are ignored on purpose) and changes the store.

use std::sync::Arc;
use std::time::Duration;

use buddy_adb::{Adb, Ctl, Server, Transport};
use buddy_device::Device;
use buddy_fake::chaos::{Probe, eventually, serial, within};
use buddy_fake::{FakeServer, Phone};

fn fixture(n: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/{n}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// BUG-04: the cable is pulled (or the adb server restarts) after the
/// `su -c sh overlay.sh` command went to the phone but before its first
/// line came back. The shell stream ends without an exit status, which the
/// wire layer reads as status -1 (BUG-01); no `BUDDY-CA-START` was seen, so
/// the program says "the system store was not changed: su did not run the
/// script" - while the script runs on there and puts the CA in place.
/// When the phone is still attached (a server restart), `tidy()` even
/// deletes the CA file and the script under the running script.
#[test]
#[ignore = "BUG-04: a cut during the CA overlay is reported as 'the system store was not changed'"]
fn a_cut_during_the_overlay_never_says_unchanged() {
    let _g = serial();
    let before = Probe::now();
    within(Duration::from_secs(40), || {
        let f = Arc::new(FakeServer::start());
        let mut p = Phone::new("Pixel");
        p.su = true;
        // (the phone takes its time: the cut comes while su starts)
        p.shell_delay_ms = 1500;
        let id = f.add_phone("CA1", p);
        let adb = Adb::new(Server::new(f.addr).unwrap());
        let dev = Device::open(
            &adb,
            &Transport {
                serial: "CA1".into(),
                transport_id: Some(id),
            },
            &Ctl::timeout(Duration::from_secs(5)),
        )
        .unwrap();
        let cert = buddy_cert::parse(&fixture("utc.der")).unwrap();
        let f2 = f.clone();
        let watcher = std::thread::spawn(move || {
            let went = eventually(Duration::from_secs(20), || {
                f2.services().iter().any(|s| {
                    s.starts_with("shell") && s.contains("su ") && s.contains("overlay.sh")
                })
            });
            std::thread::sleep(Duration::from_millis(100));
            f2.unplug(id);
            went
        });
        let r = buddy_cert::android::system_overlay(&dev, &cert);
        assert!(watcher.join().unwrap(), "the overlay script never went");
        f.close_streams(None);
        let msg = match r {
            Ok(o) => panic!("Ok after a cut: {o:?}"),
            Err(e) => e.to_string(),
        };
        assert!(
            !msg.contains("was not changed"),
            "a cut after the script went is reported as {msg:?}"
        );
        assert!(
            msg.contains("may be changed") || msg.contains("restart"),
            "{msg}"
        );
    });
    before.settles(1, Duration::from_secs(5)).unwrap();
}
