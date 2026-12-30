//! No dead ends, held mechanically (review net-3; the user's rule: every
//! failure state in connect, pair, TLS, the doctor, the gates, the key, the
//! companion, Fetch APK and the USB-only modes names a next step - a button
//! or an instruction - never just an error).
//!
//! How it is held:
//! - every message the window can show is a [`Msg`], whose steps are an
//!   exhaustive `match` (a new kind does not build without them) and which
//!   [`Msg::all`] must list (the index check below fails until it does);
//! - every enum that carries a failure in these areas has an exhaustive
//!   mapping to a `Msg` (`nextstep::*_msg`): a new variant does not build
//!   without one, and this test walks each variant's sample;
//! - the doctor's causes are enumerated ([`Cause::ALL`], an exhaustive
//!   `sample_facts`) and each yields a diagnosis with steps;
//! - every STATE a phone can be in on a screen (`PhoneState`, an
//!   enumeration of states, not of screens) has words and steps, and no
//!   window source words a phone's state itself: see
//!   `no_screen_words_a_phones_state_on_its_own`;
//! - the sources of the windows are scanned: no error line without a step
//!   (a `said(.., true)` or an `error_label` whose text has no "Next:").

use axross_android_buddy::doctor::{self, Cause, Step as DStep};
use axross_android_buddy::nextstep::{self, Act, Msg, Step};
use buddy_adb::AdbError;

fn real(steps: &[Step]) -> bool {
    !steps.is_empty()
        && steps.iter().all(|s| match s {
            Step::Say(t) => t.len() >= 20,
            Step::Do(a) => !a.label().is_empty(),
        })
}

#[test]
fn every_message_kind_is_listed_and_has_a_real_step() {
    let all = Msg::all();
    assert_eq!(all.len(), Msg::COUNT, "a kind is missing from Msg::all()");
    let mut seen = vec![0u8; Msg::COUNT];
    for m in &all {
        seen[m.index()] += 1;
    }
    assert!(seen.iter().all(|n| *n == 1), "{seen:?}");
    for m in all {
        assert!(real(&m.steps()), "{m:?} has no real next step");
        assert!(!m.text().is_empty(), "{m:?}");
    }
}

#[test]
fn every_doctor_cause_is_reached_and_has_steps() {
    for c in Cause::ALL {
        let f = doctor::sample_facts(c);
        let d = doctor::diagnose(&f);
        assert_eq!(d.cause, c, "the sample for {c:?} gave {:?}", d.cause);
        assert!(!d.steps.is_empty(), "{c:?}");
        assert!(
            d.steps.iter().all(|s| match s {
                DStep::Say(t) => t.len() >= 20,
                DStep::Do { label, hint, .. } => !label.is_empty() && !hint.is_empty(),
            }),
            "{c:?}: {d:?}"
        );
        assert!(d.headline.len() > 10 && d.why.len() > 20, "{c:?}");
    }
}

#[test]
fn every_gate_state_asks_with_a_way_out() {
    use axross_android_buddy::ui::wifi::Gate;
    assert_eq!(nextstep::gate_msg(Gate::Open), None);
    for g in [Gate::Plain, Gate::Unverified] {
        let m = nextstep::gate_msg(g).expect("a card");
        assert!(real(&m.steps()), "{g:?}");
    }
    // (the card itself carries the buttons: Continue / Yes, this is my phone)
}

#[test]
fn every_companion_session_error_has_steps() {
    use buddy_companion::Error;
    let errors = [
        Error::Adb(AdbError::Timeout),
        Error::Remote {
            code: "internal".into(),
            message: String::new(),
            data: serde_json::Value::Null,
        },
        Error::Remote {
            code: "denied".into(),
            message:
                "this phone is paired with a computer's key: only its sealed channel is served"
                    .into(),
            data: serde_json::Value::Null,
        },
        Error::Impostor,
        Error::UnknownToken,
        Error::NotAuthenticated("it does not know this program's key".into()),
        Error::NotAuthenticated("it does not offer the exchange".into()),
        Error::Closed("x".into()),
        Error::Timeout,
        Error::Protocol("x".into()),
        Error::NotWritten("x".into()),
    ];
    for e in errors {
        let m = nextstep::companion_error_msg(&e);
        assert!(real(&m.steps()), "{e:?}");
        // (and the error's own words name the way where they are about the key)
        if matches!(
            m,
            Msg::PhoneForgotKey | Msg::PhoneHoldsKey | Msg::NotAuthenticated(_)
        ) {
            assert!(e.to_string().contains("Next:"), "{e}");
        }
    }
}

#[test]
fn the_pairing_refusals_have_steps() {
    for code in [
        Some("denied"),
        Some("busy"),
        Some("bad_commit"),
        Some("other"),
        None,
    ] {
        assert!(real(&nextstep::pair_refusal(code, "x").steps()), "{code:?}");
    }
}

#[test]
fn every_key_file_failure_says_what_to_do() {
    use axross_android_buddy::companion_key::{Kind, failure_text};
    for k in [Kind::Unreadable, Kind::Corrupt, Kind::NotWritable] {
        let t = failure_text("x", k);
        assert!(
            t.contains("try again") || t.contains("Free space"),
            "{k:?}: {t}"
        );
        assert!(real(&nextstep::key_msg("x", k).steps()));
    }
}

/// Every failure of Fetch APK is a message of the one catalog, with a real
/// step (the list is checked for completeness in tests/fetch_play.rs).
#[test]
fn every_fetch_failure_is_a_message_with_steps() {
    use axross_android_buddy::fetchapk::Failure;
    for f in [
        Failure::ToolMissing,
        Failure::NotSignedIn,
        Failure::Network("the connection was closed".into()),
        Failure::TimedOut(1800),
        Failure::Cancelled,
    ] {
        let m = f.msg();
        assert!(matches!(m, Msg::Play { .. }), "{f:?}");
        assert!(real(&m.steps()) && m.has_next(), "{f:?}");
        assert!(m.with_next().contains("Next:"), "{f:?}");
    }
    assert!(Msg::ProfileNotRead("timed out".into()).has_next());
}

#[test]
fn every_connect_error_of_the_server_has_steps() {
    use buddy_adb::wifi::ConnectError;
    for e in [
        ConnectError::Unreachable("x".into()),
        ConnectError::NotPaired("x".into()),
        ConnectError::Failed("x".into()),
        ConnectError::Adb(AdbError::Timeout),
    ] {
        assert!(real(&nextstep::connect_error_msg(&e).steps()), "{e:?}");
    }
}

#[test]
fn the_server_start_outcomes_have_steps() {
    use axross_android_buddy::adbstart::Outcome;
    for o in [
        Outcome::Running(1),
        Outcome::Busy,
        Outcome::Disabled,
        Outcome::NotFound,
        Outcome::Started(1),
        Outcome::Failed("x".into()),
        Outcome::Cancelled,
    ] {
        assert!(real(&nextstep::server_outcome(&o).steps()), "{o:?}");
    }
}

#[test]
fn the_usb_only_modes_say_a_cable_is_needed() {
    for s in [
        "192.168.1.5:5555",
        "adb-R58M12345-AbCdEf._adb-tls-connect._tcp",
    ] {
        let w = axross_android_buddy::netlink::usb_only(s, "flashing").expect("a network phone");
        assert!(w.contains("cable"), "{w}");
        assert!(w.contains("first"), "an instruction: {w}");
    }
    assert!(axross_android_buddy::netlink::usb_only("R58M12345", "flashing").is_none());
    assert!(real(&Msg::UsbOnly("x".into()).steps()));
}

#[test]
fn a_plaintext_refusal_names_the_next_step() {
    use axross_android_buddy::netlink::detect::LinkKind;
    use axross_android_buddy::tlsplan::{self, Grant};
    for (sdk, link) in [
        (Some(34), LinkKind::Wifi),
        (Some(34), LinkKind::BluetoothNet),
        (Some(34), LinkKind::Hotspot),
        (None, LinkKind::Wifi),
    ] {
        let e = tlsplan::guard(sdk, Some(link), None).unwrap_err();
        let steps = nextstep::classify_connect(&e).steps();
        assert!(real(&steps), "{e}");
        assert!(
            e.contains("Wireless debugging") || e.contains("cable"),
            "the words name the way: {e}"
        );
    }
    // the worker's second lock
    let p = tlsplan::plan(Some(34), LinkKind::Wifi, false);
    assert!(
        tlsplan::refusal(&p, true)
            .unwrap()
            .contains("Wireless debugging")
    );
    let p = tlsplan::plan(Some(29), LinkKind::Wifi, false);
    assert!(tlsplan::refusal(&p, false).unwrap().contains("opt-in"));
    let _ = Grant::default();
}

// --- the sources: no bare error line -------------------------------------------------------

/// The text of every call of `name(` in `src` (balanced parentheses).
fn calls(src: &str, name: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(i) = src[from..].find(name) {
        let a = from + i;
        let open = a + name.len();
        from = open;
        // not a definition, not part of a longer name
        let before = src[..a].chars().next_back();
        if before.is_some_and(|c| c.is_alphanumeric() || c == '_') && !src[..a].ends_with("::") {
            continue;
        }
        if src[..a].trim_end().ends_with("fn") {
            continue;
        }
        let mut depth = 1;
        let mut j = open;
        let b = src.as_bytes();
        let mut in_str = false;
        while j < b.len() && depth > 0 {
            match b[j] {
                b'\\' if in_str => j += 1,
                b'"' => in_str = !in_str,
                b'(' if !in_str => depth += 1,
                b')' if !in_str => depth -= 1,
                _ => {}
            }
            j += 1;
        }
        let line = src[..a].matches('\n').count() + 1;
        out.push((line, src[a..j].to_owned()));
    }
    out
}

fn read(p: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(p)).unwrap()
}

const WINDOWS: &[&str] = &[
    "src/ui/wifi.rs",
    "src/ui/netlink.rs",
    "src/ui/doctor.rs",
    "src/ui/plainway.rs",
    "src/ui/companion_tab.rs",
    "src/ui/companion_update.rs",
    "src/ui/fetch.rs",
];

#[test]
fn no_error_line_is_bare() {
    let mut bad = Vec::new();
    for f in WINDOWS {
        let src = read(f);
        // an error said without steps: `said(.., true)` is not how a failure is said
        for (line, c) in calls(&src, "said(") {
            let t: String = c.split_whitespace().collect();
            if t.ends_with(",true)") || t.ends_with(",true,)") {
                bad.push(format!("{f}:{line}: {t}"));
            }
        }
        // an error label: with its step in the same text ("Next: ..."), or the
        // status/notes line that is drawn with its Msg's steps beneath
        for (line, c) in calls(&src, "error_label(") {
            let t: String = c.split_whitespace().collect();
            let drawn_with_steps = t == "error_label(ui,t)" || t == "super::error_label(ui,t)";
            if !c.contains("Next:") && !drawn_with_steps {
                bad.push(format!("{f}:{line}: {t}"));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "error lines without a next step (say it in the text, or make it a nextstep::Msg):\n{}",
        bad.join("\n")
    );
}

#[test]
fn the_lines_drawn_with_their_steps_really_are() {
    // the Wi-Fi window's status line and the companion tab's note are the two
    // places an error is drawn from a variable: each is followed by its
    // message's steps
    let w = read("src/ui/wifi.rs");
    let i = w.find("super::error_label(ui, t);").unwrap();
    assert!(
        w[i..i + 400].contains("draw_steps("),
        "the status line draws steps"
    );
    let c = read("src/ui/companion_tab.rs");
    let i = c.find("error_label(ui, t);").unwrap();
    let rest = &c[i..];
    assert!(
        rest.contains("draw_steps(") && rest.contains("pair_msg"),
        "the note is followed by the pairing's steps"
    );
}

#[test]
fn a_note_set_as_an_error_has_its_steps_beside_it() {
    // companion_tab: every `note = Some((.., true))` is next to the
    // `last_error` (whose steps the tab draws) or the `pair_msg`
    let src = read("src/ui/companion_tab.rs");
    let lines: Vec<&str> = src.lines().collect();
    for (n, l) in lines.iter().enumerate() {
        if l.contains("self.note = Some((") || l.contains("note = Some((t, true))") {
            let window = lines[n.saturating_sub(8)..(n + 8).min(lines.len())].join("\n");
            let err = window.contains("true))") || window.contains(", true,");
            if err {
                assert!(
                    window.contains("last_error") || window.contains("pair_msg"),
                    "line {}: an error note without steps:\n{window}",
                    n + 1
                );
            }
        }
    }
    let _ = Act::Doctor;
}

/// Net-4 (R4-4, R4-6): the states a phone can be in are ONE enumeration,
/// not a list of screens: each not-usable state has words, steps, and the
/// words that say what is waited for.
#[test]
fn every_phone_state_has_words_and_real_steps() {
    use axross_android_buddy::nextstep::PhoneState;
    let all = PhoneState::samples();
    assert!(all.contains(&PhoneState::Ready));
    for st in &all {
        match st.msg() {
            None => assert_eq!(*st, PhoneState::Ready),
            Some(m) => {
                assert!(real(&m.steps()), "{st:?}: {m:?}");
                assert!(m.text().len() > 15, "{st:?}");
            }
        }
    }
    // every kind of state is among the samples (the enumeration is
    // exhaustive at compile time: PhoneState::kind and PhoneKind::samples
    // are matches without a wildcard)
    for k in nextstep::PhoneKind::ALL {
        assert!(all.iter().any(|s| s.kind() == k), "no sample of {k:?}");
    }
    for st in &all {
        assert!(!st.short().is_empty(), "{st:?}");
        assert!(st.msg().is_some() || *st == PhoneState::Ready);
    }
    for r in nextstep::RowState::samples() {
        assert!(r.words().len() > 5, "{r:?}");
    }
    // the gate's wait says where the answer is given
    let w = PhoneState::WaitingForAnswer.msg().unwrap();
    assert!(w.steps().contains(&Step::Do(Act::OpenPhonePage)));
    assert!(
        w.steps()
            .iter()
            .any(|s| matches!(s, Step::Say(t) if t.contains("answer"))),
        "{w:?}"
    );
    // a lost network phone: the way back, as a button and in words
    let g = PhoneState::Gone { wireless: true }.msg().unwrap();
    assert!(g.steps().contains(&Step::Do(Act::KnownPhones)));
    assert!(g.steps().contains(&Step::Do(Act::Doctor)));
    assert!(
        g.steps()
            .iter()
            .any(|s| matches!(s, Step::Say(t) if t.contains("Wireless debugging"))),
        "{g:?}"
    );
    // a phone listed but unusable (unauthorized, offline)
    let u = PhoneState::Unusable("unauthorized".into()).msg().unwrap();
    assert!(u.text().contains("unauthorized"));
    assert!(u.steps().contains(&Step::Do(Act::Doctor)));
}

/// No window words a phone's state on its own: a phrase of the state
/// ("not ready", "is disconnected", "The phone is offline") in the windows'
/// sources must come from `nextstep` (the one place that has its steps).
#[test]
fn no_screen_words_a_phones_state_on_its_own() {
    let mut bad = Vec::new();
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/ui");
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.extension().is_none_or(|x| x != "rs") {
            continue;
        }
        let text = std::fs::read_to_string(&p).unwrap();
        for (n, l) in text.lines().enumerate() {
            let t = l.trim_start();
            if t.starts_with("//") {
                continue;
            }
            // a string literal that names a state: "...not ready..." or
            // "The phone is disconnected" in code
            if l.contains('"')
                && [
                    "not ready",
                    "is disconnected",
                    "is not ready",
                    "\"disconnected\"",
                    "lost - reconnecting",
                    "not seen on the network",
                    "listed: ",
                ]
                .iter()
                .any(|w| l.contains(w))
            {
                bad.push(format!("{}:{}: {}", p.display(), n + 1, t));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "a phone's state is worded in nextstep::PhoneState (with its steps), not on a screen:\n{}",
        bad.join("\n")
    );
}

/// Every surface that shows a phone's state reads it from the tag's
/// `PhoneState` (the several-phones view, the Files pane's other phone, the
/// banner of the phone's page): the call is there in each source.
#[test]
fn every_surface_that_shows_a_phone_state_uses_the_catalog() {
    for (f, needle) in [
        ("src/ui/multi.rs", "why_not_ready"),
        ("src/ui/files.rs", "state.msg()"),
        ("src/ui/mod.rs", "state_banner"),
        ("src/ui/mod.rs", "PhoneState::WaitingForAnswer"),
    ] {
        assert!(read(f).contains(needle), "{f} does not use {needle}");
    }
}

/// Every state of the encrypted connection is a message of the one catalog
/// ([`Msg::Relay`]) with a real next step, except where it is on.
#[test]
fn every_state_of_the_encrypted_connection_says_what_to_do() {
    use axross_android_buddy::relaysup::Snapshot;
    use axross_android_buddy::ui::relay::{State, words};
    use buddy_companion::relay::end::{Auto, EndReason};
    use buddy_companion::relay::supervisor::{Blocked, Stage};
    let mut stages = vec![
        Stage::Idle,
        Stage::Starting,
        Stage::Up,
        Stage::Waiting {
            why: "the network is gone".into(),
            at: std::time::Instant::now(),
        },
    ];
    stages.extend(
        [
            Blocked::NotInstalled,
            Blocked::Untrusted,
            Blocked::NotPaired,
            Blocked::SwitchOff,
            Blocked::NeedsUpdate,
            Blocked::NotificationsOff,
            Blocked::NotSecure,
            Blocked::NoAdbPort,
            Blocked::OtherPhone,
            Blocked::ServerRefused("refused".into()),
        ]
        .map(Stage::Blocked),
    );
    stages.extend([Auto::Allowed, Auto::WordUnread, Auto::FgsExhausted].map(Stage::Held));
    stages.extend(EndReason::ALL.map(|r| Stage::Held(Auto::Held(r))));
    let mut all = vec![words(false, None), words(true, None)];
    for stage in stages {
        for (wanted, asked) in [(true, true), (true, false), (false, true)] {
            all.push(words(
                true,
                Some(&Snapshot {
                    stage: stage.clone(),
                    wanted,
                    asked,
                    held: None,
                    relay_serial: None,
                    carrier: Some("192.168.1.5:5555".into()),
                    ups: 0,
                    kbit_s: None,
                    interference: None,
                }),
            ));
        }
    }
    for w in all {
        assert!(matches!(w.msg, Msg::Relay { .. }));
        assert!(w.why().len() > 8, "{w:?}");
        if w.state == State::On {
            assert!(w.msg.steps().is_empty(), "{w:?}");
        } else {
            assert!(real(&w.msg.steps()) && w.msg.has_next(), "{w:?}");
        }
    }
    for m in [Msg::RelayCarrier, Msg::RelayDown] {
        assert!(real(&m.steps()), "{m:?}");
    }
}
