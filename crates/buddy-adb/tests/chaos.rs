//! Flaky connections at the wire: the chaos proxy between the client and
//! the fake adb server (latency, trickle, cuts mid-frame, half-open peers,
//! a hung or restarted server) and unplugs in the fake. Every test runs
//! within a time budget (a hang fails it) and checks that no thread or
//! descriptor is left over.

use std::time::{Duration, Instant};

use buddy_adb::{Adb, AdbError, Cancel, Ctl, Features, Server, Sync, Transport, shell};
use buddy_fake::chaos::{ChaosProxy, Cut, Dir, Faults, Probe, eventually, serial, within};
use buddy_fake::{FakeServer, Phone, tree};

/// Runs `f` alone, within `budget`, then checks for leaks.
fn chaos(budget: Duration, f: impl FnOnce() + Send + 'static) {
    let _g = serial();
    let before = Probe::now();
    within(budget, f);
    before.settles(1, Duration::from_secs(5)).unwrap();
}

fn adb(addr: std::net::SocketAddr) -> Adb {
    Adb::new(Server::new(addr).unwrap())
}

fn t(serial: &str, id: u64) -> Transport {
    Transport {
        serial: serial.into(),
        transport_id: Some(id),
    }
}

fn features(adb: &Adb, t: &Transport) -> Features {
    adb.features(t, &Ctl::timeout(Duration::from_secs(5)))
        .unwrap()
}

fn big(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i * 7 + i / 251) as u8).collect()
}

/// Closes the fake's connections so its threads end before the leak check.
fn close(f: FakeServer) {
    f.close_streams(None);
    drop(f);
}

// --- cuts ---------------------------------------------------------------

/// BUG-01: a shell v2 stream that ends without its exit packet (the cable
/// pulled, the server restarted, adbd killed) is read as "the command
/// ended with status -1" - with the output so far as if it were all of
/// it. Callers that use `run` (not `run_ok`) take the truncated output as
/// the command's whole answer; the CA overlay takes "no BUDDY-CA-START
/// seen" as "su did not run the script" (BUG-04).
#[test]
fn a_shell_cut_before_its_exit_is_a_connection_error() {
    chaos(Duration::from_secs(20), || {
        let f = FakeServer::start();
        let id = f.add_phone("CUT1", Phone::new("Pixel"));
        let a = adb(f.addr);
        let tr = t("CUT1", id);
        let feat = features(&a, &tr);
        assert!(feat.shell_v2);
        let f2 = std::sync::Arc::new(f);
        let f3 = f2.clone();
        let unplug = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            f3.unplug(id);
        });
        let r = shell::run(
            &a,
            &tr,
            &feat,
            b"echo first; sleep 3; echo second",
            &Ctl::timeout(Duration::from_secs(10)),
            1 << 20,
        );
        unplug.join().unwrap();
        close(std::sync::Arc::try_unwrap(f2).ok().unwrap());
        match r {
            Err(e) => assert!(
                e.is_connection() || matches!(e, AdbError::Protocol(_)),
                "{e:?}"
            ),
            Ok(o) => panic!(
                "a cut stream read as an ended command: status {}, stdout {:?}",
                o.status,
                o.stdout_text()
            ),
        }
    });
}

/// BUG-01, fixed: the cut shell is AdbError::Lost ("unknown"), never a
/// status - and what came before the cut was still handed on.
#[test]
fn a_cut_shell_is_lost_and_keeps_what_came_before() {
    chaos(Duration::from_secs(20), || {
        let f = FakeServer::start();
        let id = f.add_phone("CUT2", Phone::new("Pixel"));
        let a = adb(f.addr);
        let tr = t("CUT2", id);
        let feat = features(&a, &tr);
        let f2 = std::sync::Arc::new(f);
        let f3 = f2.clone();
        let unplug = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            f3.unplug(id);
        });
        let mut seen = Vec::new();
        let r = shell::run_streaming(
            &a,
            &tr,
            &feat,
            b"echo first; sleep 3; echo second",
            &Ctl::timeout(Duration::from_secs(10)),
            &mut |_, d| {
                seen.extend_from_slice(d);
                true
            },
        );
        unplug.join().unwrap();
        close(std::sync::Arc::try_unwrap(f2).ok().unwrap());
        assert!(matches!(r, Err(AdbError::Lost(_))), "{r:?}");
        assert!(r.unwrap_err().is_connection());
        assert_eq!(seen, b"first\n");
    });
}

/// A file pull whose stream is cut mid-DATA (FIN: a truncated frame, or
/// RST) fails; it is never a short file reported as whole.
#[test]
fn a_pull_cut_mid_frame_fails_for_fin_and_rst() {
    chaos(Duration::from_secs(30), || {
        for how in [Cut::Fin, Cut::Rst] {
            let f = FakeServer::start();
            let mut p = Phone::new("Pixel");
            let data = big(3 * 1024 * 1024 + 17);
            p.files = tree(&[(b"/sdcard/big.bin", &data)]);
            let id = f.add_phone("SYNC1", p);
            let px = ChaosProxy::start(f.addr);
            let a = adb(px.addr);
            let tr = t("SYNC1", id);
            let feat = features(&a, &tr);
            // the sync stream: cut 100 kB into the answer (inside a DATA)
            px.set(Faults {
                cut_after: Some((Dir::Down, 100_003, how)),
                ..Faults::default()
            });
            let mut s = Sync::open(&a, &tr, &feat, &Ctl::stall(Duration::from_secs(5))).unwrap();
            let mut out = Vec::new();
            let r = s.recv(b"/sdcard/big.bin", &mut out, &mut |_| {});
            assert!(r.is_err(), "{how:?}: a cut pull ended Ok({:?})", r);
            assert!(!s.usable(), "the broken stream is not used again");
            assert!(out.len() < data.len());
            drop(s);
            drop(px);
            close(f);
        }
    });
}

/// RST and FIN in the middle of the server's OKAY/length header.
#[test]
fn a_cut_inside_a_status_or_length_is_an_error() {
    chaos(Duration::from_secs(20), || {
        for n in [1u64, 2, 3, 5, 6] {
            for how in [Cut::Fin, Cut::Rst] {
                let f = FakeServer::start();
                f.add_phone("H1", Phone::new("Pixel"));
                let px = ChaosProxy::start(f.addr);
                px.set(Faults {
                    cut_after: Some((Dir::Down, n, how)),
                    ..Faults::default()
                });
                let r = adb(px.addr).devices(&Ctl::timeout(Duration::from_secs(3)));
                assert!(r.is_err(), "cut after {n} ({how:?}): {r:?}");
                drop(px);
                close(f);
            }
        }
    });
}

// --- half-open, trickle, latency -----------------------------------------

/// A peer that vanishes (no FIN, no RST): a command with a deadline ends at
/// its deadline, a transfer at its stall limit - never later.
#[test]
fn a_half_open_peer_ends_at_the_deadline_or_the_stall_limit() {
    chaos(Duration::from_secs(30), || {
        let f = FakeServer::start();
        let mut p = Phone::new("Pixel");
        p.files = tree(&[(b"/sdcard/big.bin", &big(4 << 20))]);
        let id = f.add_phone("HO1", p);
        let px = ChaosProxy::start(f.addr);
        let a = adb(px.addr);
        let tr = t("HO1", id);
        let feat = features(&a, &tr);
        // a command: half-open once the request went
        px.set(Faults {
            cut_after: Some((Dir::Down, 4, Cut::HalfOpen)),
            ..Faults::default()
        });
        let t0 = Instant::now();
        let r = shell::run(
            &a,
            &tr,
            &feat,
            b"echo x",
            &Ctl::timeout(Duration::from_secs(2)),
            1024,
        );
        assert_eq!(r, Err(AdbError::Timeout));
        assert!(
            t0.elapsed() < Duration::from_millis(2600),
            "{:?}",
            t0.elapsed()
        );
        // a transfer: half-open after 200 kB
        px.set(Faults {
            cut_after: Some((Dir::Down, 200_000, Cut::HalfOpen)),
            ..Faults::default()
        });
        let mut s = Sync::open(&a, &tr, &feat, &Ctl::stall(Duration::from_secs(2))).unwrap();
        let t0 = Instant::now();
        let r = s.recv(b"/sdcard/big.bin", &mut std::io::sink(), &mut |_| {});
        assert_eq!(r, Err(AdbError::Timeout));
        let took = t0.elapsed();
        assert!(took < Duration::from_millis(2800), "{took:?}");
        drop(s);
        drop(px);
        close(f);
    });
}

/// A slowloris server (one byte every 100 ms) cannot stretch a 1 s query.
#[test]
fn a_trickling_server_cannot_stretch_a_deadline() {
    chaos(Duration::from_secs(20), || {
        let f = FakeServer::start();
        for i in 0..20 {
            f.add_phone(&format!("TR{i:02}"), Phone::new("Pixel"));
        }
        let px = ChaosProxy::start(f.addr);
        px.set(Faults {
            trickle: Some(Duration::from_millis(100)),
            trickle_dir: Some(Dir::Down),
            ..Faults::default()
        });
        let t0 = Instant::now();
        let r = adb(px.addr).devices(&Ctl::timeout(Duration::from_secs(1)));
        assert_eq!(r, Err(AdbError::Timeout));
        assert!(
            t0.elapsed() < Duration::from_millis(1500),
            "{:?}",
            t0.elapsed()
        );
        drop(px);
        close(f);
    });
}

/// 300 ms latency with 300 ms jitter, every 7th chunk stalled 400 ms (a
/// lost packet), 512 KiB/s: a 2 MiB pull and a push arrive byte-exact.
#[test]
fn a_slow_lossy_link_still_moves_files_exactly() {
    // (the budget and the stall limit leave room for a loaded runner: the
    // point is the exact bytes, not the speed)
    chaos(Duration::from_secs(180), || {
        let f = FakeServer::start();
        let data = big(2 << 20);
        let mut p = Phone::new("Pixel");
        p.files = tree(&[(b"/sdcard/big.bin", &data)]);
        let id = f.add_phone("SLOW1", p);
        let px = ChaosProxy::start(f.addr);
        let a = adb(px.addr);
        let tr = t("SLOW1", id);
        let feat = features(&a, &tr);
        px.set(Faults {
            latency: Duration::from_millis(300),
            jitter: Duration::from_millis(300),
            bandwidth: Some(512 * 1024),
            stall_every: Some((7, Duration::from_millis(400))),
            ..Faults::default()
        });
        let ctl = Ctl::stall(Duration::from_secs(30));
        let mut s = Sync::open(&a, &tr, &feat, &ctl).unwrap();
        let mut got = Vec::new();
        let n = s.recv(b"/sdcard/big.bin", &mut got, &mut |_| {}).unwrap();
        assert_eq!(n as usize, data.len());
        assert!(got == data, "the pulled bytes differ");
        let up = big(700_001);
        s.send(
            b"/sdcard/up.bin",
            0o644,
            1_700_000_000,
            &mut &up[..],
            &mut |_| {},
        )
        .unwrap();
        s.quit();
        let back = f.phone(id).lock().unwrap().files[&b"/sdcard/up.bin".to_vec()].clone();
        match back {
            buddy_fake::Node::File { data, .. } => assert!(data == up, "the pushed bytes differ"),
            n => panic!("{n:?}"),
        }
        drop(px);
        close(f);
    });
}

// --- the server: down, hung, restarted ------------------------------------

/// No server: refused at once; a server that accepts and never answers:
/// the 5 s host query ends at 5 s.
#[test]
fn a_dead_or_hung_server_is_said_in_time() {
    chaos(Duration::from_secs(20), || {
        let f = FakeServer::start();
        let px = ChaosProxy::start(f.addr);
        px.set(Faults {
            refuse: true,
            ..Faults::default()
        });
        let t0 = Instant::now();
        let r = adb(px.addr).devices(&Ctl::timeout(Duration::from_secs(5)));
        assert!(r.is_err(), "{r:?}");
        assert!(t0.elapsed() < Duration::from_secs(1));
        px.set(Faults {
            blackhole: true,
            ..Faults::default()
        });
        let t0 = Instant::now();
        let r = adb(px.addr).devices(&Ctl::timeout(Duration::from_secs(2)));
        assert_eq!(r, Err(AdbError::Timeout));
        assert!(t0.elapsed() < Duration::from_millis(2500));
        drop(px);
        close(f);
    });
}

/// BUG-02: the device list follows the server with no deadline and no
/// liveness check (`track_devices` switches to "until cancelled"). A
/// server that hangs (stopped, wedged on a USB call) - or whose socket goes
/// half-open - is never noticed: the list stays as it was, phones are
/// shown ready, and every action times out one by one.
#[test]
fn a_hung_server_ends_the_device_list_in_bounded_time() {
    chaos(Duration::from_secs(50), || {
        let f = FakeServer::start();
        f.add_phone("HUNG1", Phone::new("Pixel"));
        let px = ChaosProxy::start(f.addr);
        let a = adb(px.addr);
        let cancel = Cancel::new();
        let c2 = cancel.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let h = std::thread::spawn(move || {
            a.track_devices(
                &Ctl::timeout(Duration::from_secs(5)).with_cancel(&c2),
                |l| tx.send(l.len()).is_ok(),
            )
        });
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(1));
        // the server hangs: its sockets stay, nothing comes any more - and a
        // new connection is taken but never answered (as a stopped server's
        // listen backlog does)
        px.set(Faults {
            blackhole: true,
            ..Faults::default()
        });
        px.cut_all(Cut::HalfOpen);
        let t0 = std::time::Instant::now();
        // (the watchdog's bound: the next probe, then its misses - a second
        // apart - each waiting out its deadline; and some room)
        use buddy_adb::host::{PROBE_DEADLINE, PROBE_EVERY, PROBE_MISSES};
        let bound = PROBE_EVERY
            + PROBE_DEADLINE * PROBE_MISSES
            + Duration::from_secs(PROBE_MISSES as u64 - 1)
            + Duration::from_secs(3);
        let ended = eventually(bound + Duration::from_secs(5), || h.is_finished());
        cancel.cancel();
        let r = h.join().unwrap();
        drop(px);
        close(f);
        assert!(ended, "the device list never noticed the hung server");
        // said as the server not answering, within the watchdog's bound
        assert!(matches!(r, Err(AdbError::NoServer(_))), "{r:?}");
        assert!(t0.elapsed() < bound, "{:?} (bound {bound:?})", t0.elapsed());
    });
}

/// A restart: the list ends (cleanly), transport ids start again at 1 -
/// a transport kept from before names another phone, and `still_same`
/// refuses it.
#[test]
fn a_server_restart_ends_the_list_and_old_transports_are_refused() {
    chaos(Duration::from_secs(20), || {
        let f = FakeServer::start();
        let a_id = f.add_phone("PHONE_A", Phone::new("A"));
        let b_id = f.add_phone("PHONE_B", Phone::new("B"));
        f.remove(a_id);
        let a_id = f.add_phone("PHONE_A", Phone::new("A"));
        assert_eq!((b_id, a_id), (2, 3));
        let a = adb(f.addr);
        let cancel = Cancel::new();
        let c2 = cancel.clone();
        let a2 = a.clone();
        let h = std::thread::spawn(move || {
            a2.track_devices(
                &Ctl::timeout(Duration::from_secs(5)).with_cancel(&c2),
                |_| true,
            )
        });
        std::thread::sleep(Duration::from_millis(300));
        let ids = f.restart();
        assert_eq!(ids, vec![1, 2]);
        assert!(eventually(Duration::from_secs(3), || h.is_finished()));
        assert_eq!(h.join().unwrap(), Ok(()));
        // B was 2 and is 1 now; A was 3; 2 is A now: the old "B at 2" is
        // refused, never served by A
        let old_b = t("PHONE_B", b_id);
        assert!(matches!(
            a.still_same(&old_b, &Ctl::timeout(Duration::from_secs(2))),
            Err(AdbError::Refused(_))
        ));
        cancel.cancel();
        close(f);
    });
}

/// Unplug: open streams to the phone end at once (an error or an end,
/// never a hang - even a stream that never ends by itself), and a new open
/// is refused ("device not found").
#[test]
fn an_unplug_ends_every_stream_to_the_phone() {
    chaos(Duration::from_secs(20), || {
        let f = FakeServer::start();
        let id = f.add_phone("UP1", Phone::new("Pixel"));
        let a = adb(f.addr);
        let tr = t("UP1", id);
        let feat = features(&a, &tr);
        let (a2, tr2, feat2) = (a.clone(), tr.clone(), feat.clone());
        // `yes`: endless output, read slowly (the phone waits on us)
        let h = std::thread::spawn(move || {
            shell::run_streaming(
                &a2,
                &tr2,
                &feat2,
                b"yes",
                &Ctl::until_cancelled(),
                &mut |_, _| {
                    std::thread::sleep(Duration::from_millis(5));
                    true
                },
            )
        });
        assert!(eventually(Duration::from_secs(3), || f.open_streams(id) > 0));
        std::thread::sleep(Duration::from_millis(200));
        let t0 = Instant::now();
        f.unplug(id);
        assert!(
            eventually(Duration::from_secs(5), || h.is_finished()),
            "a stream to an unplugged phone still runs"
        );
        let r = h.join().unwrap();
        assert!(r.is_err(), "{r:?}");
        assert!(t0.elapsed() < Duration::from_secs(5));
        let r = a.open(&tr, b"sync:", &Ctl::timeout(Duration::from_secs(2)));
        assert!(matches!(r, Err(AdbError::NotFound(_))), "{:?}", r.err());
        close(f);
    });
}

/// Review 4, N4-L14: the watchdog's probes run in the caller's job scope.
/// A job cancelled while a probe hangs on a stopped server ends at once -
/// not when the probe's own deadline runs out (a Ctl built on another
/// thread, outside the scope, never saw the job's cancel).
#[test]
fn a_job_cancel_ends_the_device_list_while_a_probe_hangs() {
    use buddy_adb::ctl::{Scope, with_scope};
    chaos(Duration::from_secs(30), || {
        let f = FakeServer::start();
        f.add_phone("SCOPE1", Phone::new("Pixel"));
        let px = ChaosProxy::start(f.addr);
        let a = adb(px.addr);
        let job = Cancel::new();
        let scope = Scope {
            cancel: job.clone(),
            deadline: None,
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let h = std::thread::spawn(move || {
            with_scope(scope, || {
                // (the caller's own token: not the job's)
                a.track_devices(&Ctl::timeout(Duration::from_secs(5)), |l| {
                    tx.send(l.len()).is_ok()
                })
            })
        });
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(1));
        // new connections are taken but never answered: the first probe
        // (after PROBE_EVERY) hangs for up to its PROBE_DEADLINE
        px.set(Faults {
            blackhole: true,
            ..Faults::default()
        });
        std::thread::sleep(buddy_adb::host::PROBE_EVERY + Duration::from_millis(500));
        assert!(!h.is_finished(), "the list ended before the job's cancel");
        let t0 = Instant::now();
        job.cancel();
        let ended = eventually(Duration::from_secs(5), || h.is_finished());
        let took = t0.elapsed();
        let r = h.join().unwrap();
        drop(px);
        close(f);
        assert!(ended);
        assert!(matches!(r, Err(AdbError::Cancelled)), "{r:?}");
        assert!(
            took < Duration::from_millis(500),
            "the job's cancel waited for the probe's deadline: {took:?}"
        );
    });
}
