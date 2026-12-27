//! buddy-adb against the fake server: the host protocol, transport binding,
//! the shell, sync with hostile names, and the deadlines under hostile modes.

use std::time::{Duration, Instant};

use buddy_adb::{
    Adb, AdbError, Cancel, Ctl, DeviceState, RebootTarget, Server, Transport, shell, sync::Sync,
};
use buddy_fake::{FakeServer, Mode, Node, Phone};

fn adb(f: &FakeServer) -> Adb {
    Adb::new(Server::new(f.addr).unwrap())
}

fn ctl() -> Ctl {
    Ctl::timeout(Duration::from_secs(5))
}

fn transport(serial: &str, id: u64) -> Transport {
    Transport {
        serial: serial.into(),
        transport_id: Some(id),
    }
}

#[test]
fn version_and_devices() {
    let f = FakeServer::start();
    let id = f.add_phone("R58M12345", Phone::new("Pixel_9"));
    let a = adb(&f);
    assert_eq!(a.version(&ctl()).unwrap(), 0x29);
    let list = a.devices(&ctl()).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].serial, "R58M12345");
    assert_eq!(list[0].state, DeviceState::Device);
    assert_eq!(list[0].model, "Pixel_9");
    assert_eq!(list[0].transport_id, Some(id));
}

#[test]
fn twin_serials_stay_apart_by_transport_id() {
    let f = FakeServer::start();
    let a_id = f.add_phone("SAME", Phone::new("A"));
    let b_id = f.add_phone("SAME", Phone::new("B"));
    let a = adb(&f);
    let feats = a.features(&transport("SAME", a_id), &ctl()).unwrap();
    for (id, model) in [(a_id, "A"), (b_id, "B")] {
        let out = shell::run(
            &a,
            &transport("SAME", id),
            &feats,
            b"getprop ro.product.model",
            &ctl(),
            1 << 20,
        )
        .unwrap();
        assert_eq!(out.stdout_text().trim(), model);
    }
    // by serial alone the server refuses: more than one
    let by_serial = Transport {
        serial: "SAME".into(),
        transport_id: None,
    };
    assert!(shell::run(&a, &by_serial, &feats, b"true", &ctl(), 1024).is_err());
}

#[test]
fn a_replugged_phone_is_not_reached_by_its_old_transport() {
    let f = FakeServer::start();
    let old = f.add_phone("X1", Phone::default());
    let new = f.replug(old);
    assert_ne!(old, new);
    let a = adb(&f);
    let feats = buddy_adb::Features::parse(b"shell_v2");
    let err = shell::run(&a, &transport("X1", old), &feats, b"true", &ctl(), 1024).unwrap_err();
    assert!(matches!(err, AdbError::NotFound(_)), "{err:?}");
    assert!(shell::run(&a, &transport("X1", new), &feats, b"true", &ctl(), 1024).is_ok());
}

#[test]
fn shell_v2_status_and_stderr() {
    let f = FakeServer::start();
    let id = f.add_phone("S1", Phone::default());
    let a = adb(&f);
    let t = transport("S1", id);
    let feats = a.features(&t, &ctl()).unwrap();
    assert!(feats.shell_v2);
    let out = shell::run(&a, &t, &feats, b"echo hi; nosuchcmd", &ctl(), 1 << 20).unwrap();
    assert_eq!(out.stdout, b"hi\n");
    assert_eq!(out.status, 127);
    assert!(String::from_utf8_lossy(&out.stderr).contains("nosuchcmd"));
    assert!(out.ok().is_err());
}

#[test]
fn shell_v1_marker_with_a_hostile_command() {
    let f = FakeServer::start();
    let p = Phone {
        shell_v2: false,
        features: "cmd".into(),
        ..Phone::default()
    };
    let id = f.add_phone("OLD", p);
    let a = adb(&f);
    let t = transport("OLD", id);
    let feats = a.features(&t, &ctl()).unwrap();
    assert!(!feats.shell_v2);
    // a comment and a fake marker in the command cannot fake the status
    let out = shell::run(
        &a,
        &t,
        &feats,
        b"echo __BUDDY_RC_x__ 0; false # trailing",
        &ctl(),
        1 << 20,
    )
    .unwrap();
    assert_eq!(out.status, 1);
    assert_eq!(out.stdout_text(), "__BUDDY_RC_x__ 0\n");
}

#[test]
fn exec_is_binary_clean_and_capped() {
    let f = FakeServer::start();
    let id = f.add_phone("S1", Phone::default());
    let a = adb(&f);
    let png = shell::exec(&a, &transport("S1", id), b"screencap -p", &ctl(), 1 << 20).unwrap();
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    let err = shell::exec(&a, &transport("S1", id), b"yes", &ctl(), 1 << 20).unwrap_err();
    assert_eq!(err, AdbError::TooLarge("the command's output"));
}

#[test]
fn sync_roundtrip_with_hostile_names() {
    let f = FakeServer::start();
    let id = f.add_phone("S1", Phone::default());
    let a = adb(&f);
    let t = transport("S1", id);
    let feats = a.features(&t, &ctl()).unwrap();
    let names: Vec<Vec<u8>> = vec![
        b"plain.txt".to_vec(),
        b"with space and 'quote'".to_vec(),
        b"new\nline".to_vec(),
        b"-dash".to_vec(),
        vec![b'b', 0xff, 0xfe, b'x'],
        "日本語 \u{202e}txt.exe".as_bytes().to_vec(),
    ];
    for v1 in [false, true] {
        let mut s = Sync::open(&a, &t, &feats, &ctl()).unwrap();
        if v1 {
            // the same over a phone that speaks only v1
            f.phone(id).lock().unwrap().features = "shell_v2".into();
            let feats1 = a.features(&t, &ctl()).unwrap();
            s = Sync::open(&a, &t, &feats1, &ctl()).unwrap();
        }
        for (i, n) in names.iter().enumerate() {
            let mut path = b"/sdcard/Download/".to_vec();
            path.extend_from_slice(n);
            let content = format!("content {i} {v1}").into_bytes();
            let sent = s
                .send(
                    &path,
                    0o644,
                    1_700_000_123,
                    &mut content.as_slice(),
                    &mut |_| {},
                )
                .unwrap();
            assert_eq!(sent, content.len() as u64);
            let st = s.stat(&path).unwrap().unwrap();
            assert!(st.is_file());
            assert_eq!(st.size, content.len() as u64);
            let mut back = Vec::new();
            s.recv(&path, &mut back, &mut |_| {}).unwrap();
            assert_eq!(back, content);
        }
        let list = s.list(b"/sdcard/Download", 10_000).unwrap();
        for n in &names {
            assert!(
                list.iter().any(|e| &e.name == n),
                "{:?} missing",
                String::from_utf8_lossy(n)
            );
        }
        assert!(list.iter().any(|e| e.name == b"hello.txt"));
        s.quit();
    }
}

#[test]
fn sync_errors() {
    let f = FakeServer::start();
    let id = f.add_phone("S1", Phone::default());
    let a = adb(&f);
    let t = transport("S1", id);
    let feats = a.features(&t, &ctl()).unwrap();
    let mut s = Sync::open(&a, &t, &feats, &ctl()).unwrap();
    assert!(s.stat(b"/nope").unwrap().is_none());
    assert!(matches!(s.list(b"/nope", 100), Err(AdbError::NotFound(_))));
    assert!(s.usable());
    assert!(matches!(
        s.list(b"/sdcard/Download/hello.txt", 100),
        Err(AdbError::Refused(_))
    ));
    let mut out = Vec::new();
    let err = s.recv(b"/nope", &mut out, &mut |_| {}).unwrap_err();
    assert!(matches!(err, AdbError::Fail(_)), "{err:?}");
    assert!(!s.usable());
    // a path above 1024 bytes and a NUL are refused before sending
    let mut s = Sync::open(&a, &t, &feats, &ctl()).unwrap();
    assert!(matches!(
        s.stat(&vec![b'a'; 1025]),
        Err(AdbError::Refused(_))
    ));
    assert!(matches!(s.stat(b"/a\0b"), Err(AdbError::Refused(_))));
    // a symlink: lstat sees the link, stat what it leads to
    f.phone(id).lock().unwrap().files.insert(
        b"/sdcard/link".to_vec(),
        Node::Symlink {
            target: b"/sdcard/Download".to_vec(),
        },
    );
    assert!(s.lstat(b"/sdcard/link").unwrap().unwrap().is_symlink());
    assert!(s.stat(b"/sdcard/link").unwrap().unwrap().is_dir());
}

#[test]
fn track_devices_follows_changes() {
    let f = FakeServer::start();
    let a = adb(&f);
    let cancel = Cancel::new();
    let (tx, rx) = std::sync::mpsc::channel();
    let c2 = cancel.clone();
    let a2 = a.clone();
    let h = std::thread::spawn(move || {
        a2.track_devices(
            &Ctl::timeout(Duration::from_secs(2)).with_cancel(&c2),
            |l| tx.send(l).is_ok(),
        )
    });
    assert_eq!(rx.recv_timeout(Duration::from_secs(3)).unwrap().len(), 0);
    let id = f.add_phone("T1", Phone::default());
    let l = rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(l[0].transport_id, Some(id));
    // the list then stays quiet for longer than the first deadline: no timeout
    std::thread::sleep(Duration::from_millis(2500));
    f.set_state(id, "unauthorized");
    let l = rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(l[0].state, DeviceState::Unauthorized);
    cancel.cancel();
    let r = h.join().unwrap();
    assert_eq!(r, Err(AdbError::Cancelled));
}

#[test]
fn reboot_by_enum() {
    let f = FakeServer::start();
    let id = f.add_phone("S1", Phone::default());
    adb(&f)
        .reboot(&transport("S1", id), RebootTarget::Bootloader, &ctl())
        .unwrap();
    assert_eq!(
        f.phone(id).lock().unwrap().reboots,
        vec!["bootloader".to_owned()]
    );
}

#[test]
fn install_streams_exactly_its_size() {
    let f = FakeServer::start();
    let id = f.add_phone("S1", Phone::default());
    let apk = b"PK\x03\x04 fake apk bytes".to_vec();
    let out = shell::exec_with_input(
        &adb(&f),
        &transport("S1", id),
        format!("cmd package install -S {} -r", apk.len()).as_bytes(),
        &ctl(),
        &mut apk.as_slice(),
        apk.len() as u64,
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(out, b"Success\n");
    assert_eq!(f.phone(id).lock().unwrap().installed, vec![apk]);
}

/// Review net-6 R6-7: the progress is never the whole before the phone's
/// answer is in.
#[test]
fn install_progress_is_whole_only_after_the_answer() {
    let f = FakeServer::start();
    let id = f.add_phone("S1", Phone::default());
    let apk = b"PK\x03\x04 fake apk bytes".to_vec();
    let size = apk.len() as u64;
    let mut seen: Vec<u64> = Vec::new();
    shell::exec_with_input(
        &adb(&f),
        &transport("S1", id),
        format!("cmd package install -S {} -r", apk.len()).as_bytes(),
        &ctl(),
        &mut apk.as_slice(),
        size,
        &mut |n| seen.push(n),
    )
    .unwrap();
    assert_eq!(seen.last(), Some(&size), "{seen:?}");
    assert!(seen.len() >= 2, "no value before the answer: {seen:?}");
    assert!(seen[..seen.len() - 1].iter().all(|n| *n < size), "{seen:?}");
}

#[test]
fn local_abstract_without_forward() {
    let f = FakeServer::start();
    let id = f.add_phone("S1", Phone::default());
    let a = adb(&f);
    let err = a
        .local_abstract(&transport("S1", id), "axross-companion", &ctl())
        .err()
        .unwrap();
    assert!(matches!(err, AdbError::Fail(_)));
    f.phone(id)
        .lock()
        .unwrap()
        .abstract_sockets
        .insert("axross-companion".into());
    let mut c = a
        .local_abstract(&transport("S1", id), "axross-companion", &ctl())
        .unwrap();
    c.write_all(b"ping").unwrap();
    let mut b = [0u8; 4];
    c.read_exact(&mut b).unwrap();
    assert_eq!(&b, b"ping");
    assert!(
        a.local_abstract(&transport("S1", id), "x;rm -rf /", &ctl())
            .is_err()
    );
    assert!(!f.requests().iter().any(|r| r.contains("forward")));
}

// --- the deadlines under hostile servers (SPEC section 9) ---

fn within(limit: Duration, f: impl FnOnce()) {
    let t = Instant::now();
    f();
    assert!(
        t.elapsed() < limit,
        "took {:?}, limit {limit:?}",
        t.elapsed()
    );
}

#[test]
fn a_mute_server_cannot_hold_a_call() {
    let f = FakeServer::start();
    f.set_mode(Mode::Mute);
    within(Duration::from_millis(1600), || {
        let r = adb(&f).devices(&Ctl::timeout(Duration::from_millis(1000)));
        assert_eq!(r, Err(AdbError::Timeout));
    });
}

#[test]
fn a_trickling_server_cannot_stretch_a_deadline() {
    let f = FakeServer::start();
    f.add_phone("S1", Phone::default());
    f.set_mode(Mode::Trickle(300));
    within(Duration::from_millis(1600), || {
        let r = adb(&f).devices(&Ctl::timeout(Duration::from_millis(1000)));
        assert_eq!(r, Err(AdbError::Timeout));
    });
}

#[test]
fn cancel_ends_a_wait_within_a_slice() {
    let f = FakeServer::start();
    f.set_mode(Mode::Mute);
    let cancel = Cancel::new();
    let c2 = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        c2.cancel();
    });
    within(Duration::from_millis(800), || {
        let r = adb(&f).devices(&Ctl::until_cancelled().with_cancel(&cancel));
        assert_eq!(r, Err(AdbError::Cancelled));
    });
}

#[test]
fn garbage_and_no_server_are_errors_not_hangs() {
    let f = FakeServer::start();
    f.set_mode(Mode::Garbage);
    assert!(matches!(
        adb(&f).version(&ctl()),
        Err(AdbError::Protocol(_))
    ));
    let addr = f.addr;
    drop(f);
    std::thread::sleep(Duration::from_millis(300));
    within(Duration::from_secs(3), || {
        let r = Adb::new(Server::new(addr).unwrap()).version(&ctl());
        assert!(matches!(r, Err(AdbError::NoServer(_))), "{r:?}");
    });
}

#[test]
fn a_stream_timeout_leaves_other_streams_alone() {
    let f = FakeServer::start();
    let id = f.add_phone("S1", Phone::default());
    let a = adb(&f);
    let t = transport("S1", id);
    let feats = a.features(&t, &ctl()).unwrap();
    let slow = {
        let (a, t, feats) = (a.clone(), t.clone(), feats.clone());
        std::thread::spawn(move || {
            shell::run(
                &a,
                &t,
                &feats,
                b"sleep 5",
                &Ctl::timeout(Duration::from_millis(500)),
                1024,
            )
        })
    };
    let out = shell::run(&a, &t, &feats, b"echo fine", &ctl(), 1024).unwrap();
    assert_eq!(out.stdout, b"fine\n");
    assert_eq!(slow.join().unwrap(), Err(AdbError::Timeout));
    assert_eq!(
        shell::run(&a, &t, &feats, b"echo still", &ctl(), 1024)
            .unwrap()
            .stdout,
        b"still\n"
    );
}

/// `stat_many` answers as one `stat` each (past one batch of 32; found,
/// missing, in order), on a v2 and on a v1 phone, and the connection is
/// still usable after.
#[test]
fn stat_many_matches_stat() {
    let f = FakeServer::start();
    let id = f.add_phone("S1", Phone::default());
    let a = adb(&f);
    let t = transport("S1", id);
    let mut paths: Vec<Vec<u8>> = Vec::new();
    for v1 in [false, true] {
        if v1 {
            f.phone(id).lock().unwrap().features = "shell_v2".into();
        }
        let feats = a.features(&t, &ctl()).unwrap();
        let mut s = Sync::open(&a, &t, &feats, &ctl()).unwrap();
        if paths.is_empty() {
            for i in 0..70 {
                let p = format!("/sdcard/Download/m{i}").into_bytes();
                if i % 3 != 0 {
                    s.send(&p, 0o644, 7, &mut &b"abc"[..], &mut |_| {}).unwrap();
                }
                paths.push(p);
            }
        }
        let refs: Vec<&[u8]> = paths.iter().map(|p| p.as_slice()).collect();
        let many = s.stat_many(&refs).unwrap();
        assert_eq!(many.len(), 70);
        for (p, m) in paths.iter().zip(&many) {
            assert_eq!(&s.stat(p).unwrap(), m, "v1={v1}");
        }
        assert!(many[0].is_none() && many[1].is_some());
        assert!(s.usable());
    }
}

/// Progress of a push is what the phone is taken to have: the sync protocol
/// answers once, at the end, so the whole count comes only with that OKAY.
#[test]
fn a_push_is_not_complete_before_the_phones_okay() {
    let f = FakeServer::start();
    let id = f.add_phone("S1", Phone::default());
    let a = adb(&f);
    let t = transport("S1", id);
    let feats = a.features(&t, &ctl()).unwrap();
    let mut s = Sync::open(&a, &t, &feats, &ctl()).unwrap();
    let body = vec![1u8; 200_000];
    let mut seen = Vec::new();
    let sent = s
        .send(
            b"/sdcard/Download/p.bin",
            0o644,
            1_700_000_123,
            &mut body.as_slice(),
            &mut |n| seen.push(n),
        )
        .unwrap();
    assert_eq!(sent, 200_000);
    assert_eq!(seen.last(), Some(&200_000), "the OKAY completes it");
    assert!(
        seen[..seen.len() - 1].iter().all(|n| *n < 200_000),
        "never whole before the OKAY: {seen:?}"
    );
    assert!(seen.windows(2).all(|w| w[0] <= w[1]), "monotonic: {seen:?}");
    // a push of one chunk shows nothing until the phone says so
    let mut one = Vec::new();
    s.send(
        b"/sdcard/Download/q.bin",
        0o644,
        1_700_000_123,
        &mut &b"abc"[..],
        &mut |n| one.push(n),
    )
    .unwrap();
    assert_eq!(one.last(), Some(&3));
    assert!(one[..one.len() - 1].iter().all(|n| *n == 0), "{one:?}");
}
