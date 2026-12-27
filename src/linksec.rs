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

/// The words of that card.
pub fn unverified_card_text(what: &str) -> String {
    format!(
        "{what} would go to whatever answered at this address. The connection is encrypted, but the adb server accepts any certificate the other end shows, so \"encrypted\" means encrypted to whoever answered - on a network with strangers that can be another device, not your phone. This program has not checked it (a known phone's identity check, or the companion's pinned key, would have). If you set this connection up yourself just now, on your own network, say so; otherwise connect by cable, or pair the companion's key on a connection you trust."
    )
}

/// The last four characters of a serial (what the phone's own screen shows
/// as the end of its serial number).
pub fn serial_tail(serial: &str) -> String {
    let c: Vec<char> = serial.trim().chars().collect();
    c[c.len().saturating_sub(4)..].iter().collect()
}

/// Whether what the user typed from the phone's own screen is the end of
/// the serial the connection reported (case and spaces do not matter; four
/// characters at least, so one letter does not pass).
pub fn tail_matches(reported: &str, typed: &str) -> bool {
    let t: String = typed.chars().filter(|c| !c.is_whitespace()).collect();
    let r = reported.trim();
    t.chars().count() >= 4.min(r.chars().count())
        && !t.is_empty()
        && r.to_ascii_lowercase().ends_with(&t.to_ascii_lowercase())
}

/// The part of the card that states what the connection claims to be, and
/// asks to compare it with the phone in the user's hand.
pub fn claim_text(model: &str, serial: &str) -> String {
    format!(
        "This connection says it is a {model} whose serial number ends in {}. Take the phone you mean in your hand: Settings, About phone shows its model and serial number. Type the last four characters of the serial from the phone's own screen below - it must match. That tells a different device from yours; it does not stop someone relaying the connection to your phone, only the companion's pinned key does.",
        serial_tail(serial)
    )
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
    fn the_serials_end_is_compared_with_the_phones_own_screen() {
        assert_eq!(serial_tail("R58M12345"), "2345");
        assert_eq!(serial_tail("ab"), "ab");
        assert!(tail_matches("R58M12345", "2345"));
        assert!(tail_matches("R58M12345", " 23 45 "));
        assert!(tail_matches("r58m1abcd", "ABCD"));
        assert!(!tail_matches("R58M12345", "2346"));
        assert!(!tail_matches("R58M12345", "5"));
        assert!(!tail_matches("R58M12345", ""));
        assert!(!tail_matches("R58M12345", "R58M"));
        assert!(tail_matches("abc", "abc"));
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
