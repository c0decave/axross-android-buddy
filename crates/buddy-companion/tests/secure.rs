//! The companion's own authentication and sealed channel (review net-1 N4)
//! against the fake companion, which has its own key and speaks the
//! exchange from the protocol's text: pairing with a number on both
//! screens, an authenticated and encrypted session on a plaintext
//! transport, an impostor, a downgrade, a wrong buddy, a denied pairing.

use std::sync::Arc;
use std::time::Duration;

use buddy_adb::{Adb, Ctl, Server, Transport};
use buddy_companion::secure::{self, BuddyKey, Pin, Policy};
use buddy_companion::setup::{self, Trust};
use buddy_companion::{Error, Session, Token};
use buddy_device::Device;
use buddy_fake::{FakeCompanion, FakeIdentity, FakeServer, Phone};

const DEV: Trust = Trust {
    allow_unpinned: true,
    allow_debug: false,
    accept: None,
};
const PHONE: &str = "R58M12345";
const SECRET: &str = "hunter2-the-secret-text";

struct Rig {
    f: FakeServer,
    id: u64,
    dev: Device,
    token: Token,
    inst: setup::Installed,
    serial: String,
}

/// A phone at its own address (the policy is per transport: one per test).
fn rig(n: u8, c: FakeCompanion) -> Rig {
    let f = FakeServer::start();
    let serial = format!("192.168.77.{n}:5555");
    let id = f.add_phone(&serial, Phone::default().with_companion(c));
    let adb = Adb::new(Server::new(f.addr).unwrap());
    let t = Transport {
        serial: serial.clone(),
        transport_id: Some(id),
    };
    let dev = Device::open(&adb, &t, &Ctl::timeout(Duration::from_secs(5))).unwrap();
    let inst = setup::find(&dev, DEV).unwrap();
    let token = Token::generate();
    setup::start(&dev, &inst, &token).unwrap();
    Rig {
        f,
        id,
        dev,
        token,
        inst,
        serial,
    }
}

impl Rig {
    fn open(&self) -> Result<Session, Error> {
        Session::open(&self.dev.adb, &self.dev.t, &self.token, "test")
    }

    fn comp<R>(&self, f: impl FnOnce(&mut FakeCompanion) -> R) -> R {
        let p = self.f.phone(self.id);
        let mut p = p.lock().unwrap();
        f(p.companion.as_mut().unwrap())
    }

    fn policy(&self, key: &Arc<BuddyKey>, pin: Option<secure::PublicKey>, expect: bool) {
        secure::set_policy(
            &self.serial,
            Some(Policy {
                key: key.clone(),
                pins: pin
                    .map(|k| Pin {
                        phone: PHONE.into(),
                        key: k,
                    })
                    .into_iter()
                    .collect(),
                expect: expect.then(|| PHONE.to_owned()),
            }),
        );
    }

    /// Pairs: the number on both screens, both users confirm.
    fn pair(&self, key: &BuddyKey) -> secure::PublicKey {
        secure::set_policy(&self.serial, None);
        let s = self.open().unwrap();
        let offer = secure::pair_begin(&s, key).unwrap();
        let shown = self.comp(|c| c.shown_sas.clone());
        assert_eq!(
            Some(offer.sas.clone()),
            shown,
            "both screens show one number"
        );
        secure::pair_confirm(&s, &offer).unwrap()
    }
}

fn companion(id: FakeIdentity) -> FakeCompanion {
    FakeCompanion {
        identity: Some(id),
        ..FakeCompanion::new()
    }
}

#[test]
fn pairing_then_an_authenticated_encrypted_session_on_a_plaintext_transport() {
    let r = rig(1, companion(FakeIdentity::ed25519()));
    let key = Arc::new(BuddyKey::generate());
    // before pairing: a session as it always was - and what is typed is on
    // the wire for anyone
    let s = r.open().unwrap();
    assert!(s.authenticated().is_none());
    assert!(s.hello.has(secure::CAPABILITY) && s.hello.identity.is_some());
    s.call(
        "clipboard.set",
        serde_json::json!({"text": SECRET}),
        Duration::from_secs(5),
    )
    .unwrap();
    drop(s);
    let seen = r.comp(|c| c.wire_in.lock().unwrap().clone());
    assert!(
        seen.windows(SECRET.len()).any(|w| w == SECRET.as_bytes()),
        "the control: unpaired text is readable on the wire"
    );
    r.comp(|c| c.wire_in.lock().unwrap().clear());
    // pairing, then the pin
    let pin = r.pair(&key);
    assert_eq!(
        r.comp(|c| c.paired_buddy.clone().map(|b| b.1)),
        Some(key.public().bytes().to_vec())
    );
    r.policy(&key, Some(pin.clone()), true);
    let s = r.open().unwrap();
    let a = s.authenticated().expect("proved");
    assert_eq!((a.phone.as_str(), &a.key), (PHONE, &pin));
    assert_eq!(secure::authenticated(&r.serial).map(|a| a.key), Some(pin));
    // calls, answers, events all work through the sealed channel
    assert_eq!(
        s.call("ping", serde_json::json!({}), Duration::from_secs(5))
            .unwrap()["time"],
        1
    );
    s.call(
        "clipboard.set",
        serde_json::json!({"text": SECRET}),
        Duration::from_secs(5),
    )
    .unwrap();
    assert_eq!(r.comp(|c| c.clipboard.clone()).as_deref(), Some(SECRET));
    drop(s);
    // and a listener saw none of it
    let seen = r.comp(|c| c.wire_in.lock().unwrap().clone());
    let sent = r.comp(|c| c.wire_out.lock().unwrap().clone());
    for (what, wire) in [("in", seen), ("out", sent)] {
        assert!(!wire.is_empty());
        assert!(
            !wire.windows(SECRET.len()).any(|w| w == SECRET.as_bytes()),
            "the typed text is on the wire ({what})"
        );
        assert!(
            !wire.windows(6).any(|w| w == b"\"ping\""),
            "a method name is on the wire ({what}) after the exchange"
        );
    }
    assert_eq!(r.comp(|c| c.sealed_sessions), 1);
    secure::set_policy(&r.serial, None);
}

#[test]
fn a_p256_keystore_key_works_the_same() {
    let r = rig(2, companion(FakeIdentity::p256()));
    let key = Arc::new(BuddyKey::generate());
    let pin = r.pair(&key);
    assert_eq!(pin.alg(), secure::Alg::P256);
    r.policy(&key, Some(pin), true);
    let s = r.open().unwrap();
    assert!(s.authenticated().is_some());
    s.call("ping", serde_json::json!({}), Duration::from_secs(5))
        .unwrap();
    secure::set_policy(&r.serial, None);
}

#[test]
fn an_impostor_with_another_key_is_refused() {
    let r = rig(3, companion(FakeIdentity::ed25519()));
    let key = Arc::new(BuddyKey::generate());
    let pin = r.pair(&key);
    // another device at the address: it has the token (it saw it in the
    // clear) and its own key
    r.comp(|c| c.identity = Some(FakeIdentity::ed25519()));
    r.policy(&key, Some(pin), true);
    match r.open() {
        Err(Error::Impostor) => {}
        other => panic!("{other:?}"),
    }
    // nothing but hello and auth was ever asked of it
    assert!(r.comp(|c| {
        c.requests
            .iter()
            .all(|(m, _)| m != "secure.begin" && m != "clipboard.set")
    }));
    secure::set_policy(&r.serial, None);
}

#[test]
fn a_phone_with_a_pin_that_stops_offering_the_exchange_is_not_talked_to() {
    let r = rig(4, companion(FakeIdentity::ed25519()));
    let key = Arc::new(BuddyKey::generate());
    let pin = r.pair(&key);
    r.policy(&key, Some(pin), true);
    // the downgrade: no exchange offered, then no key named at all
    r.comp(|c| {
        c.requests.clear();
        c.offers_exchange = false;
    });
    assert!(matches!(r.open(), Err(Error::NotAuthenticated(_))));
    r.comp(|c| c.identity = None);
    assert!(matches!(r.open(), Err(Error::NotAuthenticated(_))));
    assert!(r.comp(|c| c.requests.is_empty()), "nothing was asked of it");
    secure::set_policy(&r.serial, None);
}

#[test]
fn a_companion_that_does_not_know_this_buddy_is_not_authenticated() {
    let r = rig(5, companion(FakeIdentity::ed25519()));
    let key = Arc::new(BuddyKey::generate());
    let pin = r.pair(&key);
    // the companion was reinstalled: it forgot the pairing
    r.comp(|c| c.paired_buddy = None);
    r.policy(&key, Some(pin), true);
    match r.open() {
        Err(Error::NotAuthenticated(m)) => assert!(m.contains("key"), "{m}"),
        other => panic!("{other:?}"),
    }
    secure::set_policy(&r.serial, None);
}

#[test]
fn a_denied_pairing_pins_nothing() {
    let r = rig(6, companion(FakeIdentity::ed25519()));
    r.comp(|c| c.user_confirms = false);
    let key = BuddyKey::generate();
    secure::set_policy(&r.serial, None);
    let s = r.open().unwrap();
    let offer = secure::pair_begin(&s, &key).unwrap();
    match secure::pair_confirm(&s, &offer) {
        Err(Error::Remote { code, .. }) => assert_eq!(code, "denied"),
        other => panic!("{other:?}"),
    }
    assert!(r.comp(|c| c.paired_buddy.is_none()));
}

#[test]
fn a_cancelled_pairing_leaves_nothing_on_the_phone() {
    let r = rig(7, companion(FakeIdentity::ed25519()));
    let key = BuddyKey::generate();
    secure::set_policy(&r.serial, None);
    let s = r.open().unwrap();
    secure::pair_begin(&s, &key).unwrap();
    assert!(r.comp(|c| c.shown_sas.is_some()));
    secure::pair_cancel(&s);
    assert!(r.comp(|c| c.shown_sas.is_none()));
    // the confirm that follows has nothing to confirm
    assert!(
        s.call(
            "pair.confirm",
            serde_json::json!({}),
            Duration::from_secs(5)
        )
        .is_err()
    );
    assert!(r.comp(|c| c.paired_buddy.is_none()));
}

#[test]
fn without_a_pin_nothing_changes_and_a_pin_of_another_phone_does_not_apply() {
    let r = rig(8, companion(FakeIdentity::ed25519()));
    let key = Arc::new(BuddyKey::generate());
    // a policy with no pins: as it always was
    r.policy(&key, None, true);
    assert!(r.open().unwrap().authenticated().is_none());
    // a pin of another key, nobody expected: the companion is not that one
    let other = BuddyKey::generate().public();
    r.policy(&key, Some(other), false);
    assert!(r.open().unwrap().authenticated().is_none());
    secure::set_policy(&r.serial, None);
}

#[test]
fn an_unexpected_companion_with_a_pinned_key_is_recognised_and_proven() {
    // (a typed address, nobody expected: the key says whose phone it is)
    let r = rig(9, companion(FakeIdentity::ed25519()));
    let key = Arc::new(BuddyKey::generate());
    let pin = r.pair(&key);
    r.policy(&key, Some(pin.clone()), false);
    let s = r.open().unwrap();
    assert_eq!(s.authenticated().map(|a| a.key.clone()), Some(pin));
    secure::set_policy(&r.serial, None);
}

#[test]
fn a_big_picture_stream_goes_through_the_sealed_channel() {
    let r = rig(10, companion(FakeIdentity::ed25519()));
    let key = Arc::new(BuddyKey::generate());
    let pin = r.pair(&key);
    r.policy(&key, Some(pin), true);
    let s = r.open().unwrap();
    assert!(s.authenticated().is_some());
    setup::ask_screen_consent(&r.dev, &r.inst).unwrap();
    let until = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let ev = s.events().recv_deadline(until).expect("screen.state");
        if ev.name == "screen.state" {
            break;
        }
    }
    let r2 =
        buddy_companion::remote::screen_start(&s, buddy_companion::remote::StreamParams::default());
    assert!(r2.is_ok(), "{r2:?}");
    let t = std::time::Instant::now();
    let mut n = 0;
    while t.elapsed() < Duration::from_secs(5) && n < 5 {
        if s.media().recv_timeout(Duration::from_millis(500)).is_ok() {
            n += 1;
        }
    }
    assert!(n >= 5, "only {n} pictures");
    secure::set_policy(&r.serial, None);
}
