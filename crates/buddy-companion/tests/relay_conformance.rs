//! The companion's relay vectors (`protocol/fixtures/relay.json`, mirrored
//! byte for byte from the companion's repository; docs/PROTOCOL.md section
//! 14) run against buddy's codec, stream machine and `relay.enable` reader:
//! every frame, every must-refuse case, every stateful script, every
//! `relay.enable` case and the end reasons. 100% or the build fails.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use buddy_companion::relay::codec::{self, First, Frame, RstCode};
use buddy_companion::relay::mux::{Effect, Mux, MuxConfig, Role};
use serde_json::Value;

fn fixture() -> Value {
    let p =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../protocol/fixtures/relay.json");
    let text = std::fs::read_to_string(&p)
        .unwrap_or_else(|e| panic!("the shared vector {} is missing: {e}", p.display()));
    serde_json::from_str(&text).expect("the shared vector is JSON")
}

fn unhex(s: &str) -> Vec<u8> {
    assert!(s.len().is_multiple_of(2), "odd hex");
    (0..s.len() / 2)
        .map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
        .collect()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[test]
fn every_frame_decodes_to_its_fields_and_encodes_back() {
    let doc = fixture();
    let frames = doc["frames"].as_array().unwrap();
    assert!(frames.len() >= 21, "the fixture shrank");
    for c in frames {
        let name = c["name"].as_str().unwrap();
        let raw = unhex(c["hex"].as_str().unwrap());
        let f = codec::decode(&raw).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(f.type_name(), c["type"].as_str().unwrap(), "{name}");
        assert_eq!(
            f.sid() as u64,
            c.get("sid").and_then(Value::as_u64).unwrap_or(0),
            "{name}"
        );
        match &f {
            Frame::Open { port, credit, .. } => {
                assert_eq!(*port as u64, c["port"].as_u64().unwrap(), "{name}");
                assert_eq!(*credit as u64, c["credit"].as_u64().unwrap(), "{name}");
            }
            Frame::Opened { first, credit, .. } => {
                assert_eq!(first.name(), c["first"].as_str().unwrap(), "{name}");
                assert_eq!(*credit as u64, c["credit"].as_u64().unwrap(), "{name}");
            }
            Frame::Data { data, .. } => {
                if let Some(h) = c.get("data").and_then(Value::as_str) {
                    assert_eq!(hex(data), h, "{name}");
                } else {
                    assert_eq!(data.len() as u64, c["data_len"].as_u64().unwrap(), "{name}");
                    assert_eq!(hex(&data[..4]), c["data_first"].as_str().unwrap(), "{name}");
                    assert_eq!(
                        hex(&data[data.len() - 4..]),
                        c["data_last"].as_str().unwrap(),
                        "{name}"
                    );
                }
            }
            Frame::Credit { n, .. } => {
                assert_eq!(*n as u64, c["credit"].as_u64().unwrap(), "{name}")
            }
            Frame::Fin { .. } => {}
            Frame::Rst { code, text, .. } => {
                assert_eq!(*code as u64, c["code"].as_u64().unwrap(), "{name}");
                assert_eq!(text, c["text"].as_str().unwrap(), "{name}");
            }
            Frame::Ping { token } | Frame::Pong { token } => {
                assert_eq!(
                    format!("{token:016x}"),
                    c["token"].as_str().unwrap(),
                    "{name}"
                );
            }
        }
        assert_eq!(
            hex(&codec::encode(&f)),
            hex(&raw),
            "{name}: encode(decode(x)) != x"
        );
    }
}

#[test]
fn every_must_refuse_case_is_refused() {
    let doc = fixture();
    let errors = doc["errors"].as_array().unwrap();
    assert!(errors.len() >= 44, "the fixture shrank");
    for c in errors {
        let name = c["name"].as_str().unwrap();
        let raw = unhex(c["hex"].as_str().unwrap());
        if let Ok(f) = codec::decode(&raw) {
            panic!("{name}: decodes as {f:?}, the fixture says {}", c["error"]);
        }
    }
}

#[test]
fn limits_are_the_fixtures() {
    let doc = fixture();
    let l = &doc["limits"];
    use buddy_companion::relay::mux as m;
    assert_eq!(l["frame_max"], codec::FRAME_MAX);
    assert_eq!(l["max_streams"], m::MAX_STREAMS);
    assert_eq!(l["window_min"], m::WINDOW_MIN);
    assert_eq!(l["window_max"], m::WINDOW_MAX);
    assert_eq!(l["window_default"], 262144);
    assert_eq!(l["silence_ms_min"], m::SILENCE_MIN.as_millis() as u64);
    assert_eq!(l["silence_ms_max"], m::SILENCE_MAX.as_millis() as u64);
    assert_eq!(l["force_ping_ms"], m::FORCE_PING.as_millis() as u64);
    assert_eq!(l["half_closed_ms"], m::HALF_CLOSED.as_millis() as u64);
    assert_eq!(l["rst_text_max"], codec::RST_TEXT_MAX);
    assert_eq!(l["frame_cost_min"], codec::COST_MIN);
    assert_eq!(l["open_credit_min"], codec::COST_MIN);
    assert_eq!(l["port_min"], codec::PORT_MIN);
    assert_eq!(l["sid_max"], u16::MAX);
    assert_eq!(l["ended_streams_max"], m::OPENS_MAX);
    assert_eq!(l["ended_streams_ms"], m::OPENS_WINDOW.as_millis() as u64);
    assert_eq!(l["ended_frames_max"], m::LATE_FRAMES_MAX);
    assert_eq!(l["credit_batch_divisor"], 4);
    assert_eq!(l["ping_misses"], 2);
    assert_eq!(l["relay_sessions_per_computer"], m::SESSIONS_PER_COMPUTER);
}

/// What adbd does, as the scripts say.
#[derive(Clone, Copy, PartialEq)]
enum Adbd {
    Ok,
    Stall,
    FailWrite,
    /// adbd resets while a write runs: the read beside it sees an end first.
    ResetInWrite,
    Refuse,
}

/// The phone's side of one session: the stream machine in the phone's role
/// and a model of adbd (the scripts' "adbd" steps), on virtual time.
struct PhoneRig {
    mux: Mux,
    now: Instant,
    adbd: Adbd,
    say: HashMap<u16, VecDeque<Vec<u8>>>,
    eof: Vec<u16>,
    sent_eof: Vec<u16>,
    writes: HashMap<u16, usize>,
}

impl PhoneRig {
    fn new(window: u32) -> PhoneRig {
        let now = Instant::now();
        PhoneRig {
            mux: Mux::new(
                MuxConfig::new(Role::Phone, window, Duration::from_secs(10)),
                now,
            ),
            now,
            adbd: Adbd::Ok,
            say: HashMap::new(),
            eof: Vec::new(),
            sent_eof: Vec::new(),
            writes: HashMap::new(),
        }
    }

    /// Everything that follows a frame or a step: the effects, what adbd
    /// has to say (as far as the credit allows), its end of file.
    fn settle(&mut self) {
        for _ in 0..100 {
            let effects = self.mux.take_effects();
            let mut again = !effects.is_empty();
            for e in effects {
                match e {
                    Effect::OpenRequest { sid, .. } => {
                        if self.adbd == Adbd::Refuse {
                            self.mux.rst(sid, RstCode::Refused, "refused", self.now);
                        } else {
                            assert!(self.mux.accept(sid, First::Auth, self.now));
                        }
                    }
                    Effect::Data { sid, data } => match self.adbd {
                        Adbd::Stall => {}
                        Adbd::FailWrite => {
                            self.mux.rst(sid, RstCode::Reset, "write failed", self.now)
                        }
                        Adbd::ResetInWrite => {
                            // (the worst order: the end is taken as a FIN to
                            // send before the write reports its error; the
                            // reset must still be what goes out)
                            let _ = self.mux.local_eof(sid, self.now);
                            self.mux.rst(sid, RstCode::Reset, "write failed", self.now)
                        }
                        _ => {
                            *self.writes.entry(sid).or_default() += data.len();
                            self.mux.wrote(sid, data.len(), self.now);
                        }
                    },
                    _ => {}
                }
            }
            let sids: Vec<u16> = self.say.keys().copied().collect();
            for sid in sids {
                while let Some(chunk) = self.say.get(&sid).and_then(|q| q.front()) {
                    if self.mux.send_window(sid) >= chunk.len() {
                        let c = self.say.get_mut(&sid).unwrap().pop_front().unwrap();
                        self.mux.send_data(sid, c, self.now).unwrap();
                        again = true;
                    } else {
                        break;
                    }
                }
            }
            for sid in self.eof.clone() {
                let drained = self.say.get(&sid).is_none_or(|q| q.is_empty());
                if drained && !self.sent_eof.contains(&sid) && self.mux.is_open(sid) {
                    self.mux.local_eof(sid, self.now).unwrap();
                    self.sent_eof.push(sid);
                    again = true;
                }
            }
            if !again {
                return;
            }
        }
        panic!("settle does not settle");
    }
}

fn same(want: &Value, got: &Frame) -> Result<(), String> {
    let t = want["type"].as_str().unwrap();
    if t != got.type_name() {
        return Err(format!("wanted {t}, the phone sent {got:?}"));
    }
    if let Some(s) = want.get("sid").and_then(Value::as_u64)
        && s != got.sid() as u64
    {
        return Err(format!("sid {s} wanted, got {got:?}"));
    }
    let bad = |what: &str| Err(format!("{what} differs: wanted {want}, got {got:?}"));
    match got {
        Frame::Opened { first, credit, .. } => {
            if want.get("first").is_some_and(|f| f != first.name()) {
                return bad("first");
            }
            if want
                .get("credit")
                .is_some_and(|c| c.as_u64() != Some(*credit as u64))
            {
                return bad("credit");
            }
        }
        Frame::Rst { code, .. } => {
            if want
                .get("code")
                .is_some_and(|c| c.as_u64() != Some(*code as u64))
            {
                return bad("code");
            }
        }
        Frame::Data { data, .. } => {
            if want
                .get("len")
                .is_some_and(|l| l.as_u64() != Some(data.len() as u64))
            {
                return bad("len");
            }
            for (i, b) in data.iter().enumerate() {
                assert_eq!(*b, i as u8, "adbd's bytes are 0,1,2...");
            }
        }
        Frame::Credit { n, .. } => {
            if want
                .get("credit")
                .is_some_and(|c| c.as_u64() != Some(*n as u64))
            {
                return bad("credit");
            }
        }
        Frame::Ping { token } | Frame::Pong { token }
            if want
                .get("token")
                .is_some_and(|t| t.as_str() != Some(&format!("{token:016x}"))) =>
        {
            return bad("token");
        }
        _ => {}
    }
    Ok(())
}

fn run_script(script: &Value) -> Result<(), String> {
    let cfg = script.get("config");
    let window = cfg
        .and_then(|c| c.get("window"))
        .and_then(Value::as_u64)
        .unwrap_or(16384) as u32;
    let mut r = PhoneRig::new(window);
    for (i, step) in script["steps"].as_array().unwrap().iter().enumerate() {
        let at = |m: String| format!("step {i}: {m}");
        if let Some(h) = step.get("in").and_then(Value::as_str) {
            let raw = unhex(h);
            let n = step.get("repeat").and_then(Value::as_u64).unwrap_or(1);
            let want_err = step.get("expect").and_then(Value::as_str) == Some("protocol_error");
            for k in 0..n {
                let last = k + 1 == n;
                let res = codec::decode(&raw)
                    .map_err(|e| e.to_string())
                    .and_then(|f| r.mux.handle(f, r.now).map_err(|e| e.to_string()));
                match res {
                    Err(why) if want_err && last => {
                        let _ = why;
                        return Ok(());
                    }
                    Err(why) => {
                        return Err(at(format!(
                            "repetition {k}: the session ends ({why}), the script accepts it"
                        )));
                    }
                    Ok(()) if want_err && last => {
                        return Err(at("accepted, the script says it ends the session".into()));
                    }
                    Ok(()) => {}
                }
                r.settle();
            }
        } else if let Some(want) = step.get("out") {
            r.settle();
            match r.mux.next_out(r.now) {
                Some(f) => same(want, &f).map_err(at)?,
                None => return Err(at(format!("the phone sent nothing, wanted {want}"))),
            }
        } else if let Some(a) = step.get("adbd").and_then(Value::as_str) {
            match a {
                "stall" => r.adbd = Adbd::Stall,
                "fail_write" => r.adbd = Adbd::FailWrite,
                "reset_in_write" => r.adbd = Adbd::ResetInWrite,
                "refuse" => r.adbd = Adbd::Refuse,
                "eof" => r.eof.push(step["sid"].as_u64().unwrap() as u16),
                "say" => {
                    let sid = step["sid"].as_u64().unwrap() as u16;
                    let len = step["len"].as_u64().unwrap() as usize;
                    r.say
                        .entry(sid)
                        .or_default()
                        .push_back((0..len).map(|i| i as u8).collect());
                }
                other => return Err(at(format!("unknown adbd action {other}"))),
            }
            r.settle();
        } else if let Some(ms) = step.get("wait_ms").and_then(Value::as_u64) {
            r.now += Duration::from_millis(ms);
            r.mux.tick(r.now).map_err(|e| at(e.to_string()))?;
            r.settle();
        } else {
            return Err(at("unknown step".into()));
        }
    }
    r.settle();
    if let Some(f) = r.mux.next_out(r.now) {
        return Err(format!("the script ended, the phone still sends {f:?}"));
    }
    Ok(())
}

#[test]
fn every_script_runs_against_the_phone_role() {
    let doc = fixture();
    let scripts = doc["scripts"].as_array().unwrap();
    assert!(scripts.len() >= 29, "the fixture shrank");
    let mut failed = Vec::new();
    for s in scripts {
        if let Err(e) = run_script(s) {
            failed.push(format!("{}: {e}", s["name"].as_str().unwrap()));
        }
    }
    assert!(failed.is_empty(), "scripts failed:\n{}", failed.join("\n"));
}

#[test]
fn every_relay_enable_case_gets_the_documents_answer() {
    use buddy_companion::relay::enable::{self, EnableError, PhoneState};
    let doc = fixture();
    let cases = doc["enable"]["cases"].as_array().unwrap();
    assert!(cases.len() >= 28, "the fixture shrank");
    for c in cases {
        let name = c["name"].as_str().unwrap();
        let mut st = PhoneState::default();
        let want_default = &doc["enable"]["default_state"];
        assert_eq!(want_default["switch"], true);
        for (k, v) in c["state"].as_object().unwrap() {
            match k.as_str() {
                "authenticated" => st.authenticated = v.as_bool().unwrap(),
                "sealed" => st.sealed = v.as_bool().unwrap(),
                "pin_current" => st.pin_current = v.as_bool().unwrap(),
                "relay_enabled" => st.relay_enabled = v.as_bool().unwrap(),
                "switch" => st.switch = v.as_bool().unwrap(),
                "adbd_secure" => st.adbd_secure = v.as_bool().unwrap(),
                "notifications" => st.notifications = v.as_bool().unwrap(),
                "other_relay_sessions" => st.other_relay_sessions = v.as_u64().unwrap() as u32,
                // (a reader takes the state by key name and accepts keys it does not know)
                _ => {}
            }
        }
        let got = enable::decide(&st, &c["request"]);
        match c["expect"].as_str().unwrap() {
            "ok" => {
                let a = got.unwrap_or_else(|e| panic!("{name}: refused {e:?}"));
                // (the reader takes what the phone says, and the clamped numbers are in range)
                assert_eq!(
                    enable::read_answer(&enable::answer(&a)).unwrap(),
                    a,
                    "{name}"
                );
            }
            code => {
                let e = got.expect_err(name);
                assert_eq!(e.code, code, "{name}");
                if let Some(f) = c.get("field").and_then(Value::as_str) {
                    assert_eq!(e.field, Some(f), "{name}");
                }
                if let Some(d) = c.get("data") {
                    assert_eq!(&e.data, d, "{name}");
                }
                // (and the computer's reader tells it from the others)
                let r = EnableError::from_remote(code, &e.data);
                assert!(
                    !matches!(r, EnableError::Other { .. } | EnableError::BadAnswer(_)),
                    "{name}: {r:?}"
                );
                if code == "bad_request" {
                    assert_eq!(
                        r,
                        EnableError::BadRequest {
                            field: c["field"].as_str().unwrap().into()
                        },
                        "{name}"
                    );
                }
            }
        }
    }
}

#[test]
fn what_this_side_asks_the_phone_accepts() {
    use buddy_companion::relay::enable::{self, PhoneState};
    for (s, w) in [
        (10, 16384u32),
        (20, 65536),
        (120, 1_048_576),
        (5, 1),
        (500, 1 << 30),
    ] {
        let req = enable::request(Duration::from_secs(s), w);
        let a = enable::decide(&PhoneState::default(), &req).unwrap();
        assert!((16384..=1_048_576).contains(&a.window));
        assert!((10..=120).contains(&a.silence.as_secs()));
    }
}

#[test]
fn the_end_reasons_are_the_fixtures_and_the_rule_holds() {
    use buddy_companion::relay::end::{EndCause, EndReason, Reconnect};
    let doc = fixture();
    let reasons = doc["end_reasons"]["reasons"].as_array().unwrap();
    assert_eq!(reasons.len(), EndReason::ALL.len());
    for r in reasons {
        let word = r["reason"].as_str().unwrap();
        let e = EndReason::parse(r["rst_text"].as_str().unwrap());
        assert_eq!(e.word(), word);
        assert_eq!(
            EndReason::from_closing(r["closing"].as_str().unwrap()),
            Some(e)
        );
        assert_eq!(
            e.auto_reconnect(),
            !r["no_auto_reconnect"].as_bool().unwrap(),
            "{word}"
        );
        let mut c = Reconnect::new();
        c.ended(&EndCause::Phone(e), Duration::from_secs(1));
        assert_eq!(
            c.may_auto_connect(),
            !r["no_auto_reconnect"].as_bool().unwrap(),
            "{word}"
        );
    }
}

#[test]
fn the_displayed_fingerprint_is_the_fixtures() {
    use buddy_companion::secure::fingerprint_display;
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../protocol/fixtures/fingerprint.json");
    let doc: Value = serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap();
    let vectors = doc["vectors"].as_array().unwrap();
    assert!(vectors.len() >= 3);
    for v in vectors {
        let key = unhex(v["key"].as_str().unwrap());
        assert_eq!(key.len(), 65);
        assert_eq!(
            fingerprint_display(&key),
            v["display"].as_str().unwrap(),
            "{}",
            v["name"]
        );
        // (the hex the program shows elsewhere is the same twelve characters)
        let sha = v["sha256"].as_str().unwrap();
        assert!(v["display"].as_str().unwrap().replace(' ', "") == sha[..12]);
    }
}

#[test]
fn the_closing_of_a_session_that_is_not_a_relay_is_a_forget_too() {
    use buddy_companion::relay::end::{EndCause, EndReason, Reconnect};
    let doc = fixture();
    let n = &doc["end_reasons"]["closing_non_relay"];
    assert_eq!(n["treat_as"], "forgotten");
    for word in n["closing"].as_array().unwrap() {
        let r = EndReason::from_closing(word.as_str().unwrap()).expect("a forget");
        assert_eq!(r.word(), n["treat_as"].as_str().unwrap());
        let mut c = Reconnect::new();
        c.ended(&EndCause::Phone(r), Duration::from_secs(1));
        assert_eq!(
            c.may_auto_connect(),
            !n["no_auto_reconnect"].as_bool().unwrap()
        );
    }
}

#[test]
fn the_policy_refusal_and_the_fgs_backoff_are_the_fixtures() {
    use buddy_companion::relay::end::{
        Auto, EndCause, EndReason, FGS_DELAYS, FGS_FAILED_WITHIN, FGS_RESET_AFTER_UP, Reconnect,
    };
    use buddy_companion::relay::host::POLICY_IN_A_ROW;
    let doc = fixture();
    let p = &doc["end_reasons"]["rst_policy"];
    assert_eq!(p["code"], RstCode::Policy as u8);
    assert_eq!(p["ends_session"], false);
    assert_eq!(p["computer_may_conclude_switch_off"], false);
    assert_eq!(
        p["tell_user_after_policy_refusals_in_a_row"],
        POLICY_IN_A_ROW
    );
    assert_eq!(p["min_wait_before_next_open_s"], 2);
    let b = &doc["end_reasons"]["fgs_timeout_backoff"];
    let delays: Vec<u64> = b["delays_s"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d.as_u64().unwrap())
        .collect();
    assert_eq!(
        delays,
        FGS_DELAYS.iter().map(|d| d.as_secs()).collect::<Vec<_>>()
    );
    assert_eq!(b["max_tries"], FGS_DELAYS.len());
    assert_eq!(b["failed_if_ends_within_s"], FGS_FAILED_WITHIN.as_secs());
    assert_eq!(b["reset_after_up_s"], FGS_RESET_AFTER_UP.as_secs());
    assert_eq!(b["user_command_delayed"], false);
    // the schedule, as the fixture states it: three failed tries and then it waits for the user
    let mut c = Reconnect::new();
    c.ended(
        &EndCause::Phone(EndReason::FgsTimeout),
        Duration::from_secs(3600),
    );
    for (i, d) in delays.iter().enumerate() {
        assert_eq!(
            c.next_delay().map(|d| d.as_secs()),
            Some(*d),
            "try {}",
            i + 1
        );
        c.try_failed();
    }
    assert_eq!(c.auto(), Auto::FgsExhausted);
    assert_eq!(c.next_delay(), None);
    c.user_acted();
    assert_eq!(c.auto(), Auto::Allowed);
}

// ---- fix round 1 of the review of the core (M3) -------------------------
//
// Section 14, "Why the phone ended the relay" and "The backoff after
// fgs_timeout", run as the fixture states them, **through every other kind of
// end** (the review's restart loop: a link loss after the third failed try
// made the computer retry again with a 1 s backoff).

fn fgs() -> EndCause {
    EndCause::Phone(EndReason::FgsTimeout)
}

use buddy_companion::relay::end::{Auto, EndCause, EndReason, FGS_DELAYS, Reconnect};
use buddy_companion::relay::host::RelayEnd;
use buddy_companion::relay::mux::{MuxError, Stats};

fn the_fixtures_backoff() -> (Vec<u64>, u64, u64) {
    let b = &fixture()["end_reasons"]["fgs_timeout_backoff"];
    let delays = b["delays_s"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d.as_u64().unwrap())
        .collect();
    (
        delays,
        b["failed_if_ends_within_s"].as_u64().unwrap(),
        b["reset_after_up_s"].as_u64().unwrap(),
    )
}

/// The other ends a session can have, none of which is "fgs_timeout again".
fn other_ends() -> Vec<EndCause> {
    vec![
        EndCause::TransportEnded,
        EndCause::Local,
        EndCause::IdsUsed,
        EndCause::Mux(MuxError::DeadPeer),
        EndCause::Mux(MuxError::Protocol("x".into())),
        EndCause::Phone(EndReason::Shutdown),
        EndCause::Phone(EndReason::NotificationsOff),
    ]
}

#[test]
fn the_fixtures_schedule_is_30_120_600_three_tries_and_survives_every_other_end() {
    let (delays, within, reset) = the_fixtures_backoff();
    let up = |s: u64| Duration::from_secs(s);
    for other in other_ends() {
        let mut c = Reconnect::new();
        c.ended(&fgs(), up(7200));
        for (i, d) in delays.iter().enumerate() {
            // (another kind of end between the tries changes nothing)
            c.ended(&other, up(1));
            assert_eq!(
                c.next_delay().map(|d| d.as_secs()),
                Some(*d),
                "try {} after {other:?}",
                i + 1
            );
            // a try failed: fgs_timeout again within the minute
            c.ended(&fgs(), up(within - 1));
            c.ended(&other, up(reset - 1));
        }
        assert_eq!(c.auto(), Auto::FgsExhausted, "{other:?}");
        assert_eq!(c.next_delay(), None, "no restart loop after {other:?}");
        // the user's command: never delayed, and the schedule starts again
        assert_eq!(c.user_command(), Duration::ZERO);
        c.ended(&fgs(), up(7200));
        assert_eq!(c.next_delay().map(|d| d.as_secs()), Some(delays[0]));
    }
}

#[test]
fn the_fixtures_failed_try_and_the_reset_are_exactly_as_stated() {
    let (delays, within, reset) = the_fixtures_backoff();
    let up = |s: u64| Duration::from_secs(s);
    // an fgs_timeout again after `within` s is not a failed try
    let mut c = Reconnect::new();
    c.ended(&fgs(), up(7200));
    c.ended(&fgs(), up(within));
    assert_eq!(c.next_delay().map(|d| d.as_secs()), Some(delays[0]));
    // a refused start / unavailable is one
    c.try_failed();
    assert_eq!(c.next_delay().map(|d| d.as_secs()), Some(delays[1]));
    // a relay that stayed up for `reset` s starts the count again; one second less does not
    c.ended(&EndCause::TransportEnded, up(reset - 1));
    assert_eq!(c.next_delay().map(|d| d.as_secs()), Some(delays[1]));
    c.ended(&EndCause::TransportEnded, up(reset));
    assert_eq!(c.auto(), Auto::Allowed);
    assert_eq!(
        c.next_delay().map(|d| d.as_secs()),
        Some(1),
        "the plain backoff"
    );
    // at most the fixture's number of tries
    assert_eq!(
        FGS_DELAYS.len() as u64,
        fixture()["end_reasons"]["fgs_timeout_backoff"]["max_tries"]
    );
}

#[test]
fn stopped_is_set_by_the_three_words_and_cleared_only_by_the_user_through_every_end() {
    let doc = fixture();
    let mut words: Vec<(EndReason, bool)> = doc["end_reasons"]["reasons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                EndReason::parse(r["rst_text"].as_str().unwrap()),
                r["no_auto_reconnect"].as_bool().unwrap(),
            )
        })
        .collect();
    // (the bare word of a session that is not a relay)
    words.push((EndReason::from_closing("forgotten").unwrap(), true));
    for (reason, no_auto) in words {
        for cause in other_ends().into_iter().chain([EndCause::Phone(reason)]) {
            // the phone's word reaches the end whatever ended the session
            let end = RelayEnd {
                cause: cause.clone(),
                reason: Some(reason),
                stats: Stats::default(),
            };
            let mut c = Reconnect::new();
            c.relay_ended(&end, Duration::from_secs(5));
            assert_eq!(c.held_for().is_some(), no_auto, "{reason:?} {cause:?}");
            if no_auto {
                // nothing but the user lifts it: not time, not later ends, not an fgs schedule
                for later in other_ends().into_iter().chain([fgs()]) {
                    for up in [0, 59, 60, 599, 600, 100_000] {
                        c.ended(&later, Duration::from_secs(up));
                        assert!(!c.may_auto_connect(), "{reason:?} then {later:?} up {up}");
                        assert_eq!(c.next_delay(), None);
                    }
                }
                c.user_acted();
                assert!(c.may_auto_connect());
            }
        }
    }
}
