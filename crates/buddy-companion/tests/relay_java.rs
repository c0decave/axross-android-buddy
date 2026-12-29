//! The Rust relay against the companion's Java `RelayMux`, over TCP on
//! loopback: both roles, windows from the smallest to the largest, half-close,
//! resets, the phone's end words. Optional: it needs a JDK (`javac`, `java`)
//! and the companion's sources, named by AXROSS_COMPANION_SRC (the checkout's
//! folder). Without them the tests are ignored.
//!
//!   AXROSS_COMPANION_SRC=<checkout> cargo test -p axross-buddy-companion \
//!       --test relay_java -- --ignored
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use buddy_companion::relay::codec::{First, RstCode};
use buddy_companion::relay::enable::Agreed;
use buddy_companion::relay::host::{Carrier, Connector, HostConfig, OnCnxn, RelayHost};
use buddy_companion::relay::listener::Accepted;
use buddy_companion::relay::peer::Checked;
use buddy_companion::relay::sock;
use crossbeam_channel::{Sender, unbounded};

struct TcpCarrier {
    r: Mutex<TcpStream>,
    w: Mutex<TcpStream>,
    raw: TcpStream,
}
impl TcpCarrier {
    fn new(s: TcpStream) -> Arc<TcpCarrier> {
        s.set_nodelay(true).unwrap();
        Arc::new(TcpCarrier {
            r: Mutex::new(s.try_clone().unwrap()),
            w: Mutex::new(s.try_clone().unwrap()),
            raw: s,
        })
    }
}
impl Carrier for TcpCarrier {
    fn send(&self, f: &[u8]) -> std::io::Result<()> {
        let mut w = self.w.lock().unwrap();
        let mut v = (f.len() as u32).to_be_bytes().to_vec();
        v.extend_from_slice(f);
        w.write_all(&v)
    }
    fn recv(&self) -> std::io::Result<Vec<u8>> {
        let mut r = self.r.lock().unwrap();
        let mut l = [0u8; 4];
        r.read_exact(&mut l)?;
        let n = u32::from_be_bytes(l) as usize;
        assert!(n < 1 << 20, "frame too large {n}");
        let mut b = vec![0u8; n];
        r.read_exact(&mut b)?;
        Ok(b)
    }
    fn close(&self) {
        let _ = self.raw.shutdown(Shutdown::Both);
    }
}

fn pattern(n: usize, salt: usize) -> Vec<u8> {
    (0..n)
        .map(|i| (i.wrapping_mul(131).wrapping_add(salt * 7919) >> 3) as u8)
        .collect()
}

#[derive(Clone, Copy)]
enum Adbd {
    Echo,
    Slow,
}
struct Fake {
    addr: SocketAddr,
    received: Arc<AtomicU64>,
    resets: Arc<AtomicU64>,
    eofs: Arc<AtomicU64>,
}
fn fake(kind: Adbd) -> Fake {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let f = Fake {
        addr,
        received: Default::default(),
        resets: Default::default(),
        eofs: Default::default(),
    };
    let (rc, rs, ef) = (f.received.clone(), f.resets.clone(), f.eofs.clone());
    thread::spawn(move || {
        for c in l.incoming() {
            let Ok(mut c) = c else { return };
            let (rc, rs, ef) = (rc.clone(), rs.clone(), ef.clone());
            thread::spawn(move || {
                let mut b = vec![0u8; 8192];
                loop {
                    match c.read(&mut b) {
                        Ok(0) => {
                            ef.fetch_add(1, Ordering::SeqCst);
                            return;
                        }
                        Ok(k) => {
                            rc.fetch_add(k as u64, Ordering::SeqCst);
                            match kind {
                                Adbd::Echo => {
                                    if c.write_all(&b[..k]).is_err() {
                                        rs.fetch_add(1, Ordering::SeqCst);
                                        return;
                                    }
                                }
                                Adbd::Slow => thread::sleep(Duration::from_millis(2)),
                            }
                        }
                        Err(_) => {
                            rs.fetch_add(1, Ordering::SeqCst);
                            return;
                        }
                    }
                }
            });
        }
    });
    f
}

const NEEDS: &str = "set AXROSS_COMPANION_SRC to the companion's checkout";

/// Compiles the peer once, with the companion's classes it uses.
fn classes() -> &'static PathBuf {
    static OUT: OnceLock<PathBuf> = OnceLock::new();
    OUT.get_or_init(|| {
        let src = PathBuf::from(std::env::var_os("AXROSS_COMPANION_SRC").expect(NEEDS))
            .join("android/app/src/main/java");
        assert!(src.is_dir(), "{NEEDS}: no {}", src.display());
        let out = std::env::temp_dir().join(format!("relay-java-{}", std::process::id()));
        let peer = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/java/RelayPeer.java");
        let status = Command::new("javac")
            .arg("-d")
            .arg(&out)
            .arg("-sourcepath")
            .arg(&src)
            .arg(peer)
            .status()
            .expect("javac");
        assert!(status.success(), "javac failed");
        out
    })
}

fn spawn_java(mode: &str, carrier: u16, adbd: u16, window: u32) -> Child {
    Command::new("java")
        .arg("-cp")
        .arg(classes())
        .args([
            "RelayPeer",
            mode,
            &carrier.to_string(),
            &adbd.to_string(),
            &window.to_string(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("java")
}

fn read_line(c: &mut Child) -> String {
    let o = c.stdout.as_mut().unwrap();
    let mut s = String::new();
    let mut b = [0u8; 1];
    while o.read_exact(&mut b).is_ok() {
        if b[0] == b'\n' {
            break;
        }
        s.push(b[0] as char);
    }
    s
}
fn agreed(window: u32) -> Agreed {
    Agreed {
        max_streams: 4,
        silence: Duration::from_secs(10),
        window,
    }
}
fn client_into(tx: &Sender<Accepted>) -> TcpStream {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
    let (s, peer) = l.accept().unwrap();
    tx.send(Accepted {
        stream: s,
        peer,
        checked: Checked::Unchecked("t"),
    })
    .unwrap();
    c
}

/// echo a pattern through: writer thread and reader compare, returns time
fn push_echo(mut c: TcpStream, n: usize, salt: usize) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let data = pattern(n, salt);
        let mut w = c.try_clone().unwrap();
        let d2 = data.clone();
        let t = thread::spawn(move || {
            for ch in d2.chunks(37_001) {
                w.write_all(ch).unwrap();
            }
            w.shutdown(Shutdown::Write).unwrap();
        });
        c.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
        let mut got = Vec::with_capacity(n);
        let mut b = vec![0u8; 65536];
        loop {
            match c.read(&mut b) {
                Ok(0) => break,
                Ok(k) => got.extend_from_slice(&b[..k]),
                Err(e) => panic!("read {e} after {}", got.len()),
            }
        }
        t.join().unwrap();
        assert_eq!(got.len(), data.len(), "length");
        assert!(got == data, "content differs");
    })
}

fn run_computer(window: u32, mb: usize, conns: usize) {
    let adbd = fake(Adbd::Echo);
    let cl = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut j = spawn_java(
        "phone",
        cl.local_addr().unwrap().port(),
        adbd.addr.port(),
        window,
    );
    let (s, _) = cl.accept().unwrap();
    assert_eq!(read_line(&mut j), "READY");
    let (tx, rx) = unbounded();
    let host = RelayHost::computer(
        TcpCarrier::new(s),
        HostConfig {
            agreed: agreed(window),
            adbd_port: 5555,
            on_cnxn: OnCnxn::Warn,
            gate: None,
        },
        rx,
    );
    let t0 = Instant::now();
    let mut hs = vec![];
    for i in 0..conns {
        hs.push(push_echo(client_into(&tx), mb << 20, i));
    }
    for h in hs {
        h.join().unwrap();
    }
    eprintln!(
        "window {window}: {conns}x{mb} MiB echoed in {:?}",
        t0.elapsed()
    );
    // a reset in the middle: the adbd sees a reset/eof; the next connection works
    let mut c = client_into(&tx);
    c.write_all(&pattern(300_000, 99)).unwrap();
    sock::abort(&c);
    drop(c);
    let end = Instant::now() + Duration::from_secs(10);
    while adbd.resets.load(Ordering::SeqCst) + adbd.eofs.load(Ordering::SeqCst) < (conns as u64 + 1)
        && Instant::now() < end
    {
        thread::sleep(Duration::from_millis(50));
    }
    push_echo(client_into(&tx), 200_000, 5).join().unwrap();
    assert!(host.is_running(), "session survived the reset");
    host.stop();
    let _ = j.wait();
}

#[test]
#[ignore = "needs a JDK and the companion's sources (AXROSS_COMPANION_SRC)"]
fn computer_rust_phone_java_small_window() {
    run_computer(16 * 1024, 2, 4);
}
#[test]
#[ignore = "needs a JDK and the companion's sources (AXROSS_COMPANION_SRC)"]
fn computer_rust_phone_java_default_window() {
    run_computer(256 * 1024, 4, 3);
}

/// Credit edge: a slow adbd, one big upload, count is exact
#[test]
#[ignore = "needs a JDK and the companion's sources (AXROSS_COMPANION_SRC)"]
fn slow_adbd_credit_edge() {
    for window in [16 * 1024u32, 65536] {
        let adbd = fake(Adbd::Slow);
        let cl = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut j = spawn_java(
            "phone",
            cl.local_addr().unwrap().port(),
            adbd.addr.port(),
            window,
        );
        let (s, _) = cl.accept().unwrap();
        assert_eq!(read_line(&mut j), "READY");
        let (tx, rx) = unbounded();
        let host = RelayHost::computer(
            TcpCarrier::new(s),
            HostConfig {
                agreed: agreed(window),
                adbd_port: 5555,
                on_cnxn: OnCnxn::Warn,
                gate: None,
            },
            rx,
        );
        let mut c = client_into(&tx);
        let n = 1_000_000usize;
        let t0 = Instant::now();
        c.write_all(&pattern(n, 3)).unwrap();
        c.shutdown(Shutdown::Write).unwrap();
        // wait for fin to reach adbd
        let end = Instant::now() + Duration::from_secs(60);
        while adbd.eofs.load(Ordering::SeqCst) < 1 && Instant::now() < end {
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(adbd.received.load(Ordering::SeqCst), n as u64);
        eprintln!(
            "slow adbd window {window}: {n} bytes in {:?}; held_cost {}",
            t0.elapsed(),
            host.held_cost()
        );
        host.stop();
        let _ = j.wait();
    }
}

/// Rust phone half, Java computer.
#[test]
#[ignore = "needs a JDK and the companion's sources (AXROSS_COMPANION_SRC)"]
fn phone_rust_computer_java() {
    let window = 64 * 1024;
    let adbd = fake(Adbd::Echo);
    let cl = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut j = spawn_java("computer", cl.local_addr().unwrap().port(), 0, window);
    let (s, _) = cl.accept().unwrap();
    let a = adbd.addr;
    let conn: Connector = Box::new(move |_p| {
        TcpStream::connect_timeout(&a, Duration::from_secs(2))
            .map(|s| (s, First::Auth))
            .map_err(|e| (RstCode::Refused, e.to_string()))
    });
    let phone = RelayHost::phone(TcpCarrier::new(s), agreed(window), conn);
    let l = read_line(&mut j);
    let port: u16 = l.strip_prefix("LISTEN ").unwrap().parse().unwrap();
    let mut hs = vec![];
    for i in 0..4 {
        let c = TcpStream::connect(("127.0.0.1", port)).unwrap();
        hs.push(push_echo(c, 3 << 20, i));
    }
    for h in hs {
        h.join().unwrap();
    }
    // reset from the java side's client
    let c = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut cw = c.try_clone().unwrap();
    cw.write_all(&pattern(200_000, 1)).unwrap();
    sock::abort(&c);
    drop(c);
    drop(cw);
    thread::sleep(Duration::from_millis(500));
    push_echo(TcpStream::connect(("127.0.0.1", port)).unwrap(), 100_000, 9)
        .join()
        .unwrap();
    assert!(phone.is_running());
    phone.stop();
    let _ = j.wait();
}

#[test]
#[ignore = "needs a JDK and the companion's sources (AXROSS_COMPANION_SRC)"]
fn the_phones_word_reaches_the_host_through_the_java_mux() {
    use buddy_companion::relay::end::EndReason;
    for word in [
        "stopped_by_user",
        "switched_off",
        "forgotten",
        "fgs_timeout",
        "notifications_off",
        "shutdown",
        "something_new",
    ] {
        let window = 64 * 1024;
        let adbd = fake(Adbd::Echo);
        let cl = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut j = spawn_java(
            "phone",
            cl.local_addr().unwrap().port(),
            adbd.addr.port(),
            window,
        );
        let (s, _) = cl.accept().unwrap();
        assert_eq!(read_line(&mut j), "READY");
        let (tx, rx) = unbounded();
        let host = RelayHost::computer(
            TcpCarrier::new(s),
            HostConfig {
                agreed: agreed(window),
                adbd_port: 5555,
                on_cnxn: OnCnxn::Warn,
                gate: None,
            },
            rx,
        );
        let mut c = client_into(&tx);
        c.write_all(&pattern(100_000, 1)).unwrap();
        let mut b = vec![0u8; 100_000];
        c.read_exact(&mut b).unwrap();
        j.stdin
            .as_mut()
            .unwrap()
            .write_all(format!("stop {word}\n").as_bytes())
            .unwrap();
        j.stdin.as_mut().unwrap().flush().unwrap();
        c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let r = c.read(&mut b);
        let reset = matches!(&r, Err(e) if matches!(e.kind(), std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted));
        let end = host.wait();
        eprintln!(
            "{word}: client read {r:?} reset={reset}; end {:?} reason {:?}",
            end.cause, end.reason
        );
        assert!(reset, "client must see a reset");
        let want = EndReason::parse(word);
        assert_eq!(end.reason, Some(want), "{word}");
        let _ = j.wait();
    }
}

/// Credit edges: tiny writes (cost floor 256), sizes around the frame and floor
/// limits, both directions, then many resets mid-transfer on the same session.
#[test]
#[ignore = "needs a JDK and the companion's sources (AXROSS_COMPANION_SRC)"]
fn tiny_writes_and_reset_storm() {
    for window in [16 * 1024u32, 1 << 20] {
        let adbd = fake(Adbd::Echo);
        let cl = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut j = spawn_java(
            "phone",
            cl.local_addr().unwrap().port(),
            adbd.addr.port(),
            window,
        );
        let (s, _) = cl.accept().unwrap();
        assert_eq!(read_line(&mut j), "READY");
        let (tx, rx) = unbounded();
        let host = RelayHost::computer(
            TcpCarrier::new(s),
            HostConfig {
                agreed: agreed(window),
                adbd_port: 5555,
                on_cnxn: OnCnxn::Warn,
                gate: None,
            },
            rx,
        );
        let mut c = client_into(&tx);
        c.set_nodelay(true).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
        let sizes = [1usize, 2, 255, 256, 257, 511, 16383, 16384, 16385, 32768];
        for i in 0..600 {
            let n = sizes[i % sizes.len()];
            let d = pattern(n, i);
            c.write_all(&d).unwrap();
            let mut got = vec![0u8; n];
            c.read_exact(&mut got).unwrap();
            assert!(got == d, "round {i}");
        }
        drop(c);
        for i in 0..40 {
            let mut c = client_into(&tx);
            c.write_all(&pattern(1 + i * 9973, i)).unwrap();
            sock::abort(&c);
            drop(c);
        }
        thread::sleep(Duration::from_millis(500));
        push_echo(client_into(&tx), 4 << 20, 7).join().unwrap();
        assert!(host.is_running(), "session survived the storm");
        eprintln!("window {window}: storm ok, held {}", host.held_cost());
        host.stop();
        let _ = j.wait();
    }
}

/// The Java phone stops with `stopped_by_user` while a transfer runs: how often is the word lost?
#[test]
#[ignore = "needs a JDK and the companion's sources (AXROSS_COMPANION_SRC)"]
fn stop_during_a_transfer() {
    use buddy_companion::relay::end::{EndReason, Reconnect};
    let (mut lost, rounds) = (0, 20);
    for round in 0..rounds {
        let window = 256 * 1024;
        let adbd = fake(Adbd::Echo);
        let cl = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut j = spawn_java(
            "phone",
            cl.local_addr().unwrap().port(),
            adbd.addr.port(),
            window,
        );
        let (s, _) = cl.accept().unwrap();
        assert_eq!(read_line(&mut j), "READY");
        let (tx, rx) = unbounded();
        let host = RelayHost::computer(
            TcpCarrier::new(s),
            HostConfig {
                agreed: agreed(window),
                adbd_port: 5555,
                on_cnxn: OnCnxn::Warn,
                gate: None,
            },
            rx,
        );
        let c = client_into(&tx);
        let mut w = c.try_clone().unwrap();
        let mut r = c.try_clone().unwrap();
        thread::spawn(move || {
            let b = vec![7u8; 65536];
            while w.write_all(&b).is_ok() {}
        });
        thread::spawn(move || {
            let mut b = vec![0u8; 65536];
            while matches!(r.read(&mut b), Ok(n) if n > 0) {}
        });
        thread::sleep(Duration::from_millis(400 + round * 7));
        j.stdin
            .as_mut()
            .unwrap()
            .write_all(b"stop stopped_by_user\n")
            .unwrap();
        j.stdin.as_mut().unwrap().flush().unwrap();
        let end = host.wait();
        let mut rc = Reconnect::new();
        rc.relay_ended(&end, Duration::from_secs(30));
        if end.reason != Some(EndReason::StoppedByUser) {
            lost += 1;
            eprintln!(
                "round {round}: cause {:?} reason {:?} auto={}",
                end.cause,
                end.reason,
                rc.may_auto_connect()
            );
        }
        drop(c);
        let _ = j.kill();
        let _ = j.wait();
    }
    assert_eq!(lost, 0, "the word was lost {lost}/{rounds} times");
}
