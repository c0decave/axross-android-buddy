//! Buddy review 3, N3-L10: the identity check before each command of a
//! long job asks again once when the phone does not say its android_id,
//! and never calls a phone that could not answer "another phone".

use std::time::Duration;

use buddy_adb::{Adb, Cancel, Ctl, Server, Transport};
use buddy_device::Device;
use buddy_fake::{FakeServer, Phone};

#[test]
fn a_busy_phone_is_asked_again_and_never_called_another() {
    let f = FakeServer::start();
    let id = f.add_phone("BUSY1", Phone::default());
    let dev = Device::open(
        &Adb::new(Server::new(f.addr).unwrap()),
        &Transport {
            serial: "BUSY1".into(),
            transport_id: Some(id),
        },
        &Ctl::timeout(Duration::from_secs(5)),
    )
    .unwrap();
    assert!(dev.android_id.is_some());
    let phone = f.phone(id);
    // one glitch: asked again, the same phone
    phone.lock().unwrap().android_id_glitches = 1;
    dev.still_same(&Cancel::new()).unwrap();
    // it does not say twice: stopped, but not as "another phone"
    // (the earlier "same" is remembered for 2 s: a reconnect voids it)
    buddy_adb::link::note_server(f.addr);
    phone.lock().unwrap().android_id_glitches = 2;
    let e = dev.still_same(&Cancel::new()).unwrap_err().to_string();
    assert!(!e.contains("another phone"), "{e}");
    assert!(e.contains("did not say its identity"), "{e}");
    // a different id: that is said
    buddy_adb::link::note_server(f.addr);
    phone.lock().unwrap().android_id = "0123456789abcdef".into();
    let e = dev.still_same(&Cancel::new()).unwrap_err().to_string();
    assert!(e.contains("identity changed"), "{e}");
}
