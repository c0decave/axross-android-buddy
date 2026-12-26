//! What a connection is made of, as to who can read and forge it (review
//! net-1 N3, N4).
//!
//! How the adb server tells them apart (it does not, in `host:devices-l`):
//! a phone the server connected through its mDNS is listed as
//! `adb-<serial>-<random>._adb-tls-connect._tcp` - wireless debugging, TLS;
//! a phone connected with `adb connect ip:port` is listed as `ip:port`
//! whether that port is wireless debugging's (TLS, upgraded inside the
//! transport, invisible in the list) or `adb tcpip`'s (plaintext, RSA key
//! authentication only). So the type of an `ip:port` transport is never
//! read from the list: it is TLS only when something proves it - the
//! server's mDNS announces that address as a `_adb-tls-connect` service
//! ([`crate::wifi::Reached::tls`]) - and plaintext otherwise. An unknown
//! type is plaintext: the safe reading.
//!
//! What TLS gives and does not give: the adb server encrypts, and the
//! phone checks this computer's certificate (pinned at pairing); the server
//! does not pin the phone's. So a TLS transport hides the traffic from a
//! listener and keeps a stranger from using the phone, but does not prove
//! to this computer that the other end is its phone (docs/PHONES.md).
//! Real authentication of either kind of network transport is the
//! companion's pinned key ([`buddy_companion::secure`]).

use buddy_adb::wifi::{guid_of_serial, is_wireless_serial};

/// How a transport's bytes travel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Security {
    /// A cable (or an emulator): nobody on a network reads it.
    Usb,
    /// Wireless debugging: TLS to the phone; the phone is not proven.
    Encrypted,
    /// `adb tcpip`, or an `ip:port` nothing proves to be TLS: readable and
    /// changeable by anyone on the path.
    Plaintext,
}

impl Security {
    pub fn plain(self) -> bool {
        self == Security::Plaintext
    }

    pub fn label(self) -> &'static str {
        match self {
            Security::Usb => "USB",
            Security::Encrypted => "encrypted (TLS)",
            Security::Plaintext => "not encrypted",
        }
    }
}

/// The transport `serial`'s type: `tcpip` when this run switched it with
/// `adb tcpip` (or the remembered phone is a tcpip one), `tls_proven` when
/// the server's mDNS announced its address as a connect service.
pub fn classify(serial: &str, tcpip: bool, tls_proven: bool) -> Security {
    if !is_wireless_serial(serial) {
        return Security::Usb;
    }
    if tcpip {
        return Security::Plaintext;
    }
    if guid_of_serial(serial).is_some() || tls_proven {
        Security::Encrypted
    } else {
        Security::Plaintext
    }
}

/// The hover text of the "not encrypted" mark.
pub const PLAIN_HOVER: &str = "This connection is not encrypted: anyone on the network path can read what goes over it (files, messages, typed text, the screen, an unlock PIN) and can change it or pretend to be the phone. Use Wireless debugging (pairing) or a cable for anything private.";

/// The title of the card shown in place of a tab that carries private data
/// over a plaintext connection.
pub const PLAIN_TITLE: &str = "This phone's connection is not encrypted";

/// The words of that card.
pub fn plain_card_text(what: &str) -> String {
    format!(
        "{what} would go over a connection that is not encrypted (adb tcpip, or an address nothing shows to be wireless debugging). Anyone on this network can read all of it - the screen, typed text and PINs, messages, files, backups - and can change it or answer as the phone. A cable or Wireless debugging (pairing) is safe from that."
    )
}
