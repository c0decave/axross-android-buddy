//! What a connection is made of, as to who can read and forge it (review
//! net-1 N3, N4, net-7 R7-1).
//!
//! Policy (net-7): the host adb never insists on TLS and reports no TLS
//! state, for a typed `ip:port` and for a server-named transport alike (a
//! device on the LAN can announce a name and answer plain adb). So buddy
//! never calls an adb transport "encrypted". The only thing it calls
//! "encrypted and verified" is its own companion secure channel after the
//! comparison of the short number. For adb it says what is known and names
//! the next step: use the companion channel for private data.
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
    /// An adb connection announced as (or answering like) Wireless
    /// debugging. Encryption is NOT confirmed: the adb server reports no
    /// TLS state. The phone is not proven either.
    Wireless,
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
            Security::Wireless => "adb connection, encryption not confirmed",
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
        Security::Wireless
    } else {
        Security::Plaintext
    }
}

/// What the Wireless debugging mark does and does not say (review net-7
/// R7-1): where the mark comes from, and that no adb signal proves TLS.
pub const TLS_MEANS: &str = "buddy cannot confirm that this adb connection is encrypted: the adb program on this computer does not insist on TLS and does not report whether it used it, so a device that answers at the address (or announces the phone's name) can speak plain adb. It does not prove who answered either. For private data use the companion's secure channel (Companion tab: pair the key, compare the short number) - that is the only connection buddy calls encrypted and verified.";

/// The mark of a Wireless-debugging-like transport and where that rests
/// (review net-5 R5-5, net-7 R7-1): a transport the adb server made from
/// its mDNS (serial `adb-...._adb-tls-connect._tcp`) is named so by the
/// announcement - anyone on the network can announce a name; an `ip:port`
/// is marked because the address answered STLS twice to this program's own
/// probe - the peer's word about a connection of this program's, not about
/// the adb server's.
pub fn tls_mark(serial: &str) -> (&'static str, &'static str) {
    if guid_of_serial(serial).is_some() {
        (
            "adb, announced as Wireless debugging",
            "The adb server made this transport from a Wireless debugging announcement. Anyone on the network can make such an announcement, and the adb server does not report whether its connection is TLS.",
        )
    } else {
        (
            "adb, answered STLS when asked",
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

/// The title of the card shown in place of a tab over an adb connection
/// nothing has shown to be the phone, and nothing confirms as encrypted
/// (review net-2 R4.5, net-7 R7-1).
pub const UNVERIFIED_TITLE: &str = "Is this your phone? Not known to be encrypted";

/// The words of that card. `server_named`: the adb server made the
/// transport itself from a Wireless debugging announcement; otherwise it is
/// a typed `ip:port` that answered this program's own probe. Neither is
/// encrypted as far as buddy can tell: the adb server reports no TLS state
/// and never insists on it, so a device can announce the phone's name, or
/// answer the probe, and speak plain adb (review net-7 R7-1).
pub fn unverified_card_text(what: &str, server_named: bool) -> String {
    let basis = if server_named {
        "This transport was made from a Wireless debugging announcement - which any device on the network can make."
    } else {
        "This address answered the TLS request (STLS) when this program asked it, over a connection of its own - but the adb server made its connection separately, and a device that wants to be taken for the phone can answer the two differently."
    };
    format!(
        "{what} would go to whatever answered at this address. {basis} The adb connection is not confirmed to be encrypted (the adb server does not report it) and it is not known to be your phone. Next: pair the companion's key (the Companion tab) and use the companion's secure channel for private data - the only connection this program calls encrypted and verified; or use a cable. Going on over this adb connection is possible, and then it is neither verified nor confirmed encrypted."
    )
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

/// The mark of a page that runs over adb on a network connection (review
/// net-8 R8-5): consistent on every adb-only page, with or without the
/// companion's proof.
pub const OVER_ADB_MARK: &str = "Over adb (encryption not confirmed)";

/// The hover of that mark.
pub const OVER_ADB_HOVER: &str = "This page runs over the adb connection. The adb program does not report whether that connection is encrypted and does not insist on it, so buddy cannot confirm it - even when the companion has proved its key (that key secures the companion's own channel, not adb). The pages that go through the companion are marked as such.";

/// What the plaintext card offers first (review net-8 R8-2): the way to an
/// encrypted and verified connection that does not need the cable or Wi-Fi.
pub fn plain_pair_text() -> &'static str {
    "The way to an encrypted and verified connection here: pair the companion's key. Pairing is protected by a short number you compare on both screens, so it is safe on this link; afterwards the companion's channel (the live view, typed text, messages) is encrypted and verified."
}

/// The words of the plaintext card.
pub fn plain_card_text(what: &str) -> String {
    format!(
        "{what} would go over a connection that is not encrypted (adb tcpip, or an address nothing shows to be wireless debugging). Anyone on this network can read all of it - the screen, typed text and PINs, messages, files, backups - and can change it or answer as the phone. Next: pair the companion's key (the Companion tab) - its secure channel is the only encrypted and verified connection on this link; or use a cable, which needs no encryption; or put the phone on Wi-Fi and use Wireless debugging (designed to be encrypted; buddy cannot confirm it). Going on anyway sends all of it in the clear."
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
        // (review net-8 R8-1: a colon makes it a network transport - a host
        // name is no cable - and an unproven one is plaintext)
        assert_eq!(classify("abc:def", false, false), Security::Plaintext);
        assert_eq!(
            classify("phone.lan:5555", false, false),
            Security::Plaintext
        );
        assert_eq!(
            classify("[fe80::1%gone0]:5555", false, false),
            Security::Plaintext
        );
        let by_name = "adb-R58M12345-AbCdEf._adb-tls-connect._tcp";
        assert_eq!(classify(by_name, false, false), Security::Wireless);
        // (a trailing dot some platform-tools builds add)
        assert_eq!(
            classify(&format!("{by_name}."), false, false),
            Security::Wireless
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
            Security::Wireless
        );
        // adb tcpip is plaintext whatever else is said
        assert_eq!(
            classify("192.168.1.50:5555", true, true),
            Security::Plaintext
        );
        assert!(
            Security::Plaintext.plain() && !Security::Wireless.plain() && !Security::Usb.plain()
        );
    }

    #[test]
    fn the_words_say_what_to_do() {
        assert!(PLAIN_HOVER.contains("not encrypted"));
        let t = plain_card_text("Files");
        assert!(t.starts_with("Files would go over") && t.contains("cable"));
    }
}
