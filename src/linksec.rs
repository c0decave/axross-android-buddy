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

/// What "encrypted (TLS)" does and does not say (review net-3, the STLS
/// wording): protection against someone listening - not against someone
/// answering. Only "verified" says who answered.
pub const TLS_MEANS: &str = "Encrypted (TLS) protects against eavesdropping: what goes over it cannot be read on the way. It does not prove who answered - the adb server accepts any certificate the other end shows, so a device that answers at the address is encrypted to as well. Only \"verified\" (the phone's pinned companion key, or the identity check of a remembered phone) protects against an active attacker pretending to be the phone.";

/// The mark for an encrypted transport and where that rests (review net-5
/// R5-5): a transport the adb server made itself from its mDNS (its serial
/// is `adb-...._adb-tls-connect._tcp`) is TLS by the server's own doing; an
/// `ip:port` is called TLS because the address answered STLS - twice, once
/// before the server connected and once after - when this program asked
/// with a connection of its own, which is the peer's word, not the
/// transport's.
pub fn tls_mark(serial: &str) -> (&'static str, &'static str) {
    if guid_of_serial(serial).is_some() {
        (
            "encrypted (TLS)",
            "The adb server made this transport itself from the phone's Wireless debugging announcement.",
        )
    } else {
        (
            "TLS (answered STLS when asked)",
            "This address answered the TLS upgrade (STLS) twice to this program's own check, before and after the adb server connected. The adb server does not report whether its own connection is TLS, and that connection is a separate one: that is the peer's word, not a proof about the transport.",
        )
    }
}

/// The mark next to "encrypted": whether anything proved who answered.
pub fn verified_word(verified: bool) -> &'static str {
    if verified { "verified" } else { "not verified" }
}

/// The hover text of the "not encrypted" mark.
pub const PLAIN_HOVER: &str = "This connection is not encrypted: anyone on the network path can read what goes over it (files, messages, typed text, the screen, an unlock PIN) and can change it or pretend to be the phone. Use Wireless debugging (pairing) or a cable for anything private.";

/// The title of the card shown in place of a tab that carries private data
/// over a plaintext connection.
pub const PLAIN_TITLE: &str = "This phone's connection is not encrypted";

/// The title of the card shown in place of a tab over an encrypted
/// connection nothing has shown to be the phone (review net-2 R4.5).
pub const UNVERIFIED_TITLE: &str = "Is this your phone?";

/// The words of that card. `server_named`: the adb server made the
/// transport itself from the phone's Wireless debugging announcement - then
/// the server's own connection is TLS. Otherwise (a typed `ip:port`) the
/// only sign is the answer to this program's own probe, a connection the
/// adb server did not make: nothing observed shows the server's connection
/// is encrypted, and the card does not say so (review net-6 R6-4).
pub fn unverified_card_text(what: &str, server_named: bool) -> String {
    if server_named {
        format!(
            "{what} would go to whatever answered at this address. The connection is encrypted, but the adb server accepts any certificate the other end shows, so \"encrypted\" means encrypted to whoever answered - on a network with strangers that can be another device, not your phone. This program has not checked it: a known phone's identity check, or the companion's pinned key, would have. Pair the companion's key, or use a cable; going on without is possible, and then it is not verified."
        )
    } else {
        format!(
            "{what} would go to whatever answered at this address. This address answered the TLS request (STLS) when this program asked it, over a connection of its own - but the adb server made its connection separately, and nothing this program can observe shows that one is encrypted; a device that wants to be taken for the phone can answer the two differently. So it is not known to be encrypted, and not known to be your phone. Next: pair the companion's key (the Companion tab), or connect through the phone's Wireless debugging entry (pair it by QR code or pairing code in the Wi-Fi window: the adb server then makes the encrypted connection itself), or use a cable. Going on without is possible, and then it is neither verified nor confirmed encrypted."
        )
    }
}

/// What the connection says it is: the answer of the thing in doubt. The
/// serial is public (the phone announces it on the network and the adb
/// server puts it in the transport's name), so neither it nor a part of it
/// is a proof, and no check is built on it (review net-5 R5-3).
pub fn claim_text(model: &str, serial: &str) -> String {
    format!(
        "What it says about itself: a {model}, serial {serial}. That is its own word, and the serial is not secret (the phone announces it on the network): it proves nothing either way."
    )
}

/// The proof that exists, in words: the companion's pinned key, compared
/// on both screens. `pinned` is the fingerprint of the key pinned for this
/// phone, if one is; without one this is a first contact with no verified
/// key of the phone, and the card says so.
pub fn proof_text(pinned: Option<&str>) -> String {
    match pinned {
        Some(fp) => format!(
            "A companion key is pinned for this phone (fingerprint {fp}). It has not proved itself on this connection yet: it does when the companion connects (Companion tab), and this question goes away. If it cannot (the companion is not running), pair again."
        ),
        None => "No key of this phone is known to this program: this is a first contact. The proof is to pair the companion's key - this program and the phone each show the same short number, you compare them, and it is pinned from then on. (A phone paired in this program with the Wireless debugging pairing code, or one that a cable brought here, is checked by what was kept then.)".to_owned(),
    }
}

/// The words of the plaintext card.
pub fn plain_card_text(what: &str) -> String {
    format!(
        "{what} would go over a connection that is not encrypted (adb tcpip, or an address nothing shows to be wireless debugging). Anyone on this network can read all of it - the screen, typed text and PINs, messages, files, backups - and can change it or answer as the phone. A cable or Wireless debugging (pairing) is safe from that."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How an `ip:port` is judged: plaintext unless something proves TLS; a
    /// cable is a cable; the connect service's name is TLS.
    #[test]
    fn nothing_the_peer_says_is_a_check() {
        let t = claim_text("Pixel 7", "R58M12345");
        assert!(t.contains("proves nothing"));
        // (no hint of an answer to type: the old "ends in" is gone)
        assert!(!t.contains("ends in"));
        assert!(proof_text(None).contains("first contact"));
        assert!(proof_text(Some("ab12cd34ef56")).contains("ab12cd34ef56"));
    }

    #[test]
    fn the_type_of_a_transport() {
        assert_eq!(classify("R58M12345", false, false), Security::Usb);
        assert_eq!(classify("emulator-5554", false, false), Security::Usb);
        // a USB serial with a colon in it is no address
        assert_eq!(classify("abc:def", false, false), Security::Usb);
        let by_name = "adb-R58M12345-AbCdEf._adb-tls-connect._tcp";
        assert_eq!(classify(by_name, false, false), Security::Encrypted);
        // (a trailing dot some platform-tools builds add)
        assert_eq!(
            classify(&format!("{by_name}."), false, false),
            Security::Encrypted
        );
        // an address nothing proves: plaintext - the safe reading
        assert_eq!(
            classify("192.168.1.50:5555", false, false),
            Security::Plaintext
        );
        assert_eq!(
            classify("[fe80::1]:5555", false, false),
            Security::Plaintext
        );
        // announced as a TLS connect service: TLS
        assert_eq!(
            classify("192.168.1.50:37123", false, true),
            Security::Encrypted
        );
        // adb tcpip is plaintext whatever else is said
        assert_eq!(
            classify("192.168.1.50:5555", true, true),
            Security::Plaintext
        );
        assert!(
            Security::Plaintext.plain() && !Security::Encrypted.plain() && !Security::Usb.plain()
        );
    }

    #[test]
    fn the_words_say_what_to_do() {
        assert!(PLAIN_HOVER.contains("not encrypted"));
        let t = plain_card_text("Files");
        assert!(t.starts_with("Files would go over") && t.contains("cable"));
    }
}
