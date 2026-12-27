//! Review net-6 regressions that need no phone.
use axross_android_buddy::linksec;

/// R6-4: a typed `ip:port` is "encrypted" only by this program's own probe,
/// a connection the adb server did not make: the card must not say the
/// connection is encrypted, and must name a next step.
#[test]
fn the_card_for_a_typed_address_does_not_claim_encryption() {
    let t = linksec::unverified_card_text("Files", false);
    assert!(!t.contains("The connection is encrypted"), "{t}");
    assert!(t.contains("not known to be encrypted"), "{t}");
    assert!(t.contains("Next:"), "{t}");
    // (the server's own transport: TLS by its doing)
    let t = linksec::unverified_card_text("Files", true);
    assert!(t.contains("The connection is encrypted"), "{t}");
}

/// R6-8: an acknowledgement given while no transport id was known does not
/// stand once one appears; one given for an id needs that same id.
#[test]
fn an_acknowledgement_without_an_id_does_not_outlive_the_ids_appearing() {
    use axross_android_buddy::ui::wifi::ack_holds;
    assert!(!ack_holds(Some(None), Some(Some(7))));
    assert!(ack_holds(Some(None), Some(None)));
    assert!(ack_holds(Some(Some(7)), Some(Some(7))));
    assert!(!ack_holds(Some(Some(7)), Some(Some(8))));
}

mod zones {
    use axross_android_buddy::doctor::{self, Cause, Facts};
    #[cfg(target_os = "linux")]
    use axross_android_buddy::hostnet::{Iface, IfaceKind, Snapshot};
    use axross_android_buddy::wifi;
    use buddy_adb::wifi::{MdnsService, ServiceKind};

    fn service(addr: &str) -> MdnsService {
        MdnsService {
            name: "adb-R58M12345-abcdef".into(),
            kind: ServiceKind::Connect,
            addr: addr.parse().unwrap(),
        }
    }

    /// R6-5: a link-local address without its interface is neither probed
    /// nor offered; the diagnosis says why and what to type.
    #[test]
    fn a_scopeless_link_local_announcement_is_held_back_with_a_next_step() {
        let list = [service("[fe80::1]:37123"), service("[fe80::2%2]:37124")];
        let ok = doctor::announced_for(&list, Some("adb-R58M12345-abcdef"), None);
        assert_eq!(ok, vec!["[fe80::2%2]:37124".parse().unwrap()]);
        let held = doctor::scopeless_for(&list, Some("adb-R58M12345-abcdef"), None);
        assert_eq!(held, vec!["[fe80::1]:37123".parse().unwrap()]);
        let mut f = Facts::blank();
        f.scopeless = held;
        let d = doctor::diagnose(&f);
        assert_eq!(d.cause, Cause::AnnouncedWithoutInterface);
        assert!(!d.steps.is_empty());
        // (never blamed on the route or the network)
        assert!(!d.headline.contains("isolation"), "{}", d.headline);
    }

    /// R6-5: connecting to one says the same, and does not reach the server.
    #[test]
    fn a_scopeless_link_local_connect_is_refused_with_a_next_step() {
        let f = buddy_fake::FakeServer::start();
        let adb = buddy_adb::Adb::new(buddy_adb::Server::new(f.addr).unwrap());
        let e = wifi::connect_checked(
            &adb,
            "[fe80::1]:5555",
            &wifi::Expect::default(),
            &buddy_adb::Cancel::new(),
        )
        .unwrap_err();
        assert!(e.contains("Next:") && e.contains("interface"), "{e}");
    }

    /// R6-5: a remembered zone is the interface's name, not its index.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_zone_is_stored_by_the_interfaces_name() {
        let s = wifi::stable_addr("[fe80::1%1]:5555");
        assert!(
            s.starts_with("[fe80::1%") && !s.starts_with("[fe80::1%1]"),
            "{s}"
        );
        // (it connects to the same place)
        assert_eq!(
            buddy_adb::wifi::parse_addr(&s),
            buddy_adb::wifi::parse_addr("[fe80::1%1]:5555")
        );
        // (an address without a zone stays as it is)
        assert_eq!(wifi::stable_addr("192.168.1.5:5555"), "192.168.1.5:5555");
    }

    /// R6-5: an IPv6 zone on a Bluetooth network is told as one.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_zone_on_a_bluetooth_interface_is_a_bluetooth_link() {
        let named = wifi::stable_addr("[fe80::1%1]:5555");
        let name = named
            .trim_start_matches("[fe80::1%")
            .trim_end_matches("]:5555")
            .to_owned();
        let iface = |kind| Snapshot {
            ifaces: vec![Iface {
                name: name.clone(),
                label: String::new(),
                kind,
                addrs: vec![],
                gateway_serves: false,
                ssid: None,
            }],
            routes: vec![],
            neighbors: vec![],
        };
        assert!(wifi::link_of_zone(1, &iface(IfaceKind::Bluetooth)).is_some());
        assert!(wifi::link_of_zone(1, &iface(IfaceKind::Wifi)).is_none());
    }

    /// R6-5: plaintext on an IPv6 link-local of unknown kind is refused with
    /// the step that works (the phone's IPv4 address on that link).
    #[test]
    fn the_plaintext_refusal_for_ipv6_names_a_step() {
        let r = wifi::Reached {
            serial: "[fe80::1%1]:5555".into(),
            hw_serial: Some("R58M12345".into()),
            model: "Pixel".into(),
            guid: None,
            addr: Some("[fe80::1%1]:5555".into()),
            unauthorized: false,
            proof: None,
            checked: false,
            tls: false,
            net: None,
            bt_addr: None,
            sdk: Some(34),
        };
        let e = wifi::plain_guard(&r, &wifi::Expect::default()).unwrap_err();
        assert!(e.contains("IPv4") && e.contains("Next:"), "{e}");
    }
}
