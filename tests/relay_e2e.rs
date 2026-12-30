//! The sealed adb relay end to end (design 6): this program's own file,
//! install and shell calls -> the fake adb server -> the relay's listener ->
//! the relay -> the sealed companion session -> the fake companion -> the
//! fake adbd -> the phone. Every end reason, forget during a transfer, the
//! reconnect rules, adbd's restart and silence, slow, lossy, cut and
//! half-open links. No adb binary and no phone is ever used.
//!
//! Nothing in the program starts a relay yet: these tests bring it up as the
//! supervisor will (session, relay.enable, listener, `adb connect`).

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use buddy_adb::{Adb, Cancel, Ctl, Server, Transport};
use buddy_companion::relay::carrier::{self, CarrierError, RelayConfig};
use buddy_companion::relay::codec::First;
use buddy_companion::relay::enable::{Agreed, EnableError};
use buddy_companion::relay::end::{Auto, EndCause, EndReason, Reconnect};
use buddy_companion::relay::host::{
    Carrier, Clock, HostConfig, HostEvent, OnCnxn, RelayEnd, RelayHost,
};
use buddy_companion::relay::listener::{Listener, register};
use buddy_companion::relay::mux::MuxError;
use buddy_companion::relay::peer::PeerPolicy;
use buddy_companion::session::Timing;
use buddy_companion::{Session, Token};
use buddy_device::Device;
use buddy_device::packages::{self, InstallOptions};
use buddy_device::transfer::{self, Conflict, Progress};
use buddy_fake::adbd::{AdbdMode, FakeAdbd, Greeting};
use buddy_fake::chaos::{ChaosProxy, Cut, Dir, Faults, Flow};
use buddy_fake::relaypath::{Paired, backend, paired_phone};
use buddy_fake::{FakeRelay, FakeServer, Node, Phone};

#[path = "../crates/buddy-companion/tests/javapeer/mod.rs"]
mod javapeer;

const SEC: Duration = Duration::from_secs(1);

fn scratch(name: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let d = std::env::temp_dir().join(format!(
        "relay-e2e-{}-{}-{name}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn bytes(n: usize, salt: usize) -> Vec<u8> {
    (0..n)
        .map(|i| (i.wrapping_mul(2_654_435_761).wrapping_add(salt * 97) >> 11) as u8)
        .collect()
}

fn local(dir: &Path, name: &str, data: &[u8]) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, data).unwrap();
    p
}

/// A virtual clock for the computer's relay timers.
#[derive(Clone)]
struct Virtual {
    start: Instant,
    ms: Arc<AtomicU64>,
}

impl Virtual {
    fn new() -> Virtual {
        Virtual {
            start: Instant::now(),
            ms: Arc::new(AtomicU64::new(0)),
        }
    }
    fn clock(&self) -> Clock {
        let v = self.clone();
        Arc::new(move || v.start + Duration::from_millis(v.ms.load(Ordering::SeqCst)))
    }
    fn advance(&self, d: Duration) {
        self.ms.fetch_add(d.as_millis() as u64, Ordering::SeqCst);
    }
}

/// The whole world: one fake server with the phone's carrier transport (T0)
/// and, once up, the relayed one.
struct World {
    front: FakeServer,
    /// The phone behind adbd.
    phone: Arc<Mutex<Phone>>,
    adbd: FakeAdbd,
    relay: FakeRelay,
    token: Token,
    t0: Transport,
    adb: Adb,
    /// Between the computer and the server for the carrier only.
    link: ChaosProxy,
    carrier_adb: Adb,
}

struct Up {
    /// Dropped before the listener.
    host: RelayHost,
    listener: Listener,
    serial: String,
}

impl World {
    fn new() -> World {
        let front = FakeServer::start_direct();
        let mut p = Phone::default();
        p.files.insert(b"/sdcard".to_vec(), Node::dir());
        p.files.insert(b"/sdcard/Download".to_vec(), Node::dir());
        let phone = Arc::new(Mutex::new(p));
        front.add("usb-phone", "device", phone.clone());
        let adbd = FakeAdbd::start(Greeting::Auth, backend(front.addr, &phone)).unwrap();
        let Paired {
            phone: companion,
            relay,
            token,
            serial,
        } = paired_phone(adbd.addr());
        let id = front.add_phone(&serial, companion);
        let adb = Adb::new(Server::new(front.addr).unwrap());
        let link = ChaosProxy::start_seeded(front.addr, 7);
        // (the phone closing while this side still uploads must not lose the
        // phone's last words in the proxy)
        link.keep_the_answer();
        let carrier_adb = Adb::new(Server::new(link.addr).unwrap());
        World {
            front,
            phone,
            adbd,
            relay,
            token,
            t0: Transport {
                serial,
                transport_id: Some(id),
            },
            adb,
            link,
            carrier_adb,
        }
    }

    fn session(&self) -> Session {
        Session::open(&self.carrier_adb, &self.t0, &self.token, "test").expect("session")
    }

    fn config(&self) -> RelayConfig {
        RelayConfig::new(256 * 1024, 5555)
    }

    /// Session, relay.enable, listener, `adb connect`.
    fn try_up(&self, mut cfg: RelayConfig) -> Result<Up, String> {
        let listener = Listener::bind(PeerPolicy::SameUser).unwrap();
        cfg.gate = Some(listener.gate.clone());
        let (host, _) = carrier::start(self.session(), cfg, listener.accepted().clone())
            .map_err(|e| e.to_string())?;
        let serial = listener.addr().to_string();
        self.front.expect_connect(&serial, self.phone.clone());
        let (listed, _) = register(&self.adb, &Ctl::timeout(30 * SEC), &listener)
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(listed, serial);
        // (to the program this is a plain network phone until M5 marks it
        // sealed: the user's answer to its card, as these tests give it)
        buddy_adb::gate::set(&serial, true);
        Ok(Up {
            host,
            listener,
            serial,
        })
    }

    fn up(&self) -> Up {
        self.try_up(self.config()).expect("relay up")
    }

    fn device(&self, up: &Up) -> Device {
        let id = self
            .adb
            .devices(&Ctl::timeout(10 * SEC))
            .unwrap()
            .into_iter()
            .find(|d| d.serial == up.serial)
            .expect("the relayed transport is listed")
            .transport_id;
        let t = Transport {
            serial: up.serial.clone(),
            transport_id: id,
        };
        Device::open(&self.adb, &t, &Ctl::timeout(30 * SEC)).expect("device over the relay")
    }

    /// The APKs the phone installed, whole.
    fn installed(&self) -> Vec<Vec<u8>> {
        self.phone.lock().unwrap().installed.clone()
    }

    fn put(&self, path: &str, data: &[u8]) {
        self.phone
            .lock()
            .unwrap()
            .files
            .insert(path.as_bytes().to_vec(), Node::file(data));
    }

    fn got(&self, path: &str) -> Option<Vec<u8>> {
        match self.phone.lock().unwrap().files.get(path.as_bytes()) {
            Some(Node::File { data, .. }) => Some(data.clone()),
            _ => None,
        }
    }
}

fn push(dev: &Device, file: &Path, progress: &mut dyn FnMut(&Progress)) -> Result<(), String> {
    let r = transfer::push(
        dev,
        file,
        b"/sdcard/Download",
        Conflict::Overwrite,
        &Cancel::new(),
        progress,
    )
    .map_err(|e| e.to_string())?;
    if r.failed() == 0 {
        Ok(())
    } else {
        Err(format!("{:?}", r.errors))
    }
}

fn pull(dev: &Device, remote: &str, to: &Path) -> Result<Vec<u8>, String> {
    let r = transfer::pull(
        dev,
        remote.as_bytes(),
        to,
        Conflict::Overwrite,
        &Cancel::new(),
        &mut |_| {},
    )
    .map_err(|e| e.to_string())?;
    if r.failed() != 0 {
        return Err(format!("{:?}", r.errors));
    }
    let name = remote.rsplit('/').next().unwrap();
    std::fs::read(to.join(name)).map_err(|e| e.to_string())
}

fn apk(n: usize) -> Vec<u8> {
    let mut a = b"PK\x03\x04".to_vec();
    a.extend(bytes(n, 11));
    a
}

fn install(dev: &Device, file: &Path) -> Result<(), String> {
    packages::install(
        dev,
        file,
        InstallOptions::default(),
        &Cancel::new(),
        &mut |_, _| {},
    )
    .map_err(|e| e.to_string())
}

fn ended(h: &RelayHost) -> RelayEnd {
    let end = Instant::now() + 30 * SEC;
    loop {
        match h
            .events()
            .recv_timeout(end.saturating_duration_since(Instant::now()))
        {
            Ok(HostEvent::Ended(e)) => return e,
            Ok(_) => {}
            Err(_) => panic!("the relay did not end"),
        }
    }
}

fn wait_until(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + 30 * SEC;
    while !f() {
        assert!(Instant::now() < end, "timed out: {what}");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn install_push_pull_shell_and_parallel_jobs_run_over_one_relay_stream() {
    let w = World::new();
    let up = w.up();
    let dev = w.device(&up);
    let dir = scratch("long");

    let big = bytes(24 << 20, 1);
    push(&dev, &local(&dir, "big.bin", &big), &mut |_| {}).unwrap();
    assert!(
        w.got("/sdcard/Download/big.bin") == Some(big.clone()),
        "push"
    );
    let back = scratch("back");
    assert!(
        pull(&dev, "/sdcard/Download/big.bin", &back).unwrap() == big,
        "pull"
    );

    let app = apk(12 << 20);
    install(&dev, &local(&dir, "app.apk", &app)).unwrap();
    assert!(w.installed().contains(&app), "the phone got another APK");

    // a long shell: many answers one after another, and one large one
    for i in 0..200 {
        let out = dev
            .text(
                &buddy_device::Cmd::new("echo")
                    .arg(&format!("line-{i}"))
                    .unwrap(),
            )
            .unwrap();
        assert_eq!(out.trim(), format!("line-{i}"));
    }
    let cat = buddy_device::Cmd::new("cat").lit("/sdcard/Download/big.bin");
    let out = dev.exec(&cat, &Ctl::timeout(60 * SEC), 32 << 20).unwrap();
    assert!(out == big, "exec: {} bytes", out.len());

    // jobs at once, all inside the one connection
    thread::scope(|s| {
        for n in 0..3 {
            let (dev, dir) = (&dev, &dir);
            s.spawn(move || {
                let name = format!("par{n}.bin");
                let data = bytes(3 << 20, 100 + n);
                push(dev, &local(dir, &name, &data), &mut |_| {}).unwrap();
                let to = scratch("par");
                let got = pull(dev, &format!("/sdcard/Download/{name}"), &to).unwrap();
                assert!(got == data, "job {n}");
            });
        }
        let (dev, dir) = (&dev, &dir);
        s.spawn(move || install(dev, &local(dir, "two.apk", &apk(2 << 20))).unwrap());
    });
    assert!(w.installed().contains(&apk(2 << 20)), "the second APK");
    assert!(up.host.is_running());
    let opened = up
        .host
        .events()
        .try_iter()
        .filter(|e| matches!(e, HostEvent::Opened { .. }))
        .count();
    assert_eq!(opened, 1, "adb multiplexes in one connection");
    assert_eq!(w.relay.asked().len(), 1);
    assert!(w.adbd.opened().iter().any(|s| s == "sync:"), "through adbd");
    up.host.stop();
    assert_eq!(ended(&up.host).cause, EndCause::Local);
}

/// A push held in the middle while `end` happens: it must fail, never
/// claim success.
fn push_interrupted(w: &World, up: &Up, end: impl FnOnce()) {
    let dev = w.device(up);
    let dir = scratch("cut");
    let sent = bytes(8 << 20, 3);
    let file = local(&dir, "cut.bin", &sent);
    let (mid_tx, mid_rx) = crossbeam_channel::bounded(1);
    let (go_tx, go_rx) = crossbeam_channel::bounded::<()>(1);
    thread::scope(|s| {
        let job = s.spawn(|| {
            let mut held = false;
            push(&dev, &file, &mut |p| {
                if !held && p.bytes_done > 1 << 20 {
                    held = true;
                    mid_tx.send(()).unwrap();
                    let _ = go_rx.recv_timeout(30 * SEC);
                }
            })
        });
        mid_rx
            .recv_timeout(30 * SEC)
            .expect("the push is under way");
        end();
        // (the relay is gone before the job goes on)
        wait_until("relay end", || !up.host.is_running());
        go_tx.send(()).unwrap();
        let r = job.join().unwrap();
        assert!(r.is_err(), "an interrupted push claimed success");
    });
    // (the phone never has it whole under its name)
    assert!(
        w.got("/sdcard/Download/cut.bin") != Some(sent),
        "an interrupted push arrived whole"
    );
}

#[test]
fn every_end_reason_during_a_transfer_and_the_reconnect_rule() {
    for reason in EndReason::ALL {
        let w = World::new();
        let up = w.up();
        push_interrupted(&w, &up, || w.relay.end(reason));
        let end = ended(&up.host);
        assert_eq!(end.reason, Some(reason), "{reason:?}: {:?}", end.cause);
        let mut rc = Reconnect::new();
        rc.relay_ended(&end, 30 * SEC);
        assert_eq!(rc.may_auto_connect(), reason.auto_reconnect(), "{reason:?}");
        if !reason.auto_reconnect() {
            assert_eq!(rc.auto(), Auto::Held(reason));
            rc.user_acted();
            assert!(rc.may_auto_connect());
        }
        // what the phone says to the next relay.enable
        let again = w.try_up(w.config());
        match reason {
            EndReason::SwitchedOff | EndReason::Forgotten => {
                assert!(again.is_err(), "{reason:?}: the switch is off")
            }
            _ => {
                let up = again.unwrap_or_else(|e| panic!("{reason:?}: {e}"));
                let dev = w.device(&up);
                assert_eq!(
                    dev.text(&buddy_device::Cmd::new("echo").lit("back"))
                        .unwrap()
                        .trim(),
                    "back"
                );
            }
        }
    }
}

#[test]
fn forgetting_from_this_computer_during_a_transfer_ends_the_relay_and_holds_it() {
    let w = World::new();
    let up = w.up();
    let control = w.session();
    push_interrupted(&w, &up, || {
        control
            .call("pair.forget", serde_json::json!({}), 10 * SEC)
            .unwrap();
    });
    let end = ended(&up.host);
    assert_eq!(end.reason, Some(EndReason::Forgotten), "{:?}", end.cause);
    // the key is not pinned on the phone any more: no sealed session, no relay
    assert!(Session::open(&w.carrier_adb, &w.t0, &w.token, "test").is_err());
}

#[test]
fn a_killed_app_is_a_reset_and_the_relay_comes_back() {
    let w = World::new();
    let up = w.up();
    push_interrupted(&w, &up, || w.relay.kill());
    let end = ended(&up.host);
    assert_eq!(
        (end.cause.clone(), end.reason),
        (EndCause::TransportEnded, None)
    );
    let mut rc = Reconnect::new();
    rc.relay_ended(&end, 30 * SEC);
    assert!(rc.may_auto_connect());
    assert_eq!(rc.next_delay(), Some(SEC));
    let up = w.up();
    let dev = w.device(&up);
    let dir = scratch("again");
    push(
        &dev,
        &local(&dir, "again.bin", &bytes(1 << 20, 4)),
        &mut |_| {},
    )
    .unwrap();
}

#[test]
fn the_closing_event_alone_gives_the_word() {
    let w = World::new();
    let up = w.up();
    wait_until("the phone's session", || w.relay.sessions() == 1);
    w.relay.close_with_event_only(EndReason::StoppedByUser);
    let end = ended(&up.host);
    assert_eq!(
        end.reason,
        Some(EndReason::StoppedByUser),
        "{:?}",
        end.cause
    );
    assert_eq!(end.cause, EndCause::Phone(EndReason::StoppedByUser));
}

#[test]
fn a_failed_send_does_not_stop_the_receiving() {
    let w = World::new();
    let v = Virtual::new();
    let listener = Listener::bind(PeerPolicy::SameUser).unwrap();
    let (c, agreed) = carrier::enable(w.session(), 10 * SEC, 256 * 1024).expect("relay.enable");
    // (the clock never moves: the second after a failed send never runs out,
    // so only what is received can end this session)
    let host = RelayHost::computer_with_clock(
        c.clone(),
        HostConfig {
            agreed,
            adbd_port: 5555,
            on_cnxn: OnCnxn::Refuse,
            gate: Some(listener.gate.clone()),
        },
        listener.accepted().clone(),
        v.clock(),
    );
    listener.gate.open_window(Instant::now());
    let adb = buddy_fake::adbhost::AdbHost::connect(listener.addr()).unwrap();
    c.set_send_timeout(Duration::ZERO);
    // (something to send: a new service)
    let opening = thread::spawn({
        let adb = adb.clone();
        move || adb.open(b"shell:echo x").map(drop)
    });
    wait_until("the send fails", || c.send_failed());
    assert!(host.is_running(), "a failed send ends nothing by itself");
    w.relay.end(EndReason::StoppedByUser);
    let end = ended(&host);
    assert_eq!(
        end.reason,
        Some(EndReason::StoppedByUser),
        "{:?}",
        end.cause
    );
    let _ = opening.join();
}

#[test]
fn only_a_sealed_and_pinned_session_and_every_refusal_of_the_phone() {
    let w = World::new();
    let plain = Session::open_unauthenticated(&w.carrier_adb, &w.t0, &w.token, "test").unwrap();
    match carrier::enable(plain, 10 * SEC, 65536) {
        Err(CarrierError::NotSealed) => {}
        other => panic!("an unsealed session: {other:?}"),
    }
    assert!(w.relay.asked().is_empty(), "nothing was sent for it");

    let refused = |w: &World| match carrier::enable(w.session(), 10 * SEC, 65536) {
        Err(CarrierError::Refused(e)) => e,
        other => panic!("{other:?}"),
    };
    w.relay.set_switch(false);
    assert_eq!(refused(&w), EnableError::OptInRequired);
    w.relay.set_switch(true);
    w.relay.set_adbd_secure(false);
    assert_eq!(refused(&w), EnableError::AdbdNotSecure);
    w.relay.set_adbd_secure(true);
    w.relay.set_notifications(false);
    assert_eq!(refused(&w), EnableError::NotificationsOff);
    w.relay.set_notifications(true);
    w.relay.set_other_sessions(2);
    assert_eq!(refused(&w), EnableError::TooManyRelaySessions);
    w.relay.set_other_sessions(0);
    // a pairing that changed after the session was sealed
    let s = w.session();
    let id = w.t0.transport_id.unwrap();
    let saved = {
        let p = w.front.phone(id);
        let mut p = p.lock().unwrap();
        let c = p.companion.as_mut().unwrap();
        c.paired_buddy.replace(("ed25519".into(), vec![1; 32]))
    };
    match carrier::enable(s, 10 * SEC, 65536) {
        Err(CarrierError::Refused(EnableError::Denied)) => {}
        other => panic!("{other:?}"),
    }
    let p = w.front.phone(id);
    p.lock().unwrap().companion.as_mut().unwrap().paired_buddy = saved;
    // one job per session
    let (c, agreed) = carrier::enable(w.session(), 3600 * SEC, 1).unwrap();
    assert_eq!(agreed.silence, 120 * SEC, "clamped by the phone");
    assert_eq!(agreed.window, 16384);
    let e = c
        .session()
        .call("status", serde_json::json!({}), 10 * SEC)
        .unwrap_err();
    assert_eq!(e.code(), Some("denied"), "{e}");
    c.session()
        .call("ping", serde_json::json!({}), 10 * SEC)
        .unwrap();
    c.close();
    assert!(c.recv().is_err(), "close ends the receiving");
}

/// Relay frames are taken only once `relay.enable` answered: one that comes
/// before the answer ends the session.
#[test]
fn a_relay_frame_before_the_answer_to_enable_ends_the_session() {
    let w = World::new();
    w.relay.set_frame_before_answer(true);
    match carrier::enable(w.session(), 10 * SEC, 65536) {
        Err(CarrierError::Session(e)) => {
            assert!(e.to_string().contains("without the relay"), "{e}")
        }
        other => panic!("{other:?}"),
    }
}

/// A relay session's liveness is the relay's own PING: the session's JSON
/// heartbeat (which would queue behind the data and end a slow link that is
/// alive) is off once the phone agreed.
#[test]
fn a_relay_session_sends_no_json_heartbeat() {
    let w = World::new();
    let timing = Timing {
        ping_after: Duration::from_millis(300),
        ..Timing::DEFAULT
    };
    let session =
        Session::open_with(&w.carrier_adb, &w.t0, &w.token, "test", timing).expect("session");
    let (carrier, _) = carrier::enable(session, 10 * SEC, 65536).unwrap();
    // (several heartbeats' worth of silence)
    thread::sleep(Duration::from_millis(1500));
    let id = w.t0.transport_id.unwrap();
    let asked = {
        let p = w.front.phone(id);
        let p = p.lock().unwrap();
        p.companion.as_ref().unwrap().asked("ping")
    };
    assert_eq!(asked, 0, "a JSON ping on a relay session");
    carrier.close();
}

#[test]
fn adbd_restarts_is_slow_or_silent_and_says_stls_or_nothing() {
    let w = World::new();
    let up = w.up();
    let dev = w.device(&up);
    w.adbd.set_mode(AdbdMode::Slow(Duration::from_millis(2)));
    let dir = scratch("slow");
    let data = bytes(2 << 20, 5);
    push(&dev, &local(&dir, "slow.bin", &data), &mut |_| {}).unwrap();
    assert!(w.got("/sdcard/Download/slow.bin") == Some(data));

    w.adbd.set_mode(AdbdMode::Normal);
    w.adbd.go_down();
    // the adb connection ends, the relay stays
    assert!(dev.text(&buddy_device::Cmd::new("echo").lit("x")).is_err());
    assert!(
        up.host.is_running(),
        "a restarting adbd is not the end of the relay"
    );
    w.adbd.come_up();
    up.host.user_acted();
    let serial = up.listener.addr().to_string();
    w.adb
        .host(
            &format!("host:disconnect:{serial}"),
            &Ctl::timeout(10 * SEC),
        )
        .ok();
    wait_until("adb connect works again", || {
        w.front.expect_connect(&serial, w.phone.clone());
        register(&w.adb, &Ctl::timeout(10 * SEC), &up.listener).is_ok()
    });

    // STLS: told to the computer, carried as it is
    let w = World::new();
    w.adbd.set_greeting(Greeting::Stls);
    let up = w.up();
    let first = up
        .host
        .events()
        .try_iter()
        .find_map(|e| match e {
            HostEvent::Opened { first, .. } => Some(first),
            _ => None,
        })
        .expect("opened");
    assert_eq!(first, First::Stls);
    w.device(&up);

    // an adbd that asks for no key is refused
    let w = World::new();
    w.adbd.set_greeting(Greeting::Cnxn);
    assert!(w.try_up(w.config()).is_err(), "no key asked: refused");

    // an adbd that says nothing is not adb
    let w = World::new();
    w.adbd.set_mode(AdbdMode::Silent);
    assert!(w.try_up(w.config()).is_err());
}

#[test]
fn a_link_of_1_mbit_and_of_50_kbit_with_losses_carries_it_whole() {
    for (kbit, size) in [(1000u64, 600 << 10), (50, 40 << 10)] {
        let w = World::new();
        let cfg = RelayConfig {
            window: buddy_companion::relay::enable::window_for_link(kbit * 1000),
            ..w.config()
        };
        // (a lost packet's stall about every 64 KiB, at seeded places)
        w.link
            .set(Faults::link(kbit, Duration::from_millis(40), 64 << 10));
        let up = w.try_up(cfg).unwrap();
        let dev = w.device(&up);
        let dir = scratch("link");
        let data = bytes(size, kbit as usize);
        let t0 = Instant::now();
        push(&dev, &local(&dir, "link.bin", &data), &mut |_| {}).unwrap();
        let took = t0.elapsed();
        assert!(
            w.got("/sdcard/Download/link.bin") == Some(data),
            "{kbit} kbit/s"
        );
        assert!(up.host.is_running());
        // (the cap held: nothing went around the link)
        assert!(
            took >= Duration::from_secs_f64(size as f64 / (kbit as f64 * 125.0) * 0.8),
            "{kbit} kbit/s: {took:?}"
        );
        eprintln!("{kbit} kbit/s: {size} bytes in {took:?}");
    }
}

/// A keystroke's answer is not stuck behind a push: on a 1 Mbit/s link the
/// window asked for holds about half a second of data in front of it.
#[test]
fn a_short_command_is_answered_while_a_push_fills_a_slow_link() {
    let w = World::new();
    let cfg = RelayConfig {
        window: buddy_companion::relay::enable::window_for_link(1_000_000),
        ..w.config()
    };
    w.link.set(Faults::link(1000, Duration::from_millis(20), 0));
    // (push and command share the adb server's one connection, and one WRTE
    // of the push is ahead of every packet of the command: that is adb's
    // bound, 2 s at this link's speed for the fake's usual 256 KiB. Sync's
    // own 64 KiB leaves the relay's window as what is measured)
    w.adbd.set_max_data(64 * 1024);
    let up = w.try_up(cfg).unwrap();
    let dev = w.device(&up);
    let dir = scratch("typing");
    let file = local(&dir, "bulk.bin", &bytes(1 << 20, 8));
    let (mid_tx, mid_rx) = crossbeam_channel::bounded(1);
    let sent = std::sync::atomic::AtomicU64::new(0);
    thread::scope(|s| {
        let job = s.spawn(|| {
            let mut told = false;
            push(&dev, &file, &mut |p| {
                sent.store(p.bytes_done, std::sync::atomic::Ordering::SeqCst);
                if !told && p.bytes_done > 256 << 10 {
                    told = true;
                    mid_tx.send(()).unwrap();
                }
            })
        });
        mid_rx
            .recv_timeout(30 * SEC)
            .expect("the push is under way");
        let before = sent.load(std::sync::atomic::Ordering::SeqCst);
        let t0 = Instant::now();
        let out = dev
            .text(&buddy_device::Cmd::new("echo").lit("typed"))
            .unwrap();
        let took = t0.elapsed();
        assert_eq!(out.trim(), "typed");
        assert!(
            !job.is_finished(),
            "the push was over: nothing was measured"
        );
        // (several round trips of one stream, each behind at most a window)
        // (with the push's progress: a slow link shows as little of it)
        assert!(
            took < 5 * SEC,
            "{took:?}; the push went from {before} to {} bytes meanwhile",
            sent.load(std::sync::atomic::Ordering::SeqCst)
        );
        eprintln!("a command during a push at 1 Mbit/s: {took:?}");
        job.join().unwrap().unwrap();
    });
}

#[test]
fn a_cut_in_the_middle_of_a_frame_is_a_reset_and_never_a_short_file() {
    for (how, dir_) in [
        (Cut::Rst, Dir::Down),
        (Cut::Fin, Dir::Down),
        (Cut::Fin, Dir::Up),
    ] {
        let w = World::new();
        let up = w.up();
        let dev = w.device(&up);
        let data = bytes(4 << 20, 6);
        w.put("/sdcard/Download/cut.bin", &data);
        let link = w
            .link
            .links()
            .into_iter()
            .rev()
            .find(|l| !l.is_dead())
            .unwrap();
        let so_far = match dir_ {
            Dir::Down => link.down_bytes.load(Ordering::SeqCst),
            Dir::Up => link.up_bytes.load(Ordering::SeqCst),
        };
        let to = scratch("cutpull");
        let r = if dir_ == Dir::Down {
            link.cut_at(dir_, so_far + 1_000_001, how);
            pull(&dev, "/sdcard/Download/cut.bin", &to).map(drop)
        } else {
            link.cut_at(dir_, so_far + 1_000_001, how);
            let dir = scratch("cutpush");
            push(&dev, &local(&dir, "up.bin", &data), &mut |_| {})
        };
        assert!(r.is_err(), "{how:?} {dir_:?}: success after a cut");
        assert!(
            !to.join("cut.bin").exists(),
            "a short file was left as the file"
        );
        let end = ended(&up.host);
        let mut rc = Reconnect::new();
        rc.relay_ended(&end, 30 * SEC);
        assert!(
            matches!(end.cause, EndCause::TransportEnded | EndCause::Mux(_)),
            "{:?}",
            end.cause
        );
        assert!(rc.may_auto_connect(), "{how:?} {dir_:?}: {:?}", end.cause);
    }
}

#[test]
fn a_half_open_link_in_either_direction_is_found_dead() {
    for stopped in [vec![Dir::Up], vec![Dir::Down], vec![Dir::Up, Dir::Down]] {
        let w = World::new();
        let v = Virtual::new();
        let cfg = RelayConfig {
            clock: v.clock(),
            ..w.config()
        };
        let up = w.try_up(cfg).unwrap();
        let dev = w.device(&up);
        let link = w
            .link
            .links()
            .into_iter()
            .rev()
            .find(|l| !l.is_dead())
            .unwrap();
        for d in &stopped {
            link.set_flow(*d, Flow::Stop);
        }
        let end = Instant::now() + 60 * SEC;
        let mut passed = Duration::ZERO;
        while up.host.is_running() {
            assert!(
                Instant::now() < end,
                "{stopped:?}: still up after {passed:?}"
            );
            v.advance(SEC);
            passed += SEC;
            // (the housekeeper's tick: a PONG that could arrive would)
            thread::sleep(Duration::from_millis(120));
        }
        // PINGs at most 10 s apart, two unanswered ones
        assert!(passed <= 40 * SEC, "{stopped:?}: {passed:?}");
        let e = ended(&up.host);
        assert!(
            matches!(e.cause, EndCause::Mux(MuxError::DeadPeer)),
            "{stopped:?}: {:?}",
            e.cause
        );
        assert!(dev.text(&buddy_device::Cmd::new("echo").lit("x")).is_err());
    }
}

/// The same operations with the companion's own Java `RelayMux` as the
/// phone's half (a TCP socket in place of the sealed channel):
///
///   AXROSS_COMPANION_SRC=<checkout> cargo test --test relay_e2e -- --ignored java
#[test]
#[ignore = "needs a JDK and the companion's sources (AXROSS_COMPANION_SRC)"]
fn java_phone_carries_the_programs_operations() {
    let w = World::new();
    let cl = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let window = 256 * 1024;
    let mut java = javapeer::spawn_java(
        "phone",
        cl.local_addr().unwrap().port(),
        w.adbd.addr().port(),
        window,
    );
    let (s, _) = cl.accept().unwrap();
    assert_eq!(javapeer::read_line(&mut java), "READY");
    let listener = Listener::bind(PeerPolicy::SameUser).unwrap();
    let host = RelayHost::computer(
        javapeer::TcpCarrier::new(s),
        HostConfig {
            agreed: Agreed {
                max_streams: 4,
                silence: 10 * SEC,
                window,
            },
            adbd_port: 5555,
            on_cnxn: OnCnxn::Refuse,
            gate: Some(listener.gate.clone()),
        },
        listener.accepted().clone(),
    );
    let serial = listener.addr().to_string();
    w.front.expect_connect(&serial, w.phone.clone());
    register(&w.adb, &Ctl::timeout(30 * SEC), &listener).unwrap();
    buddy_adb::gate::set(&serial, true);
    let up = Up {
        host,
        listener,
        serial,
    };
    let dev = w.device(&up);
    let dir = scratch("java");
    let data = bytes(8 << 20, 12);
    push(&dev, &local(&dir, "j.bin", &data), &mut |_| {}).unwrap();
    assert!(w.got("/sdcard/Download/j.bin") == Some(data.clone()));
    assert!(pull(&dev, "/sdcard/Download/j.bin", &scratch("jback")).unwrap() == data);
    install(&dev, &local(&dir, "j.apk", &apk(2 << 20))).unwrap();
    push_interrupted(&w, &up, || {
        let i = java.stdin.as_mut().unwrap();
        i.write_all(b"stop stopped_by_user\n").unwrap();
        i.flush().unwrap();
    });
    let end = ended(&up.host);
    let _ = java.kill();
    let _ = java.wait();
    assert_eq!(
        end.reason,
        Some(EndReason::StoppedByUser),
        "{:?}",
        end.cause
    );
}

/// `utime + stime` of this process (Linux).
fn cpu() -> Duration {
    let s = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let f: Vec<u64> = s
        .rsplit(')')
        .next()
        .unwrap_or("")
        .split_whitespace()
        .skip(11)
        .take(2)
        .filter_map(|x| x.parse().ok())
        .collect();
    Duration::from_millis(f.iter().sum::<u64>() * 10)
}

fn rss_kib() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .unwrap_or_default()
        .lines()
        .find_map(|l| l.strip_prefix("VmRSS:"))
        .and_then(|l| l.split_whitespace().next()?.parse().ok())
        .unwrap_or(0)
}

/// What stands where adbd would, for the measurements.
#[derive(Clone, Copy)]
enum Behind {
    /// Reads everything, then closes.
    Sink,
    /// Writes without end and reads nothing.
    Stall,
}

/// Answers the probe (24 bytes in, an AUTH out), then does as `b` says.
fn plain_adbd(b: Behind) -> std::net::SocketAddr {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    thread::spawn(move || {
        for c in l.incoming() {
            let Ok(mut c) = c else { return };
            thread::spawn(move || {
                let mut hello = [0u8; 24];
                if c.read_exact(&mut hello).is_err() {
                    return;
                }
                let auth =
                    buddy_fake::adbwire::Packet::new(buddy_fake::adbwire::AUTH, 1, 0, &[7; 20]);
                if c.write_all(&auth.encode()).is_err() || c.read_exact(&mut hello).is_err() {
                    return;
                }
                let mut buf = vec![0u8; 1 << 16];
                match b {
                    Behind::Sink => while matches!(c.read(&mut buf), Ok(n) if n > 0) {},
                    Behind::Stall => while c.write_all(&buf).is_ok() {},
                }
            });
        }
    });
    addr
}

/// The relay with its listener, no adb server in front.
fn bare_relay(w: &World, window: u32) -> (RelayHost, Listener) {
    let listener = Listener::bind(PeerPolicy::SameUser).unwrap();
    let cfg = RelayConfig {
        window,
        gate: Some(listener.gate.clone()),
        ..w.config()
    };
    let (host, _) = carrier::start(w.session(), cfg, listener.accepted().clone()).unwrap();
    (host, listener)
}

/// Throughput and CPU against the direct path, and memory per session at the
/// limits. Run by hand, in release:
/// `cargo test --release --test relay_e2e measure -- --ignored --nocapture`
#[test]
#[ignore = "a measurement, run by hand"]
fn measure() {
    let size = 192usize << 20;
    let data = bytes(size, 9);
    let dir = scratch("measure");
    let file = local(&dir, "m.bin", &data);
    for window in [256 * 1024u32, 1 << 20] {
        let w = World::new();
        let up = w
            .try_up(RelayConfig {
                window,
                ..w.config()
            })
            .unwrap();
        let relayed = w.device(&up);
        let id = w
            .adb
            .devices(&Ctl::timeout(10 * SEC))
            .unwrap()
            .into_iter()
            .find(|d| d.serial == "usb-phone")
            .unwrap()
            .transport_id;
        let t = Transport {
            serial: "usb-phone".into(),
            transport_id: id,
        };
        let direct = Device::open(&w.adb, &t, &Ctl::timeout(30 * SEC)).unwrap();
        for (name, dev) in [("direct", &direct), ("relay", &relayed)] {
            for op in ["push", "pull"] {
                let to = scratch("m");
                let (c0, t0) = (cpu(), Instant::now());
                if op == "push" {
                    push(dev, &file, &mut |_| {}).unwrap();
                } else {
                    pull(dev, "/sdcard/Download/m.bin", &to).unwrap();
                }
                let (c, took) = (cpu() - c0, t0.elapsed());
                println!(
                    "window {window} {name} {op}: {:.0} MiB/s, {:.2} CPU s per GiB",
                    (size >> 20) as f64 / took.as_secs_f64(),
                    c.as_secs_f64() * 1024.0 / (size >> 20) as f64,
                );
                let _ = std::fs::remove_dir_all(to);
            }
        }
    }
    // the bytes alone, no fake phone behind them: a socket to a socket,
    // directly and through the relay (both of its halves and the two sealed
    // directions are in this process)
    for window in [256 * 1024u32, 1 << 20] {
        let w = World::new();
        let total = 1usize << 30;
        let sink = plain_adbd(Behind::Sink);
        w.relay.set_adbd(sink);
        let (host, listener) = bare_relay(&w, window);
        for (name, to) in [("direct", sink), ("relay", listener.addr())] {
            listener.gate.connection_ended();
            listener.gate.open_window(Instant::now());
            let mut c = std::net::TcpStream::connect(to).unwrap();
            let chunk = vec![3u8; 1 << 16];
            let (c0, t0) = (cpu(), Instant::now());
            if name == "direct" {
                // (the sink answers the probe first)
                c.write_all(&[0; 24]).unwrap();
                c.read_exact(&mut [0u8; 44]).unwrap();
                c.write_all(&[0; 24]).unwrap();
            }
            for _ in 0..total / chunk.len() {
                c.write_all(&chunk).unwrap();
            }
            c.shutdown(std::net::Shutdown::Write).unwrap();
            // (the sink closes once it has read the end)
            let _ = c.read_to_end(&mut Vec::new());
            let (used, took) = (cpu() - c0, t0.elapsed());
            println!(
                "window {window} raw {name}: {:.0} MiB/s, {:.2} CPU s per GiB",
                (total >> 20) as f64 / took.as_secs_f64(),
                used.as_secs_f64(),
            );
        }
        drop(host);
    }
    // memory: four streams, the largest window, nothing read at either end
    let w = World::new();
    let before_up = rss_kib();
    let (host, listener) = bare_relay(&w, 1 << 20);
    let idle = rss_kib();
    w.relay.set_adbd(plain_adbd(Behind::Stall));
    let feeders: Vec<_> = (0..4)
        .map(|_| {
            listener.gate.connection_ended();
            listener.gate.open_window(Instant::now());
            let c = std::net::TcpStream::connect(listener.addr()).unwrap();
            let mut w = c.try_clone().unwrap();
            thread::spawn(move || {
                let b = vec![1u8; 1 << 16];
                while w.write_all(&b).is_ok() {}
            });
            c
        })
        .collect();
    // (until what is held stops growing)
    let mut last = (0, 0);
    loop {
        thread::sleep(SEC);
        let now = (host.held_cost(), w.relay.held_cost());
        if now == last && now.1 > 0 {
            break;
        }
        last = now;
    }
    println!(
        "4 streams, window 1 MiB, stalled: computer holds {} KiB, phone {} KiB (bound {} KiB each); \
         process: session {} KiB, the four stalled streams {} KiB",
        last.0 >> 10,
        last.1 >> 10,
        (4 * (1u64 << 20) * 2) >> 10,
        idle.saturating_sub(before_up),
        rss_kib().saturating_sub(idle),
    );
    drop(feeders);
    drop(host);
}
