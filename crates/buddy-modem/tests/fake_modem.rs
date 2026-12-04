//! The phone's AT channel against the fake phone's modem (buddy-fake): the
//! relay's start and its refusals, one command at a time with its final
//! code, errors, a silent modem (timeout), a slow one, unsolicited codes
//! between and during commands, the `> ` prompt, a hang-up.

use std::time::{Duration, Instant};

use buddy_adb::{Adb, Cancel, Ctl, Server, Transport};
use buddy_device::Device;
use buddy_fake::{FakeModem, FakeServer, Phone, Reply};
use buddy_modem::frame::{AtSession, Options, Status};
use buddy_modem::link::LinkError;
use buddy_modem::phone::{OpenError, PhoneLink, Root};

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

fn quick() -> Options {
    Options {
        timeout: Duration::from_millis(800),
        idle: Duration::from_millis(200),
        ..Options::default()
    }
}

fn open(m: FakeModem) -> (FakeServer, AtSession<PhoneLink>, FakeModem) {
    let f = FakeServer::start();
    let id = f.add_phone("PIXEL7", Phone::new("Pixel_7").with_modem(m.clone()));
    let dev = device(&f, "PIXEL7", id);
    let (link, pending) = PhoneLink::open(&dev, Root::Su, &Cancel::new()).unwrap();
    (f, AtSession::with_pending(link, pending), m)
}

#[test]
fn commands_one_at_a_time_with_their_final_codes() {
    let (_f, mut at, m) = open(FakeModem::pixel());
    let r = at.execute("AT+CSQ", &quick(), &|| false);
    assert_eq!(r.status, Status::Ok);
    assert_eq!(r.lines, vec!["+CSQ: 18,99"]);
    let r = at.execute("AT+CGMI", &quick(), &|| false);
    assert_eq!(r.lines, vec!["Google"]);
    let r = at.execute("AT+CIMI=X", &quick(), &|| false);
    assert_eq!(r.status, Status::Error);
    assert_eq!(r.detail.as_deref(), Some("SIM not inserted"));
    let r = at.execute("AT+NOSUCH", &quick(), &|| false);
    assert_eq!(r.terminal, "ERROR");
    assert_eq!(m.got(), vec!["AT+CSQ", "AT+CGMI", "AT+CIMI=X", "AT+NOSUCH"]);
    assert!(
        buddy_modem::parse::facts(&at.execute("AT+CEREG?", &quick(), &|| false))
            .iter()
            .any(|(k, v)| k == "+CEREG" && v == "registered, home network")
    );
}

#[test]
fn a_silent_modem_times_out_and_a_slow_one_is_waited_for() {
    let (_f, mut at, _m) = open(FakeModem::pixel());
    let t = Instant::now();
    let r = at.execute("AT+GOOGSILENT", &quick(), &|| false);
    assert_eq!(r.status, Status::Timeout);
    assert!(t.elapsed() < Duration::from_secs(3));
    // (the next command is not confused by the silent one)
    let r = at.execute("AT+GOOGSLOW", &quick(), &|| false);
    assert_eq!(r.status, Status::Ok);
    assert_eq!(r.lines, vec!["SLOW"]);
    assert_eq!(at.execute("AT", &quick(), &|| false).status, Status::Ok);
}

#[test]
fn unsolicited_codes_and_an_echo() {
    let mut m = FakeModem::pixel();
    m.urc = Some((150, "+CMTI: \"SM\",4".into()));
    m.echo = true;
    let (_f, mut at, _m) = open(m);
    let t = Instant::now();
    while t.elapsed() < Duration::from_millis(600) {
        at.poll(Duration::from_millis(100)).unwrap();
    }
    let urcs = at.take_urcs();
    assert!(!urcs.is_empty() && urcs.iter().all(|u| u == "+CMTI: \"SM\",4"));
    let r = at.execute("AT+CSQ", &quick(), &|| false);
    assert!(r.echo);
    assert_eq!(r.lines, vec!["+CSQ: 18,99"]);
}

#[test]
fn a_message_after_the_prompt() {
    let (_f, mut at, m) = open(FakeModem::pixel());
    let r = at.execute_with_body("AT+CMGS=17", "0011000B919471...", &quick(), &|| false);
    assert_eq!(r.status, Status::Ok);
    assert_eq!(r.values("+CMGS:"), vec!["7"]);
    assert_eq!(m.got(), vec!["AT+CMGS=17", "<body 0011000B919471...>"]);
}

#[test]
fn a_hang_up_ends_the_link() {
    let (_f, mut at, _m) = open(FakeModem::pixel());
    let r = at.execute("AT+GOOGHANGUP", &quick(), &|| false);
    assert_eq!(r.status, Status::Io);
    assert!(matches!(
        at.poll(Duration::from_millis(50)),
        Err(LinkError::Closed(_))
    ));
}

#[test]
fn the_relay_refuses_what_it_must() {
    let f = FakeServer::start();
    for (m, want) in [
        (
            FakeModem {
                busy: true,
                ..FakeModem::pixel()
            },
            OpenError::Busy,
        ),
        (
            FakeModem {
                no_channel: true,
                ..FakeModem::pixel()
            },
            OpenError::NoChannel,
        ),
        (
            FakeModem {
                no_access: true,
                ..FakeModem::pixel()
            },
            OpenError::NoAccess,
        ),
    ] {
        let id = f.add_phone("P", Phone::new("Pixel_8").with_modem(m.clone()));
        let dev = device(&f, "P", id);
        let e = PhoneLink::open(&dev, Root::Su, &Cancel::new())
            .err()
            .unwrap();
        assert_eq!(e, want);
        assert!(m.got().is_empty(), "nothing reached the modem");
        f.remove(id);
    }
    // no su: said, nothing started
    let mut p = Phone::new("Pixel_8").with_modem(FakeModem::pixel());
    p.su = false;
    let id = f.add_phone("NOROOT", p);
    let dev = device(&f, "NOROOT", id);
    assert!(matches!(
        PhoneLink::open(&dev, Root::Su, &Cancel::new()),
        Err(OpenError::NoRoot(_))
    ));
}

#[test]
fn a_cancel_ends_a_waiting_command() {
    let (_f, mut at, _m) = open(FakeModem::pixel());
    let stop = std::sync::atomic::AtomicBool::new(false);
    let t = Instant::now();
    let r = at.execute(
        "AT+GOOGSILENT",
        &Options {
            timeout: Duration::from_secs(30),
            ..Options::default()
        },
        &|| {
            if t.elapsed() > Duration::from_millis(200) {
                stop.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            stop.load(std::sync::atomic::Ordering::SeqCst)
        },
    );
    assert_eq!(r.status, Status::Cancelled);
    assert!(t.elapsed() < Duration::from_secs(2));
    let _ = Reply::Silent;
}
