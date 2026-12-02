//! buddy-companion against the fake companion (revision 3).

use std::time::{Duration, Instant};

use buddy_adb::{Adb, Ctl, Server, Transport};
use buddy_companion::remote::{self, StreamParams};
use buddy_companion::setup::{self, SetupError, Trust};
use buddy_companion::{Error, MediaType, Session, Token};
use buddy_device::Device;
use buddy_fake::{Consent, FakeCompanion, FakeServer, Phone};

fn phone(f: &FakeServer, c: FakeCompanion) -> (Device, u64) {
    let id = f.add_phone("C1", Phone::default().with_companion(c));
    let adb = Adb::new(Server::new(f.addr).unwrap());
    let t = Transport {
        serial: "C1".into(),
        transport_id: Some(id),
    };
    (
        Device::open(&adb, &t, &Ctl::timeout(Duration::from_secs(5))).unwrap(),
        id,
    )
}

const DEV: Trust = Trust {
    allow_unpinned: true,
    allow_debug: false,
    accept: None,
};

fn connected(f: &FakeServer, c: FakeCompanion) -> (Device, u64, setup::Installed, Token, Session) {
    let (d, id) = phone(f, c);
    let inst = setup::find(&d, DEV).unwrap();
    let token = Token::generate();
    setup::start(&d, &inst, &token).unwrap();
    let s = setup::connect(&d, &inst, &token, "test", Duration::from_secs(5)).unwrap();
    (d, id, inst, token, s)
}

#[test]
fn an_unknown_build_is_refused_unless_allowed() {
    let f = FakeServer::start();
    let (d, _) = phone(&f, FakeCompanion::new());
    match setup::find(&d, Trust::default()) {
        Err(SetupError::NotTrusted { sha256 }) => assert_eq!(sha256.len(), 64),
        r => panic!("{r:?}"),
    }
    let i = setup::find(&d, DEV).unwrap();
    assert_eq!(i.release, None);
    assert_eq!(i.package, setup::PACKAGE);
    let bare = Phone::default();
    let id = f.add_phone("C2", bare);
    let adb = Adb::new(Server::new(f.addr).unwrap());
    let d2 = Device::open(
        &adb,
        &Transport {
            serial: "C2".into(),
            transport_id: Some(id),
        },
        &Ctl::timeout(Duration::from_secs(5)),
    )
    .unwrap();
    assert_eq!(setup::find(&d2, DEV), Err(SetupError::NotInstalled));
}

#[test]
fn handshake_and_hello() {
    let f = FakeServer::start();
    let (_d, id, _i, token, s) = connected(&f, FakeCompanion::new());
    assert_eq!(s.hello.revision, 4);
    assert!(s.hello.has("screen.jpeg") && s.hello.has("input") && s.hello.has("clipboard.set"));
    assert!(s.hello.optins.screen && s.hello.optins.control && s.hello.optins.clipboard);
    assert!(s.hello.accessibility);
    assert_eq!(s.hello.display.unwrap().width, 1080);
    assert_eq!(
        s.call("ping", serde_json::json!({}), Duration::from_secs(5))
            .unwrap()["time"],
        1
    );
    // the token went by the shell only; the session never sent it
    let p = f.phone(id);
    let p = p.lock().unwrap();
    assert!(
        p.commands
            .iter()
            .any(|c| c.contains("start-foreground-service") && c.contains(token.hex()))
    );
    assert!(
        p.companion
            .as_ref()
            .unwrap()
            .tokens
            .contains(&token.hex().to_owned())
    );
}

#[test]
fn an_impostor_is_refused_before_anything_is_sent() {
    let f = FakeServer::start();
    let c = FakeCompanion {
        impostor: true,
        ..FakeCompanion::new()
    };
    let (d, id) = phone(&f, c);
    let inst = setup::find(&d, DEV).unwrap();
    let token = Token::generate();
    setup::start(&d, &inst, &token).unwrap();
    let r = setup::connect(&d, &inst, &token, "test", Duration::from_secs(5));
    assert!(
        matches!(r, Err(SetupError::Companion(Error::Impostor))),
        "{r:?}"
    );
    assert!(
        f.phone(id)
            .lock()
            .unwrap()
            .companion
            .as_ref()
            .unwrap()
            .inputs
            .is_empty()
    );
}

#[test]
fn an_unknown_token_is_given_again_once() {
    let f = FakeServer::start();
    let (d, id) = phone(&f, FakeCompanion::new());
    let inst = setup::find(&d, DEV).unwrap();
    // the service runs (another token), this one was never given
    setup::start(&d, &inst, &Token::generate()).unwrap();
    let token = Token::generate();
    let s = setup::connect(&d, &inst, &token, "test", Duration::from_secs(5)).unwrap();
    assert!(s.is_open());
    assert_eq!(
        f.phone(id)
            .lock()
            .unwrap()
            .companion
            .as_ref()
            .unwrap()
            .tokens
            .len(),
        2
    );
}

#[test]
fn not_listening_yet_is_retried_within_the_wait() {
    let f = FakeServer::start();
    let (d, _) = phone(&f, FakeCompanion::new());
    let inst = setup::find(&d, DEV).unwrap();
    let token = Token::generate();
    let t = Instant::now();
    let r = setup::connect(&d, &inst, &token, "test", Duration::from_millis(600));
    assert!(r.is_err());
    assert!(t.elapsed() < Duration::from_secs(3));
}

fn wait_event(s: &Session, name: &str) -> serde_json::Value {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let ev = s.events().recv_deadline(until).expect(name);
        if ev.name == name {
            return ev.data;
        }
    }
}

#[test]
fn the_screen_stream_with_consent() {
    let f = FakeServer::start();
    let (d, _id, inst, token, control) = connected(&f, FakeCompanion::new());
    let screen = setup::connect(&d, &inst, &token, "test", Duration::from_secs(5)).unwrap();
    assert!(!remote::screen_prepare(&control).unwrap());
    // without a consent: refused
    let e = remote::screen_start(&screen, StreamParams::default()).unwrap_err();
    assert_eq!(e.code(), Some("consent_required"));
    setup::ask_screen_consent(&d, &inst).unwrap();
    assert_eq!(wait_event(&control, "screen.state")["state"], "ready");
    let sid = remote::screen_start(&screen, StreamParams::default()).unwrap();
    let fmt = wait_event(&screen, "screen.format");
    assert_eq!(fmt["codec"], "jpeg");
    let m = screen.media().recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(m.stream, sid);
    assert_eq!(m.kind, MediaType::Jpeg);
    assert!(m.key);
    let pic = buddy_media::JpegDecoder.decode_frame(&m.data).unwrap();
    assert_eq!((pic.width, pic.height), (90, 160));
    // a second start while it runs: busy
    assert_eq!(
        remote::screen_start(&screen, StreamParams::default())
            .unwrap_err()
            .code(),
        Some("busy")
    );
    remote::screen_stop(&control).unwrap();
    // the consent was used: a new stream needs a new one
    assert!(!remote::screen_prepare(&control).unwrap());
}

#[test]
fn a_slow_consumer_keeps_the_newest_frames() {
    let f = FakeServer::start();
    let c = FakeCompanion {
        consent_ready: true,
        fps: 60,
        ..FakeCompanion::new()
    };
    let (d, _id, inst, token, _control) = connected(&f, c);
    let screen = setup::connect(&d, &inst, &token, "test", Duration::from_secs(5)).unwrap();
    remote::screen_start(
        &screen,
        StreamParams {
            max_fps: 60,
            ..Default::default()
        },
    )
    .unwrap();
    // nobody takes the pictures: wait until well more than the queue were
    // sent (at 60 fps about a second; a loaded runner, e.g. macOS in CI,
    // makes fewer pictures a second, so the wait is by count, not by time)
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    let dropped = loop {
        let (_, dropped) = screen.dropped();
        if dropped > 10 || std::time::Instant::now() > deadline {
            break dropped;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(screen.media().len() <= buddy_companion::session::MEDIA_QUEUE);
    assert!(dropped > 10, "dropped {dropped}");
    // what is left is the newest: the first pictures were pushed out
    let mut first = None;
    let mut last = 0;
    while let Ok(m) = screen.media().try_recv() {
        assert!(m.pts_us >= last);
        first.get_or_insert(m.pts_us);
        last = m.pts_us;
    }
    let first = first.expect("pictures kept");
    assert!(
        first > 10 * 1_000_000 / 60,
        "the oldest kept is from {first} us"
    );
    // and requests still go through while pictures flood in
    assert!(
        screen
            .call("ping", serde_json::json!({}), Duration::from_secs(5))
            .is_ok()
    );
}

#[test]
fn a_dying_companion_ends_the_session() {
    let f = FakeServer::start();
    let c = FakeCompanion {
        consent_ready: true,
        close_after_frames: Some(5),
        ..FakeCompanion::new()
    };
    let (d, _id, inst, token, _control) = connected(&f, c);
    let screen = setup::connect(&d, &inst, &token, "test", Duration::from_secs(5)).unwrap();
    remote::screen_start(&screen, StreamParams::default()).unwrap();
    let until = Instant::now() + Duration::from_secs(5);
    while screen.is_open() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!screen.is_open());
    let e = screen
        .call("ping", serde_json::json!({}), Duration::from_secs(2))
        .unwrap_err();
    assert!(matches!(e, Error::NotWritten(_)), "{e:?}");
}

#[test]
fn input_and_clipboard() {
    let f = FakeServer::start();
    let (_d, id, _inst, _token, s) = connected(&f, FakeCompanion::new());
    remote::tap(&s, 10, 20).unwrap();
    remote::long_press(&s, 5, 6, 800).unwrap();
    remote::swipe(&s, &[(0, 0), (10, 10), (20, 400)], 300).unwrap();
    remote::global(&s, "back").unwrap();
    remote::text(&s, "héllo", true).unwrap();
    remote::clipboard_set(&s, "copied").unwrap();
    let p = f.phone(id);
    let p = p.lock().unwrap();
    let c = p.companion.as_ref().unwrap();
    let methods: Vec<&str> = c.inputs.iter().map(|(m, _)| m.as_str()).collect();
    assert_eq!(
        methods,
        [
            "input.tap",
            "input.long_press",
            "input.swipe",
            "input.global",
            "input.text",
            "clipboard.set"
        ]
    );
    assert_eq!(c.inputs[0].1["point"], serde_json::json!([10, 20]));
    assert_eq!(c.inputs[2].1["points"].as_array().unwrap().len(), 3);
    assert_eq!(c.inputs[4].1["mode"], "append");
    assert_eq!(c.clipboard.as_deref(), Some("copied"));
}

#[test]
fn switches_off_and_service_disabled_are_said() {
    let f = FakeServer::start();
    let c = FakeCompanion {
        control: false,
        clipboard_optin: false,
        screen: false,
        ..FakeCompanion::new()
    };
    let (_d, _id, _i, _t, s) = connected(&f, c);
    assert_eq!(
        remote::tap(&s, 1, 1).unwrap_err().code(),
        Some("opt_in_required")
    );
    assert_eq!(
        remote::clipboard_set(&s, "x").unwrap_err().code(),
        Some("opt_in_required")
    );
    assert_eq!(
        remote::screen_prepare(&s).unwrap_err().code(),
        Some("opt_in_required")
    );
    let f2 = FakeServer::start();
    let c = FakeCompanion {
        accessibility: false,
        ..FakeCompanion::new()
    };
    let (_d, _id, _i, _t, s) = connected(&f2, c);
    assert_eq!(
        remote::global(&s, "home").unwrap_err().code(),
        Some("service_disabled")
    );
}

#[test]
fn consent_denied_is_an_event() {
    let f = FakeServer::start();
    let c = FakeCompanion {
        consent: Consent::Deny,
        ..FakeCompanion::new()
    };
    let (d, _id, inst, _t, s) = connected(&f, c);
    setup::ask_screen_consent(&d, &inst).unwrap();
    let ev = wait_event(&s, "screen.state");
    assert_eq!(ev["state"], "denied");
    assert_eq!(ev["reason"], "user");
}

/// Review 1, M11: events wait within a byte budget, and one larger than
/// MAX_EVENT_JSON is dropped (counted), never held.
#[test]
fn events_are_bounded_in_bytes() {
    use buddy_companion::session::{EVENT_BYTES, MAX_EVENT_JSON};
    let f = FakeServer::start();
    let c = FakeCompanion::new();
    let hub = c.hub.clone();
    let (_d, _id, _i, _t, s) = connected(&f, c);
    let frame = |n: usize| {
        buddy_fake::companion::json_frame(&serde_json::json!({
            "event": "messages.changed", "data": {"pad": "x".repeat(n)}}))
    };
    // one too large: dropped
    for tx in hub.lock().unwrap().iter() {
        tx.send(frame(MAX_EVENT_JSON + 10)).unwrap();
    }
    let t = Instant::now();
    while s.dropped().0 < 1 {
        assert!(t.elapsed() < Duration::from_secs(10), "not dropped");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(s.events().is_empty());
    // 600 KiB events, never read: the budget holds, the rest is dropped
    let n = 40;
    for _ in 0..n {
        for tx in hub.lock().unwrap().iter() {
            tx.send(frame(600 * 1024)).unwrap();
        }
    }
    let t = Instant::now();
    while s.events().len() as u64 + s.dropped().0 < n + 1 {
        assert!(t.elapsed() < Duration::from_secs(20), "{:?}", s.dropped());
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        s.queued_event_bytes() <= EVENT_BYTES,
        "{}",
        s.queued_event_bytes()
    );
    let kept = s.events().len();
    assert!(kept > 0 && kept < n as usize, "{kept}");
    // read: their share is given back, new ones fit again
    let got: Vec<_> = s.events().try_iter().collect();
    assert_eq!(got.len(), kept);
    drop(got);
    assert_eq!(s.queued_event_bytes(), 0);
    for tx in hub.lock().unwrap().iter() {
        tx.send(frame(600 * 1024)).unwrap();
    }
    let ev = s.events().recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(ev.name, "messages.changed");
}

/// Review 2, N-L8: with no call waiting, a frame above the event cap is
/// dropped before it is parsed - also one that is not even JSON (it would
/// have ended the session, after costing its parse).
#[test]
fn an_oversized_frame_without_a_call_is_dropped_unparsed() {
    use buddy_companion::session::MAX_EVENT_JSON;
    let f = FakeServer::start();
    let c = FakeCompanion::new();
    let hub = c.hub.clone();
    let (_d, _id, _i, _t, s) = connected(&f, c);
    let mut junk = vec![b'['; MAX_EVENT_JSON + 100];
    junk[0] = b'x';
    let mut frame = ((junk.len() + 1) as u32).to_be_bytes().to_vec();
    frame.push(1); // JSON
    frame.extend_from_slice(&junk);
    for tx in hub.lock().unwrap().iter() {
        tx.send(frame.clone()).unwrap();
    }
    let t = Instant::now();
    while s.dropped().0 < 1 {
        assert!(t.elapsed() < Duration::from_secs(10), "not dropped");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(s.is_open(), "{}", s.reason());
}

/// Review 3, N3-L11: an oversized event while a call waits is dropped too
/// (its data never built into a tree), and the call still gets its answer.
#[test]
fn an_oversized_event_while_a_call_waits_is_dropped_and_the_call_answered() {
    use buddy_companion::session::MAX_EVENT_JSON;
    let f = FakeServer::start();
    let c = FakeCompanion {
        send_delay_ms: 1500,
        ..FakeCompanion::new()
    };
    let hub = c.hub.clone();
    let (_d, _id, _i, _t, s) = connected(&f, c);
    let s = std::sync::Arc::new(s);
    let s2 = s.clone();
    // a call that waits (the send takes 1.5 s)
    let call = std::thread::spawn(move || {
        s2.call(
            "sms.send",
            serde_json::json!({"recipients": ["+15555215554"], "text": "hi", "client_ref": "r-n3l11-1"}),
            Duration::from_secs(10),
        )
    });
    std::thread::sleep(Duration::from_millis(300));
    // 4 MiB of nested arrays as an event's data: a tree of millions of
    // values if it were parsed
    let mut data = "[".repeat(2 * 1024 * 1024);
    data.push_str(&"]".repeat(2 * 1024 * 1024));
    let mut body = b"{\"event\":\"messages.changed\",\"data\":".to_vec();
    body.extend_from_slice(data.as_bytes());
    body.push(b'}');
    assert!(body.len() > MAX_EVENT_JSON);
    let mut frame = ((body.len() + 1) as u32).to_be_bytes().to_vec();
    frame.push(1); // JSON
    frame.extend_from_slice(&body);
    for tx in hub.lock().unwrap().iter() {
        tx.send(frame.clone()).unwrap();
    }
    let t = Instant::now();
    while s.dropped().0 < 1 {
        assert!(t.elapsed() < Duration::from_secs(10), "not dropped");
        std::thread::sleep(Duration::from_millis(10));
    }
    let v = call.join().unwrap().unwrap();
    assert_eq!(v["client_ref"], "r-n3l11-1");
    assert!(s.is_open(), "{}", s.reason());
    // (the send's own sms.* events may be there; the big one is not)
    assert!(s.events().try_iter().all(|e| e.name != "messages.changed"));
}

/// Revision 4: the clipboard is read only once the companion's reader is
/// in front (Android 10+ lets only the app in front read it): asked
/// without it, "unavailable"; with its switch off, opt_in_required; and
/// the focused field is a name, never its text.
#[test]
fn the_clipboard_and_focus_rules_of_revision_4() {
    use buddy_companion::remote;
    let f = FakeServer::start();
    let c = FakeCompanion {
        phone_clip: Some("x".into()),
        ..FakeCompanion::new()
    };
    let (d, id, inst, _t, s) = connected(&f, c);
    assert!(s.hello.has("clipboard.get") && s.hello.has("input.focus"));
    assert!(s.hello.optins.clipboard_read);
    // nobody put the reader in front: not read
    let e = remote::clipboard_get(&s, Duration::from_secs(8)).unwrap_err();
    assert_eq!(e.code(), Some("unavailable"), "{e:?}");
    // with it: read
    let d2 = d.clone();
    let inst2 = inst.clone();
    let starter = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        buddy_companion::setup::ask_clipboard_read(&d2, &inst2).unwrap();
    });
    assert_eq!(
        remote::clipboard_get(&s, Duration::from_secs(8)).unwrap(),
        remote::Clip::Text("x".into())
    );
    starter.join().unwrap();
    // an image comes as its bytes
    f.phone(id)
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .phone_clip_image = Some(("image/png".into(), b"\x89PNG....".to_vec()));
    let (d3, i3) = (d.clone(), inst.clone());
    let starter = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        buddy_companion::setup::ask_clipboard_read(&d3, &i3).unwrap();
    });
    assert_eq!(
        remote::clipboard_get(&s, Duration::from_secs(8)).unwrap(),
        remote::Clip::Image("image/png".into(), b"\x89PNG....".to_vec())
    );
    starter.join().unwrap();
    // the switch off: refused
    f.phone(id)
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .clipboard_read = false;
    let e = remote::clipboard_get(&s, Duration::from_secs(8)).unwrap_err();
    assert_eq!(e.code(), Some("opt_in_required"), "{e:?}");
    // the focused field: a name; none focused: None
    let fld = remote::focus(&s).unwrap().unwrap();
    assert_eq!(fld.name.len(), 32);
    assert_eq!(fld.package, "com.whatsapp");
    f.phone(id)
        .lock()
        .unwrap()
        .companion
        .as_mut()
        .unwrap()
        .focus = None;
    assert_eq!(remote::focus(&s).unwrap(), None);
}
