//! Wireless debugging's host services against the fake server: pairing
//! (right code, wrong code, a closed dialog, a hang, an old server), the
//! server's mDNS (on, off, unknown), connect and disconnect, and the
//! classic `tcpip:` / `usb:`.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use buddy_adb::wifi::{ConnectError, Connected, MdnsStatus, PairError, Secret, ServiceKind};
use buddy_adb::{Adb, AdbError, Cancel, Ctl, Server, Transport};
use buddy_fake::{FakeServer, MdnsMode, Phone};

const GUID: &str = "adb-R58M12345-AbCdEf";

fn adb(f: &FakeServer) -> Adb {
    Adb::new(Server::new(f.addr).unwrap())
}

fn ctl() -> Ctl {
    Ctl::timeout(Duration::from_secs(5))
}

fn phone() -> Arc<Mutex<Phone>> {
    let mut p = Phone::new("Pixel_8");
    p.props.insert("ro.serialno".into(), "R58M12345".into());
    Arc::new(Mutex::new(p))
}

fn net(f: &FakeServer) -> Arc<Mutex<Phone>> {
    let p = phone();
    f.wifi_phone(GUID, "192.168.1.20", 37123, p.clone());
    p
}

#[test]
fn mdns_check_and_services() {
    let f = FakeServer::start();
    net(&f);
    let a = adb(&f);
    assert!(a.mdns_check(&ctl()).unwrap().available());
    let s = a.mdns_services(&ctl()).unwrap();
    assert_eq!(s.len(), 1);
    assert_eq!(s[0].kind, ServiceKind::Connect);
    assert_eq!(s[0].name, GUID);
    assert_eq!(s[0].addr, "192.168.1.20:37123".parse().unwrap());

    f.open_pairing_code(GUID, 41001, "123456");
    let s = a.mdns_services(&ctl()).unwrap();
    assert!(
        s.iter()
            .any(|x| x.kind == ServiceKind::Pairing && x.addr.port() == 41001)
    );

    f.set_mdns(MdnsMode::Off);
    assert!(matches!(
        a.mdns_check(&ctl()).unwrap(),
        MdnsStatus::Unavailable(_)
    ));
    assert!(a.mdns_services(&ctl()).unwrap().is_empty());

    // an adb from before mDNS: unavailable, not an error
    f.set_mdns(MdnsMode::Unknown);
    assert!(matches!(
        a.mdns_check(&ctl()).unwrap(),
        MdnsStatus::Unavailable(_)
    ));
}

#[test]
fn pairing_with_the_right_code_connects_by_mdns() {
    let f = FakeServer::start();
    net(&f);
    f.open_pairing_code(GUID, 41001, "123456");
    let a = adb(&f);
    let code = Secret::pairing_code("123 456").unwrap();
    let p = a.pair(&code, "192.168.1.20:41001", &ctl()).unwrap();
    assert_eq!(p.guid.as_deref(), Some(GUID));
    assert!(f.is_paired(GUID));
    // the request carried the code (and only the request)
    assert!(
        f.requests()
            .iter()
            .any(|r| r == "host:pair:123456:192.168.1.20:41001")
    );
    // the server connected it by itself, by the service's name
    let list = a.devices(&ctl()).unwrap();
    assert!(
        list.iter()
            .any(|e| e.serial == format!("{GUID}._adb-tls-connect._tcp")),
        "{list:?}"
    );
}

#[test]
fn a_wrong_code_or_a_closed_dialog_is_said() {
    let f = FakeServer::start();
    net(&f);
    f.open_pairing_code(GUID, 41001, "123456");
    let a = adb(&f);
    let wrong = Secret::pairing_code("654321").unwrap();
    let e = a.pair(&wrong, "192.168.1.20:41001", &ctl()).unwrap_err();
    assert_eq!(e, PairError::WrongCodeOrClosed);
    assert!(!e.to_string().contains("654321"));
    assert!(!f.is_paired(GUID));
    // the dialog closed and opened again: a new port - the old one is gone
    f.close_pairing(GUID);
    f.open_pairing_code(GUID, 41777, "111222");
    let old = Secret::pairing_code("111222").unwrap();
    assert_eq!(
        a.pair(&old, "192.168.1.20:41001", &ctl()).unwrap_err(),
        PairError::WrongCodeOrClosed
    );
    // not an address: refused before anything is sent
    let n = f.requests().len();
    assert!(matches!(
        a.pair(&old, "192.168.1.20", &ctl()).unwrap_err(),
        PairError::BadAddress(_)
    ));
    assert!(matches!(
        a.pair(&old, "x:host:transport-id:1", &ctl()).unwrap_err(),
        PairError::BadAddress(_)
    ));
    assert_eq!(f.requests().len(), n);
}

#[test]
fn a_pairing_that_hangs_times_out_and_cancels() {
    let f = FakeServer::start();
    net(&f);
    f.open_pairing_code(GUID, 41001, "123456");
    f.set_pair_hang(true);
    let a = adb(&f);
    let code = Secret::pairing_code("123456").unwrap();
    let t = Instant::now();
    let e = a
        .pair(
            &code,
            "192.168.1.20:41001",
            &Ctl::timeout(Duration::from_millis(800)),
        )
        .unwrap_err();
    assert_eq!(e, PairError::Timeout);
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    // and a cancel ends it at once
    let c = Cancel::new();
    let c2 = c.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        c2.cancel();
    });
    let t = Instant::now();
    let e = a
        .pair(
            &code,
            "192.168.1.20:41001",
            &Ctl::until_cancelled().with_cancel(&c),
        )
        .unwrap_err();
    assert_eq!(e, PairError::Cancelled);
    assert!(t.elapsed() < Duration::from_secs(2));
}

#[test]
fn a_qr_pairing_by_service_name() {
    let f = FakeServer::start();
    net(&f);
    f.qr_scanned(GUID, 42001, "buddy-AbCdEf1234", "Pw1234567890abcd");
    let a = adb(&f);
    let s = a.mdns_services(&ctl()).unwrap();
    let svc = s
        .iter()
        .find(|x| x.kind == ServiceKind::Pairing)
        .expect("the phone announces the code's name");
    assert_eq!(svc.name, "buddy-AbCdEf1234");
    let pw = Secret::password("Pw1234567890abcd").unwrap();
    // by address, as the program does
    let p = a.pair(&pw, &svc.addr.to_string(), &ctl()).unwrap();
    assert_eq!(p.guid.as_deref(), Some(GUID));
}

#[test]
fn an_old_server_cannot_pair() {
    let f = FakeServer::start();
    net(&f);
    f.open_pairing_code(GUID, 41001, "123456");
    f.set_mdns(MdnsMode::Unknown);
    let code = Secret::pairing_code("123456").unwrap();
    let e = adb(&f)
        .pair(&code, "192.168.1.20:41001", &ctl())
        .unwrap_err();
    assert_eq!(e, PairError::Unsupported);
    assert!(e.to_string().contains("platform-tools 30"));
}

#[test]
fn connect_and_disconnect() {
    let f = FakeServer::start();
    net(&f);
    let a = adb(&f);
    // not paired: the phone does not take this computer
    assert!(matches!(
        a.connect("192.168.1.20:37123", &ctl()),
        Err(ConnectError::NotPaired(_))
    ));
    f.set_paired(GUID, true);
    assert_eq!(a.connect("192.168.1.20:37123", &ctl()), Ok(Connected::Now));
    assert_eq!(
        a.connect("192.168.1.20:37123", &ctl()),
        Ok(Connected::Already)
    );
    assert!(matches!(
        a.connect("192.168.1.99:5555", &ctl()),
        Err(ConnectError::Unreachable(_))
    ));
    assert!(
        a.devices(&ctl())
            .unwrap()
            .iter()
            .any(|e| e.serial == "192.168.1.20:37123")
    );
    a.disconnect("192.168.1.20:37123", &ctl()).unwrap();
    assert!(
        !a.devices(&ctl())
            .unwrap()
            .iter()
            .any(|e| e.serial == "192.168.1.20:37123")
    );
    assert!(matches!(
        a.disconnect("192.168.1.20:37123", &ctl()),
        Err(AdbError::NotFound(_))
    ));
    // not an address or serial: refused before anything is sent
    let n = f.requests().len();
    assert!(a.connect("a b", &ctl()).is_err());
    assert!(a.disconnect("x;y", &ctl()).is_err());
    assert_eq!(f.requests().len(), n);
}

#[test]
fn tcpip_and_back_to_usb() {
    let f = FakeServer::start();
    let p = phone();
    let id = f.add("R58M12345", "device", p.clone());
    let a = adb(&f);
    let t = Transport {
        serial: "R58M12345".into(),
        transport_id: Some(id),
    };
    let said = a.tcpip(&t, 5555, &ctl()).unwrap();
    assert_eq!(said, "restarting in TCP mode port: 5555");
    assert_eq!(f.tcpip_port(&p), Some(5555));
    // adbd restarted: the USB transport comes back under a new id
    let t0 = Instant::now();
    loop {
        let list = a.devices(&ctl()).unwrap();
        if list
            .iter()
            .any(|e| e.serial == "R58M12345" && e.transport_id != Some(id))
        {
            break;
        }
        assert!(t0.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(50));
    }
    // the phone's Wi-Fi address (the fake's default) takes connections
    assert_eq!(a.connect("192.168.1.50:5555", &ctl()), Ok(Connected::Now));
    let net = a
        .devices(&ctl())
        .unwrap()
        .into_iter()
        .find(|e| e.serial == "192.168.1.50:5555")
        .unwrap();
    assert_eq!(
        a.usb(&net.transport(), &ctl()).unwrap(),
        "restarting in USB mode"
    );
    assert_eq!(f.tcpip_port(&p), None);
    let t0 = Instant::now();
    while a
        .devices(&ctl())
        .unwrap()
        .iter()
        .any(|e| e.serial == "192.168.1.50:5555")
    {
        assert!(t0.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(a.tcpip(&t, 0, &ctl()).is_err());
}
