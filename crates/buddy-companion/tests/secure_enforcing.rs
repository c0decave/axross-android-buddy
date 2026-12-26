//! Review net-2 R3.4, in a process of its own (the flag is global: the other
//! secure tests must not see it): while pins exist, a wireless transport
//! that has no policy yet is not talked to.

use std::time::Duration;

use buddy_adb::{Adb, Ctl, Server, Transport};
use buddy_companion::secure;
use buddy_companion::setup::{self, Trust};
use buddy_companion::{Error, Session, Token};
use buddy_device::Device;
use buddy_fake::{FakeCompanion, FakeIdentity, FakeServer, Phone};

#[test]
fn a_wireless_transport_with_no_policy_yet_waits_while_pins_exist() {
    let f = FakeServer::start();
    let serial = "192.168.77.40:5555".to_owned();
    let c = FakeCompanion {
        identity: Some(FakeIdentity::ed25519()),
        ..FakeCompanion::new()
    };
    let id = f.add_phone(&serial, Phone::default().with_companion(c));
    let adb = Adb::new(Server::new(f.addr).unwrap());
    let t = Transport {
        serial: serial.clone(),
        transport_id: Some(id),
    };
    let dev = Device::open(&adb, &t, &Ctl::timeout(Duration::from_secs(5))).unwrap();
    let inst = setup::find(
        &dev,
        Trust {
            allow_unpinned: true,
            allow_debug: false,
            accept: None,
        },
    )
    .unwrap();
    let token = Token::generate();
    setup::start(&dev, &inst, &token).unwrap();
    secure::set_policy(&serial, None);
    secure::set_enforcing(true);
    let refused = matches!(
        Session::open(&dev.adb, &dev.t, &token, "test"),
        Err(Error::NotAuthenticated(_))
    );
    // (a cable's serial is not a wireless one: never held)
    secure::set_enforcing(false);
    assert!(refused, "the first frames cannot slip in before the policy");
    assert!(Session::open(&dev.adb, &dev.t, &token, "test").is_ok());
}
