//! When may a phone be reached without encryption? (review net-2 Part B.)
//!
//! The rule the user set: **TLS first, always**. On Android 11 and newer a
//! phone is reached by Wireless debugging (TLS) whenever that can run;
//! legacy `adb tcpip` (plaintext) is a last resort, never chosen
//! automatically - not at connect, not at reconnect - and only after TLS is
//! *proven* impossible, with an explicit per-phone opt-in and the honest
//! warning. A phone that was opted in is offered the switch back to TLS as
//! soon as TLS can run ([`proposal`]).
//!
//! What "impossible" rests on (docs/PHONE-NETWORK.md, "What Wireless
//! debugging needs", with the AOSP sources):
//! - Android 10 and older (API 29) have no Wireless debugging at all
//!   (it came with Android 11, API 30);
//! - from Android 11 on, `AdbDebuggingManager` runs the TLS server only while
//!   the phone is a **client of a Wi-Fi network** it has a BSSID for (and
//!   that the user trusts), stops it when Wi-Fi goes off, the network is
//!   left or its BSSID changes. A phone that only *provides* a network - its
//!   own hotspot, Bluetooth tethering - is not such a client: Wireless
//!   debugging does not run for that link ([`Plan::PlainAllowed`] after a
//!   check on the link found no TLS listener).
//!
//! Sans I/O: numbers and words in, a decision out.

use crate::netlink::detect::LinkKind;

/// Android 11 is API level 30: the first with Wireless debugging.
pub const FIRST_TLS_SDK: u32 = 30;

/// Why plaintext may be offered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Why {
    /// The phone's Android has no Wireless debugging.
    AndroidTooOld(u32),
    /// The link is the phone's own network (hotspot, Bluetooth), where
    /// Wireless debugging does not run - and a check on this link found no
    /// TLS listener.
    OwnNetwork(LinkKind),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Plan {
    /// TLS is possible (or not yet shown impossible): plaintext is not
    /// offered, and `next` is what to do instead.
    TlsRequired { next: String },
    /// TLS is proven impossible: plaintext may be offered - with the phone's
    /// own opt-in and the warning.
    PlainAllowed { why: Why },
}

impl Plan {
    pub fn plain_allowed(&self) -> bool {
        matches!(self, Plan::PlainAllowed { .. })
    }
}

/// What a caller has established for a connect that may end up in
/// plaintext (review net-3 N2, N3): the phone's own opt-in, and the links
/// on which TLS was *proven* impossible for this phone just now
/// (see the doctor's reading). Nothing granted is the default: plaintext is refused for
/// an Android 11+ (or unknown) phone.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Grant {
    pub opted_in: bool,
    pub absent_links: Vec<LinkKind>,
}

/// How long a finding "no TLS here" stands: networks and phones change
/// (Wi-Fi joined, Wireless debugging switched on); after this it is read
/// again before the older way is offered (review net-3 N3).
pub const ABSENCE_TTL: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// What a refused plaintext connect starts with: the window turns it into
/// the connection doctor's next step ([`crate::ui::wifi`]).
pub const PLAIN_REFUSED: &str = "Not connected, not encrypted: ";
/// What a refusal for a phone whose Android could not be read starts with.
pub const SDK_UNKNOWN: &str = "Not connected, Android version unknown: ";

/// The rule applied after every network connect (review net-3 N2): a
/// transport that is not TLS is accepted when the phone is Android 10 or
/// older (it has nothing else), or when the last resort was granted
/// ([`Grant`]: opted in, TLS proven impossible on this link for this
/// phone). Otherwise it is refused with the step to take. `sdk` is what the
/// phone said (or the user confirmed); `link` where the address is.
pub fn guard(
    sdk: Option<u32>,
    link: Option<LinkKind>,
    grant: Option<&Grant>,
) -> Result<(), String> {
    if sdk.is_some_and(|s| s < FIRST_TLS_SDK) {
        return Ok(());
    }
    let link = link.unwrap_or(LinkKind::Wifi);
    let absent = grant.is_some_and(|g| g.absent_links.contains(&link));
    let p = plan(sdk, link, absent);
    match refusal(&p, grant.is_some_and(|g| g.opted_in)) {
        None => Ok(()),
        Some(_) if sdk.is_none() => Err(format!(
            "{SDK_UNKNOWN}this address speaks plain adb (adb tcpip, not encrypted) and the phone's Android version could not be read, so it is not known whether Wireless debugging exists on it. It was disconnected again. Next: connect the phone by cable once to read it, or - if you know it is Android 10 or older - confirm that and connect again."
        )),
        Some(r) => Err(format!(
            "{PLAIN_REFUSED}this address speaks plain adb (adb tcpip) and the phone is Android {} - it has Wireless debugging (designed to be encrypted; buddy cannot confirm it). It was disconnected again. {r}",
            sdk.map_or_else(|| "?".to_owned(), |s| format!("(API {s})"))
        )),
    }
}

/// What plaintext may be used for, given the phone's Android (`sdk`: None
/// where it is not known - then as new as it can be), the link, and whether
/// a check on this link found no TLS listener (`tls_absent_here`).
pub fn plan(sdk: Option<u32>, link: LinkKind, tls_absent_here: bool) -> Plan {
    if let Some(s) = sdk.filter(|s| *s < FIRST_TLS_SDK) {
        return Plan::PlainAllowed {
            why: Why::AndroidTooOld(s),
        };
    }
    match link {
        LinkKind::BluetoothNet | LinkKind::Hotspot if tls_absent_here => Plan::PlainAllowed {
            why: Why::OwnNetwork(link),
        },
        LinkKind::BluetoothNet | LinkKind::Hotspot => Plan::TlsRequired {
            next: format!(
                "Wireless debugging usually does not run on {} (the phone must be a client of a Wi-Fi network for it). Press \"Check Wireless debugging here\": if the phone is also on a Wi-Fi network it may listen on this one too; if nothing answers, the older way becomes available.",
                link.through()
            ),
        },
        _ => Plan::TlsRequired {
            next: "Use Wireless debugging: switch it on in the phone's Developer options (the phone and this computer on the same Wi-Fi) and pair with the QR code or the pairing code. It is designed to be encrypted (buddy cannot confirm it for a given connection; who answered is a separate check), and it is how this phone is reached.".into(),
        },
    }
}

/// The honest warning that goes with the opt-in.
pub fn warning(why: &Why) -> String {
    let because = match why {
        Why::AndroidTooOld(s) => {
            format!("this phone's Android (API {s}) has no Wireless debugging")
        }
        Why::OwnNetwork(l) => format!(
            "Wireless debugging does not run on {} (the phone is not a client of a Wi-Fi network there)",
            l.through()
        ),
    };
    format!(
        "Because {because}, the only way is adb tcpip. It is NOT encrypted: anyone on this network can read everything that goes over it - files, typed text, an unlock PIN, the screen - and can change it or answer as the phone. The phone also accepts ADB connections on that port from the whole network until it restarts. Do it only on a network you trust (your own Bluetooth link; not a hotspot strangers have the password of), and switch back to USB when done. This program asks before private data goes over it, again for each session."
    )
}

/// The refusal a worker gives when plaintext is not allowed (the window's
/// gate says the same before the click; this is the second lock).
pub fn refusal(plan: &Plan, opted_in: bool) -> Option<String> {
    match plan {
        Plan::TlsRequired { next } => Some(format!(
            "adb tcpip (not encrypted) is not used here: TLS is possible, or not yet shown impossible. {next}"
        )),
        Plan::PlainAllowed { .. } if !opted_in => Some(
            "adb tcpip (not encrypted) needs this phone's own opt-in first: tick the box that says you understand it is not encrypted"
                .into(),
        ),
        Plan::PlainAllowed { .. } => None,
    }
}

/// A phone that is reached in plaintext (it was opted in) while TLS can run
/// now: the proposal to switch, or None. `link` is the one the phone is on
/// now; `sdk` as remembered.
pub fn proposal(sdk: Option<u32>, link: LinkKind, plain_now: bool) -> Option<String> {
    if !plain_now {
        return None;
    }
    match plan(sdk, link, false) {
        Plan::TlsRequired { .. } if matches!(link, LinkKind::Wifi) && sdk.is_none_or(|s| s >= FIRST_TLS_SDK) => Some(
            "This phone can use Wireless debugging now (it is on Wi-Fi and its Android has it). It is designed to be encrypted; adb tcpip is not. Switch: turn Wireless debugging on in its Developer options and pair it (QR or code), then \"Back to USB\" for the old connection."
                .into(),
        ),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Android 11+ on shared Wi-Fi: TLS, never plaintext - the whole point.
    #[test]
    fn tls_possible_means_no_plaintext() {
        for sdk in [Some(30), Some(34), None] {
            let p = plan(sdk, LinkKind::Wifi, false);
            assert!(!p.plain_allowed(), "{sdk:?}");
            assert!(refusal(&p, true).is_some(), "an opt-in does not lift it");
        }
        // even a check "found nothing" on shared Wi-Fi does not open it
        assert!(!plan(Some(33), LinkKind::Wifi, true).plain_allowed());
        assert!(!plan(Some(33), LinkKind::Usb, true).plain_allowed());
    }

    #[test]
    fn android_10_and_older_may_use_the_older_way_with_an_opt_in() {
        for sdk in [21, 28, 29] {
            let p = plan(Some(sdk), LinkKind::Wifi, false);
            assert_eq!(
                p,
                Plan::PlainAllowed {
                    why: Why::AndroidTooOld(sdk)
                }
            );
            assert!(refusal(&p, false).unwrap().contains("opt-in"));
            assert_eq!(refusal(&p, true), None);
        }
    }

    #[test]
    fn a_phones_own_network_is_proven_by_a_check_not_assumed() {
        for l in [LinkKind::BluetoothNet, LinkKind::Hotspot] {
            let before = plan(Some(34), l, false);
            assert!(!before.plain_allowed());
            let Plan::TlsRequired { next } = &before else {
                panic!()
            };
            assert!(next.contains("Check Wireless debugging here"), "{next}");
            let after = plan(Some(34), l, true);
            assert_eq!(
                after,
                Plan::PlainAllowed {
                    why: Why::OwnNetwork(l)
                }
            );
            assert!(warning(&Why::OwnNetwork(l)).contains("NOT encrypted"));
        }
    }

    #[test]
    fn an_opted_in_phone_is_offered_the_switch_when_tls_can_run() {
        // on Wi-Fi now, Android 14: propose
        assert!(
            proposal(Some(34), LinkKind::Wifi, true)
                .unwrap()
                .contains("Wireless debugging")
        );
        // an unknown Android on Wi-Fi: propose too (as new as it can be)
        assert!(proposal(None, LinkKind::Wifi, true).is_some());
        // an old phone, a tether, a phone not in plaintext: nothing to propose
        assert_eq!(proposal(Some(28), LinkKind::Wifi, true), None);
        assert_eq!(proposal(Some(34), LinkKind::BluetoothNet, true), None);
        assert_eq!(proposal(Some(34), LinkKind::Wifi, false), None);
    }

    /// N2: a plain port on an Android 11+ phone is refused with a next
    /// step; an old phone passes; the last resort needs the grant AND the
    /// link's finding.
    #[test]
    fn a_plain_transport_is_refused_on_android_11_and_unknown() {
        let e = guard(Some(34), Some(LinkKind::Wifi), None).unwrap_err();
        assert!(
            e.starts_with(PLAIN_REFUSED) && e.contains("Wireless debugging"),
            "{e}"
        );
        let e = guard(None, None, None).unwrap_err();
        assert!(e.starts_with(SDK_UNKNOWN) && e.contains("cable"), "{e}");
        assert!(guard(Some(29), Some(LinkKind::Wifi), None).is_ok());
        // opted in alone does not open it; neither does a finding alone
        let opted = Grant {
            opted_in: true,
            absent_links: vec![],
        };
        assert!(guard(Some(34), Some(LinkKind::BluetoothNet), Some(&opted)).is_err());
        let found = Grant {
            opted_in: false,
            absent_links: vec![LinkKind::BluetoothNet],
        };
        assert!(guard(Some(34), Some(LinkKind::BluetoothNet), Some(&found)).is_err());
        let both = Grant {
            opted_in: true,
            absent_links: vec![LinkKind::BluetoothNet],
        };
        assert!(guard(Some(34), Some(LinkKind::BluetoothNet), Some(&both)).is_ok());
        // a finding on one link says nothing of another
        assert!(guard(Some(34), Some(LinkKind::Wifi), Some(&both)).is_err());
        assert!(guard(Some(34), Some(LinkKind::Hotspot), Some(&both)).is_err());
        // shared Wi-Fi: never, whatever is granted
        let all = Grant {
            opted_in: true,
            absent_links: vec![LinkKind::Wifi],
        };
        assert!(guard(Some(34), Some(LinkKind::Wifi), Some(&all)).is_err());
    }

    #[test]
    fn the_words_say_what_it_is() {
        assert!(warning(&Why::AndroidTooOld(29)).contains("API 29"));
        assert!(warning(&Why::AndroidTooOld(29)).contains("read everything"));
    }
}
