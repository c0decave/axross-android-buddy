//! The relay's listener against real sockets: loopback only, never the
//! emulator ports, the window, one live connection, the owner check (the
//! same user, the adb server's process, another uid where the test may
//! become one), and the registration with a fake adb server's host protocol.
//! No adb server and no adb binary is started: the "server" here is a
//! thread that answers `host:connect:` and connects as adb's would.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use buddy_adb::{Adb, Ctl, Server};
use buddy_companion::relay::listener::{self, Listener, Refused};
use buddy_companion::relay::peer::{self, Checked, PeerPolicy, Verdict};

const SEC: Duration = Duration::from_secs(1);

/// The connecting end learns whether it was taken: an accepted connection
/// stays open, a refused one is reset at once.
fn was_refused(c: &mut TcpStream) -> bool {
    c.set_read_timeout(Some(Duration::from_millis(400)))
        .unwrap();
    let mut b = [0u8; 1];
    match c.read(&mut b) {
        Err(e) => matches!(
            e.kind(),
            std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
        ),
        Ok(0) => true,
        // (a taken connection says nothing; a byte would be a surprise)
        Ok(_) => false,
    }
}

#[test]
fn it_binds_loopback_on_an_ephemeral_port_outside_the_emulator_range() {
    for _ in 0..40 {
        let l = Listener::bind(PeerPolicy::Any).unwrap();
        let a = l.addr();
        assert!(a.ip().is_loopback() && a.is_ipv4(), "{a}");
        assert!(
            !(5555..=5585).contains(&a.port()),
            "{a} is in the range the adb server probes"
        );
    }
}

#[test]
fn a_connection_outside_a_window_is_reset_and_never_handed_on() {
    let l = Listener::bind(PeerPolicy::SameUser).unwrap();
    let mut c = TcpStream::connect(l.addr()).unwrap();
    assert!(was_refused(&mut c));
    assert!(
        l.accepted()
            .recv_timeout(Duration::from_millis(100))
            .is_err()
    );
    assert!(l.gate.refused().contains(&Refused::NoWindow));
}

#[test]
fn the_window_takes_one_connection_and_a_second_is_refused_while_the_first_lives() {
    let l = Listener::bind(PeerPolicy::SameUser).unwrap();
    l.gate.open_window(Instant::now());
    let c1 = TcpStream::connect(l.addr()).unwrap();
    let got = l.accepted().recv_timeout(5 * SEC).expect("taken");
    assert!(
        matches!(got.checked, Checked::Owner { .. } | Checked::Unchecked(_)),
        "{:?}",
        got.checked
    );
    assert!(got.peer.ip().is_loopback());
    // a second one at once: refused (busy), whoever it is
    let mut c2 = TcpStream::connect(l.addr()).unwrap();
    assert!(was_refused(&mut c2));
    assert!(
        l.accepted()
            .recv_timeout(Duration::from_millis(100))
            .is_err()
    );
    // the first still works
    let mut s = got.stream;
    (&c1).write_all(b"x").unwrap();
    s.set_read_timeout(Some(5 * SEC)).unwrap();
    let mut b = [0u8; 1];
    s.read_exact(&mut b).unwrap();
    // it ended: only an up relay takes the next (the window was used up)
    l.gate.connection_ended();
    let mut c3 = TcpStream::connect(l.addr()).unwrap();
    assert!(was_refused(&mut c3));
    l.gate.set_up(true);
    let _c4 = TcpStream::connect(l.addr()).unwrap();
    assert!(l.accepted().recv_timeout(5 * SEC).is_ok());
}

#[cfg(target_os = "linux")]
#[test]
fn the_owner_of_the_connecting_socket_is_this_user_and_the_adb_servers_process() {
    let me = std::process::id();
    // (this process stands for the adb server)
    let l = Listener::bind(PeerPolicy::SameUserAndProcess(me)).unwrap();
    l.gate.open_window(Instant::now());
    let _c = TcpStream::connect(l.addr()).unwrap();
    let got = l
        .accepted()
        .recv_timeout(5 * SEC)
        .expect("the adb server's own process is taken");
    let Checked::Owner { uid, pid } = got.checked else {
        panic!("{:?}", got.checked)
    };
    assert_eq!(pid, Some(me));
    assert_eq!(
        uid,
        std::fs::metadata("/proc/self")
            .map(|m| std::os::unix::fs::MetadataExt::uid(&m))
            .unwrap()
    );

    // another process is not the adb server
    let l = Listener::bind(PeerPolicy::SameUserAndProcess(1)).unwrap();
    l.gate.open_window(Instant::now());
    let mut c = TcpStream::connect(l.addr()).unwrap();
    assert!(was_refused(&mut c));
    assert!(
        l.gate
            .refused()
            .iter()
            .any(|r| matches!(r, Refused::Peer(_))),
        "{:?}",
        l.gate.refused()
    );
    assert!(!l.gate.is_live(), "the slot is free again");
    assert!(
        l.accepted()
            .recv_timeout(Duration::from_millis(100))
            .is_err()
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_connection_of_another_user_is_refused() {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    if std::fs::metadata("/proc/self")
        .map(|m| std::os::unix::fs::MetadataExt::uid(&m))
        .unwrap()
        != 0
    {
        eprintln!("skipped: only root can become another user");
        return;
    }
    let l = Listener::bind(PeerPolicy::SameUser).unwrap();
    l.gate.open_window(Instant::now());
    // bash opens the connection as "nobody" (uid 65534) and holds it for a moment
    let child = Command::new("bash")
        .arg("-c")
        .arg(format!(
            "exec 3<>/dev/tcp/127.0.0.1/{}; sleep 1",
            l.addr().port()
        ))
        .uid(65534)
        .gid(65534)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => {
            eprintln!("skipped: cannot run bash as uid 65534 ({e})");
            return;
        }
    };
    let t = Instant::now();
    while l.gate.refused().is_empty() && t.elapsed() < 5 * SEC {
        thread::sleep(Duration::from_millis(20));
    }
    let _ = child.wait();
    let refused = l.gate.refused();
    if refused.is_empty() {
        eprintln!("skipped: the other user's shell could not connect");
        return;
    }
    assert!(
        refused
            .iter()
            .any(|r| matches!(r, Refused::Peer(m) if m.contains("another user"))),
        "{refused:?}"
    );
    assert!(
        l.accepted()
            .recv_timeout(Duration::from_millis(100))
            .is_err(),
        "handed on"
    );
    assert!(!l.gate.is_live());
}

#[cfg(target_os = "linux")]
#[test]
fn the_pid_that_listens_on_a_port_is_found() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    assert_eq!(
        peer::listening_pid(l.local_addr().unwrap().port()),
        Some(std::process::id())
    );
    // a port nobody listens on
    let port = {
        let t = TcpListener::bind("127.0.0.1:0").unwrap();
        t.local_addr().unwrap().port()
    };
    assert_eq!(peer::listening_pid(port), None);
}

#[test]
fn an_unchecked_policy_says_so_and_a_missing_socket_is_refused() {
    let a: SocketAddr = "127.0.0.1:40000".parse().unwrap();
    let b: SocketAddr = "127.0.0.1:40001".parse().unwrap();
    assert!(matches!(
        peer::check(PeerPolicy::Any, a, b),
        Verdict::Allowed(Checked::Unchecked(_))
    ));
    #[cfg(target_os = "linux")]
    assert!(matches!(
        peer::check(PeerPolicy::SameUser, a, b),
        Verdict::Denied(_)
    ));
}

/// A fake adb server: answers `host:connect:ADDR` as the real one does
/// (connects to ADDR and says "connected to ADDR"), or refuses.
struct FakeServer {
    addr: SocketAddr,
    held: Arc<Mutex<Vec<TcpStream>>>,
    requests: Arc<Mutex<Vec<String>>>,
}

fn fake_adb_server(refuse: bool) -> FakeServer {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let held = Arc::new(Mutex::new(Vec::new()));
    let requests = Arc::new(Mutex::new(Vec::new()));
    let (h2, r2) = (held.clone(), requests.clone());
    thread::spawn(move || {
        for c in l.incoming() {
            let Ok(mut c) = c else { return };
            let (h, r) = (h2.clone(), r2.clone());
            thread::spawn(move || {
                let mut len = [0u8; 4];
                if c.read_exact(&mut len).is_err() {
                    return;
                }
                let n = usize::from_str_radix(std::str::from_utf8(&len).unwrap(), 16).unwrap();
                let mut req = vec![0u8; n];
                c.read_exact(&mut req).unwrap();
                let req = String::from_utf8(req).unwrap();
                r.lock().unwrap().push(req.clone());
                let Some(target) = req.strip_prefix("host:connect:") else {
                    return;
                };
                let text = if refuse {
                    format!("failed to connect to {target}")
                } else {
                    // (as adb's server: connect, then say so)
                    match TcpStream::connect(target) {
                        Ok(s) => {
                            h.lock().unwrap().push(s);
                            format!("connected to {target}")
                        }
                        Err(e) => format!("failed to connect to {target}: {e}"),
                    }
                };
                let _ = c.write_all(format!("OKAY{:04x}{text}", text.len()).as_bytes());
            });
        }
    });
    FakeServer {
        addr,
        held,
        requests,
    }
}

#[test]
fn register_asks_the_server_to_connect_and_the_server_is_let_in() {
    let fake = fake_adb_server(false);
    let adb = Adb::new(Server::new(fake.addr).unwrap());
    // (this process stands for the adb server, which the owner check names by pid)
    let l = Listener::bind(PeerPolicy::SameUserAndProcess(std::process::id())).unwrap();
    let (serial, how) = listener::register(&adb, &Ctl::timeout(10 * SEC), &l).unwrap();
    assert_eq!(serial, l.addr().to_string());
    assert!(serial.starts_with("127.0.0.1:"));
    assert_eq!(how, buddy_adb::wifi::Connected::Now);
    assert_eq!(
        fake.requests.lock().unwrap().as_slice(),
        [format!("host:connect:{serial}")]
    );
    let got = l
        .accepted()
        .recv_timeout(5 * SEC)
        .expect("the server's connection");
    assert!(got.peer.ip().is_loopback());
    assert_eq!(fake.held.lock().unwrap().len(), 1);
    // nobody else gets in: the window is used up
    let mut c = TcpStream::connect(l.addr()).unwrap();
    assert!(was_refused(&mut c));
}

#[test]
fn a_refused_connect_closes_the_window_again() {
    let fake = fake_adb_server(true);
    let adb = Adb::new(Server::new(fake.addr).unwrap());
    let l = Listener::bind(PeerPolicy::Any).unwrap();
    let e = listener::register(&adb, &Ctl::timeout(10 * SEC), &l).unwrap_err();
    assert!(
        matches!(
            e,
            buddy_adb::wifi::ConnectError::Unreachable(_)
                | buddy_adb::wifi::ConnectError::Failed(_)
        ),
        "{e:?}"
    );
    let mut c = TcpStream::connect(l.addr()).unwrap();
    assert!(
        was_refused(&mut c),
        "the window stayed open after a refusal"
    );
}

#[test]
fn an_adb_server_that_is_not_on_this_computer_is_not_asked() {
    // buddy's Server refuses any address that is not loopback: the relay never talks to a remote server
    assert!(Server::new("192.0.2.1:5037".parse().unwrap()).is_err());
}
