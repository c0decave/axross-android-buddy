//! Review 0.2.0: the AT hard limit against control characters (security
//! M1), what the journal and a masked export keep of secrets and numbers
//! (security L1, privacy L3), and a text-mode message's body (privacy L2).

use buddy_modem::frame::{AtSession, Options, check_command};
use buddy_modem::link::MemLink;
use buddy_modem::mask::{self, private_line};
use buddy_modem::risk::{classify_command, not_offered};

/// The reviewer's repro, asserting the fixed behaviour: every line is
/// refused - by check_command, and by not_offered on its own too (the
/// catalog and vendor presets ask not_offered).
#[test]
fn control_characters_do_not_pass_the_hard_limit() {
    let cases = [
        "AT+GOOGSETN\x01V=\"0\",\"00\"",
        "AT+GOOGSETNX\x08V=\"0\",\"00\"",
        "AT+GOOGSETN\x7fV=\"0\",\"00\"",
        "AT+EGM\x02R=1,7,\"356938035643809\"",
        "AT^PHYNU\x03M=IMEI,356938035643809",
        "AT+GOOGSETFT\x04M=1",
        "AT+GOOGSETFTX\x08M=1",
        "AT+EGMRX\x7f=1,7,\"356938035643809\"",
    ];
    for c in cases {
        assert!(check_command(c).is_some(), "check_command let {c:?} pass");
        assert!(not_offered(c).is_some(), "not_offered let {c:?} pass");
    }
    // the plain forms are refused as before
    assert!(not_offered("AT+GOOGSETNV=\"0\",\"00\"").is_some());
    assert!(not_offered("AT+EGMR=1,7,\"356938035643809\"").is_some());
    // every control character, DEL too, is refused by check_command
    for b in (0u8..0x20).chain([0x7f]) {
        let c = format!("AT+CSQ{}", b as char);
        assert!(check_command(&c).is_some(), "byte {b:#x}");
    }
    // what is printable still runs
    assert!(check_command("AT+CSQ").is_none());
    assert!(check_command("AT+CUSD=1,\"*100#\"").is_none());
    assert!(not_offered("AT+CSQ").is_none());
    assert!(not_offered("AT+EGMR=0,7").is_none());
}

/// Changing the line-editing characters is not offered (the next line
/// could hide a command by them).
#[test]
fn the_editing_characters_are_not_changed() {
    for c in [
        "ATS3=13",
        "ATS4=10",
        "ATS5=8",
        "ats5=127",
        "ATS005=8",
        "ATE0S5=8",
        "AT S 3 = 0",
        "AT+CSQ;S5=1",
    ] {
        assert!(not_offered(c).is_some(), "{c}");
    }
    for c in ["ATS0=0", "ATS5?", "ATS5=?", "ATS7=60", "ATS35=1"] {
        assert!(not_offered(c).is_none(), "{c}");
    }
}

/// The reviewer's L1 repro, asserting the fix: a SIM PIN, PUK or facility
/// password never reaches the journal (`private_line`) in clear.
#[test]
fn a_sim_pin_does_not_go_to_the_journal_in_clear() {
    for (cmd, secrets) in [
        ("AT+CPIN=\"4711\"", &["4711"][..]),
        ("AT+CPIN=\"12345678\",\"4711\"", &["12345678", "4711"][..]),
        ("AT+CPIN2=\"0000\"", &["0000"][..]),
        ("AT^CPIN=\"8642\"", &["8642"][..]),
        ("AT+CPWD=\"SC\",\"4711\",\"0815\"", &["4711", "0815"][..]),
        ("AT+CLCK=\"SC\",0,\"4711\"", &["4711"][..]),
        ("at+cpin=4711", &["4711"][..]),
        ("AT+CSQ;+CPIN=\"9753\"", &["9753"][..]),
    ] {
        assert!(
            classify_command(cmd, "").journaled() || cmd.contains("CSQ"),
            "{cmd}"
        );
        let j = private_line(cmd);
        for s in secrets {
            assert!(!j.contains(s), "{cmd}: {j}");
        }
    }
    // the facility stays readable, the command too
    assert_eq!(
        private_line("AT+CLCK=\"SC\",0,\"4711\""),
        "AT+CLCK=\"SC\",0,\"••••\""
    );
    assert_eq!(
        private_line("AT+CPWD=\"SC\",\"4711\",\"0815\""),
        "AT+CPWD=\"SC\",\"••••\",\"••••\""
    );
    // read and test forms have nothing to hide
    assert_eq!(private_line("AT+CPIN?"), "AT+CPIN?");
    assert_eq!(private_line("AT+CLCK=?"), "AT+CLCK=?");
}

/// Privacy R7: a phonebook write's name and number, a spaced number.
#[test]
fn names_and_spaced_numbers_are_masked_in_the_journal() {
    let j = private_line("AT+CPBW=1,\"+15550009876\",145,\"Quentavius Canaryfeld\"");
    assert!(
        !j.contains("Quentavius") && !j.contains("Canaryfeld"),
        "{j}"
    );
    assert!(!j.contains("5550009"), "{j}");
    assert!(j.starts_with("AT+CPBW=1,\"+") && j.contains(",145,"), "{j}");
    for (c, gone) in [
        ("AT+CMGW=\"+1 555 000 9876\"", "555 000"),
        ("ATD+1 555 000 9876;", "555 000"),
        ("ATD(555) 000-9876;", "000-98"),
        ("the number is +1 555-000-9876", "555"),
        ("call 555-000-9876 now", "555-000"),
    ] {
        let j = private_line(c);
        assert!(!j.contains(gone), "{c}: {j}");
        assert!(j.contains("76"), "the last two digits stay: {c}: {j}");
    }
    // what is not a number stays
    for t in [
        "+CSQ: 18,99",
        "+COPS: 0,2,\"26201\",7",
        "AT+CUSD=1,\"*100#\"",
        "OK",
    ] {
        assert_eq!(private_line(t), t);
    }
    // PDU mode: AT+CMGS=<length> is not a person
    assert_eq!(private_line("AT+CMGS=17"), "AT+CMGS=17");
}

/// Privacy R3: a text-mode +CMT's body line is marked, between commands
/// and during one, and privacy mode and a masked export hide it.
#[test]
fn a_text_mode_message_body_is_hidden_by_privacy_mode() {
    let urc =
        b"\r\n+CMT: \"+15550009876\",,\"26/12/05,10:00:00+04\"\r\nCANARYcmtBody secret text\r\n";
    let mut s = AtSession::with_pending(MemLink::default(), urc.to_vec());
    let between = s.take_urcs();
    assert_eq!(between.len(), 2, "{between:?}");
    assert!(between[1].starts_with(mask::BODY_MARK), "{between:?}");
    assert!(between[1].ends_with("CANARYcmtBody secret text"));
    for l in &between {
        assert!(!private_line(l).contains("CANARY"), "{l}");
        assert!(!mask::line(l).contains("CANARY"), "{l}");
    }
    // during a command: beside its header, never an answer line
    let mut link = MemLink::default();
    link.incoming.push_back(urc.to_vec());
    link.incoming.push_back(b"\r\nOK\r\n".to_vec());
    let mut s = AtSession::new(link);
    let r = s.execute("AT", &Options::default(), &|| false);
    assert!(r.lines.is_empty(), "{:?}", r.lines);
    assert_eq!(r.urcs.len(), 2, "{:?}", r.urcs);
    assert!(r.urcs.iter().all(|l| !private_line(l).contains("CANARY")));
    // a body that reads "OK" is the body, not the final code
    let mut link = MemLink::default();
    link.incoming
        .push_back(b"\r\n+CMT: \"+1\",,\"t\"\r\nOK\r\n\r\nOK\r\n".to_vec());
    let mut s = AtSession::new(link);
    let r = s.execute("AT", &Options::default(), &|| false);
    assert_eq!(r.urcs.len(), 2, "{:?}", r.urcs);
    assert_eq!(r.terminal, "OK");
    // a PDU-mode status report has a body, a text-mode one has none
    let mut s = AtSession::with_pending(
        MemLink::default(),
        b"\r\n+CDS: 25\r\n0791448720003023060A81\r\n+CDS: 6,12,\"+1\",145,\"a\",\"b\",0\r\nRING\r\n".to_vec(),
    );
    let u = s.take_urcs();
    assert_eq!(u.len(), 4, "{u:?}");
    assert!(u[1].starts_with(mask::BODY_MARK));
    assert!(!u[3].starts_with(mask::BODY_MARK), "{u:?}");
}

// --- confirmation review M1: bit 7 (V.250 5.1 reads seven bits) ---

/// What a 7-bit modem reads of the bytes: the high bit dropped, C0
/// ignored, BS/DEL delete the character before.
fn as_the_modem_reads(line: &str) -> String {
    let mut out = String::new();
    for b in line.bytes() {
        let c = b & 0x7f;
        if c == 0x08 || c == 0x7f {
            out.pop();
        } else if c >= 0x20 {
            out.push(c as char);
        }
    }
    out
}

#[test]
fn high_bit_characters_do_not_pass_the_hard_limit() {
    for c in [
        "AT+GOOGSETN\u{88}V=\"0\",\"00\"",
        "AT+EG\u{88}MR=1,7,\"356938035643809\"",
        "AT^PHYNU\u{88}M=IMEI,356938035643809",
        "AT+GOOGSETFT\u{88}M=1",
        "ATE0\u{88}S5=81",
    ] {
        let seen = as_the_modem_reads(c);
        assert!(
            buddy_modem::frame::check_command(c).is_some(),
            "{c:?} passes check_command; a V.250 modem reads it as {seen:?}"
        );
        assert!(
            buddy_modem::risk::not_offered(c).is_some(),
            "{c:?} passes not_offered; a V.250 modem reads it as {seen:?}"
        );
    }
    // non-ASCII outside quotes, or one the modem reads as a quote's end
    for c in ["AT+CGMI\u{e9}", "AT+CPBW=1,\"x\u{a2};+GOOGSETNV\""] {
        assert!(buddy_modem::frame::check_command(c).is_some(), "{c:?}");
    }
    // a name with an accent in a quoted string is still a command
    assert_eq!(
        buddy_modem::frame::check_command("AT+CPBW=1,\"+15550001\",145,\"Ren\u{e9}\""),
        None
    );
}

#[test]
fn a_body_cannot_end_itself_or_start_a_command() {
    use buddy_modem::frame::check_body;
    // U+009A is 'B' and Ctrl-Z to the modem: the message would end there
    // and the rest be a command line, ended by U+008D ('B' and CR)
    assert!(check_body("hi\u{9a}AT+EGMR=1,7,\"356938035643809\";\u{8d}").is_some());
    assert!(check_body("a\rb").is_some());
    assert!(check_body("esc\u{9b}").is_some());
    assert!(check_body("plain text, Gr\u{fc}\u{df}e \u{1f600}").is_none());
}
