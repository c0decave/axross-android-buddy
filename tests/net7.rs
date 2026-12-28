//! Review net-7 regressions that need no phone.
use axross_android_buddy::doctor::{self, Cause, Input, TlsState};
use axross_android_buddy::hostnet::{self, Iface, IfaceKind, Snapshot, Turn};
use axross_android_buddy::linksec::{self, Security};
use buddy_adb::{Adb, Cancel, Server};
use buddy_fake::FakeServer;

/// Whether `t` says an adb transport is encrypted: every "encrypt" must sit
/// in a negation, a "cannot confirm", or the one thing buddy does call
/// encrypted and verified (its companion channel).
fn claims_encryption(t: &str) -> Option<String> {
    let l = t.to_lowercase();
    let mut from = 0;
    while let Some(i) = l[from..].find("encrypt") {
        let at = from + i;
        let before = &l[at.saturating_sub(48)..at];
        let after = &l[at..(at + 30).min(l.len())];
        let ok = [
            "not ", "cannot", "never", "no ", "only", "designed", "confirm", "whether",
        ]
        .iter()
        .any(|w| before.contains(w))
            || after.contains("not confirmed");
        if !ok {
            return Some(format!(
                "...{}...",
                &l[at.saturating_sub(48)..(at + 20).min(l.len())]
            ));
        }
        from = at + 7;
    }
    None
}

/// R7-1: no string for an adb transport claims encryption - not the label,
/// the header marks (server-named or typed), the card of either, nor what
/// the doctor says of a connected or connectable phone.
#[test]
fn no_ui_string_claims_encryption_for_an_adb_transport() {
    let mut all: Vec<String> = vec![
        Security::Wireless.label().into(),
        linksec::TLS_MEANS.into(),
        linksec::UNVERIFIED_TITLE.into(),
        linksec::unverified_card_text("Files", true),
        linksec::unverified_card_text("Files", false),
    ];
    for serial in [
        "adb-R58M12345-AbCdEf._adb-tls-connect._tcp",
        "192.168.1.20:37125",
    ] {
        let (m, why) = linksec::tls_mark(serial);
        all.push(m.into());
        all.push(why.into());
    }
    for w in [
        TlsState::Working,
        TlsState::Ready,
        TlsState::Impossible,
        TlsState::Failing,
    ] {
        all.push(w.word().into());
    }
    // the doctor's words for a phone that is connected, or can be
    let mut f = doctor::Facts::blank();
    f.connected_tls = true;
    let a: std::net::SocketAddr = "192.168.1.20:37123".parse().unwrap();
    let mut g = doctor::Facts::blank();
    g.mdns = doctor::MdnsFact::Working;
    g.connect_services = vec![a];
    g.announced_probe = Some(axross_android_buddy::tlsprobe::Probe::Tls);
    g.target = Some(a);
    g.target_probe = Some(axross_android_buddy::tlsprobe::Probe::Tls);
    for facts in [&f, &g] {
        let d = doctor::diagnose(facts);
        all.push(d.headline.clone());
        all.push(d.why.clone());
        all.push(d.tls.word().into());
        for s in &d.steps {
            all.push(format!("{s:?}"));
        }
    }
    for t in &all {
        assert_eq!(claims_encryption(t), None, "claims encryption: {t}");
    }
    // (the check itself is not blind)
    assert!(claims_encryption("The connection is encrypted").is_some());
    assert!(claims_encryption("encrypted (TLS)").is_some());
    // and the card still names the way: the companion's channel
    let t = linksec::unverified_card_text("Files", true);
    assert!(t.contains("companion"), "{t}");
}

/// R7-3: a typed link-local address without an interface is not probed and
/// not blamed on the phone or the network: the doctor says it needs an
/// interface and offers the ones found.
#[test]
fn a_typed_scopeless_link_local_address_asks_for_an_interface() {
    let _turn = Turn::exclusive();
    let iface = |n: &str, kind| Iface {
        name: n.into(),
        label: String::new(),
        kind,
        addrs: vec![],
        gateway_serves: false,
        ssid: None,
    };
    hostnet::set_override(Some(Snapshot {
        ifaces: vec![
            iface("wlan0", IfaceKind::Wifi),
            iface("usb0", IfaceKind::Usb),
        ],
        ..Default::default()
    }));
    let f = FakeServer::start();
    let adb = Adb::new(Server::new(f.addr).unwrap());
    let input = Input {
        guid: None,
        addr: Some("[fe80::1]:5555".into()),
        sdk: None,
        link_hint: None,
        connect_error: None,
        connected_tls: false,
        tls_absent_here: false,
        adb_path: None,
        serial: None,
    };
    let facts = doctor::collect(&adb, &input, &Cancel::new());
    hostnet::set_override(None);
    assert_eq!(facts.target_probe, None, "not probed");
    let d = doctor::diagnose(&facts);
    assert_eq!(d.cause, Cause::AnnouncedWithoutInterface, "{d:?}");
    let text = format!("{} {} {:?}", d.headline, d.why, d.steps);
    assert!(text.contains("wlan0") && text.contains("usb0"), "{text}");
    assert!(text.contains("[fe80::1%wlan0]:5555"), "{text}");
    assert!(
        !text.contains("did not answer") && !text.contains("asleep"),
        "{text}"
    );
}

/// R7-4: a remembered link-local address whose interface is gone names the
/// interface and the way on; one that is no address at all says to forget
/// and connect again.
#[test]
fn a_remembered_zone_that_is_gone_is_named() {
    let t = axross_android_buddy::wifi::unparsable_remembered("[fe80::1%enx00aabbccdd]:5555");
    assert!(t.contains("enx00aabbccdd"), "{t}");
    assert!(t.contains("not on this computer"), "{t}");
    assert!(t.contains("Next:") && t.contains("Forget"), "{t}");
    assert!(!t.contains("is not an address"), "{t}");
    let t = axross_android_buddy::wifi::unparsable_remembered("garbage");
    assert!(t.contains("Next:"), "{t}");
}
