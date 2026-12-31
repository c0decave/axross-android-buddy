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

/// Asks until the answer is `want`: a child another test is starting holds
/// this process's sockets between its fork and its exec.
#[cfg(target_os = "linux")]
fn settles<T: PartialEq + std::fmt::Debug>(mut ask: impl FnMut() -> T, want: T, what: &str) {
    let until = Instant::now() + 10 * SEC;
    loop {
        let got = ask();
        if got == want {
            return;
        }
        assert!(Instant::now() < until, "{what}: {got:?}, not {want:?}");
        thread::sleep(Duration::from_millis(10));
    }
}

/// The connecting end learns whether it was taken: an accepted connection
/// stays open, a refused one is reset at once.
fn was_refused(c: &mut TcpStream) -> bool {
    // (a reset comes at once; the long limit is only for a busy machine)
    // (macOS refuses the option on a connection that is reset already)
    let _ = c.set_read_timeout(Some(10 * SEC));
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

/// A new connection is refused. The reset can be there before `connect` has
/// returned: macOS then says so already here.
fn is_refused(to: SocketAddr) -> bool {
    match TcpStream::connect(to) {
        Ok(mut c) => was_refused(&mut c),
        Err(e) => matches!(
            e.kind(),
            std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
        ),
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
    assert!(is_refused(l.addr()));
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
    assert!(is_refused(l.addr()));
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
    assert!(is_refused(l.addr()));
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
    assert!(is_refused(l.addr()));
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
    let port = l.local_addr().unwrap().port();
    settles(
        || peer::listening_pid(port),
        Some(std::process::id()),
        "one holder",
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
    assert!(is_refused(l.addr()));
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
    assert!(
        is_refused(l.addr()),
        "the window stayed open after a refusal"
    );
}

#[test]
fn an_adb_server_that_is_not_on_this_computer_is_not_asked() {
    // buddy's Server refuses any address that is not loopback: the relay never talks to a remote server
    assert!(Server::new("192.0.2.1:5037".parse().unwrap()).is_err());
}

// ---- fix round 1 of the review of the core (M3) -------------------------

/// A child process that is killed (by its PID) when the guard goes.
#[cfg(target_os = "linux")]
struct Kid(std::process::Child);

#[cfg(target_os = "linux")]
impl Drop for Kid {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A `sleep` that inherits `fd` (a process that holds the same socket).
#[cfg(target_os = "linux")]
fn holder_of(fd: std::os::fd::RawFd) -> Kid {
    use std::os::unix::process::CommandExt;
    let mut c = std::process::Command::new("sleep");
    c.arg("30");
    // SAFETY: only an async-signal-safe call (fcntl) between fork and exec.
    unsafe {
        c.pre_exec(move || {
            if libc::fcntl(fd, libc::F_SETFD, 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Kid(c.spawn().expect("sleep"))
}

/// Review F1 (reproduced): a connection the owner check denies must not use
/// the window up. The hostile one is a child process (bash's /dev/tcp), the
/// real adb server is this process.
#[cfg(target_os = "linux")]
#[test]
fn a_denied_connection_does_not_shut_the_adb_server_out_of_the_window() {
    let me = std::process::id();
    let l = Listener::bind(PeerPolicy::SameUserAndProcess(me)).unwrap();
    l.gate.open_window(Instant::now());
    let port = l.addr().port();
    let hostile = std::process::Command::new("bash")
        .arg("-c")
        .arg(format!("exec 3<>/dev/tcp/127.0.0.1/{port}; sleep 20"))
        .spawn();
    let Ok(hostile) = hostile else {
        eprintln!("no bash: skipped");
        return;
    };
    let _hostile = Kid(hostile);
    // (wait until the owner check has said no to it)
    let until = Instant::now() + 5 * SEC;
    while !l
        .gate
        .refused()
        .iter()
        .any(|r| matches!(r, Refused::Peer(_)))
    {
        assert!(
            Instant::now() < until,
            "the hostile connection was not refused: {:?}",
            l.gate.refused()
        );
        thread::sleep(Duration::from_millis(20));
    }
    // now the real server's connection arrives, in the same window
    let _c = TcpStream::connect(l.addr()).unwrap();
    l.accepted().recv_timeout(5 * SEC).unwrap_or_else(|_| {
        panic!(
            "the adb server was shut out by a denied connection: {:?}",
            l.gate.refused()
        )
    });
    assert!(
        !l.gate.refused().contains(&Refused::NoWindow),
        "{:?}",
        l.gate.refused()
    );
}

/// A bash that connects to `port` and keeps the socket.
#[cfg(target_os = "linux")]
fn hostile_holding(port: u16) -> Kid {
    // (a builtin reads the socket: bash itself keeps it, no child)
    Kid(std::process::Command::new("bash")
        .arg("-c")
        .arg(format!(
            "exec 3<>/dev/tcp/127.0.0.1/{port}; read -t 30 x <&3; sleep 30"
        ))
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("bash"))
}

/// Review 2 M2: any number of denied connections leaves the window open, and
/// the program behind them is named.
#[cfg(target_os = "linux")]
#[test]
fn many_denied_connections_leave_the_window_open_and_the_program_is_named() {
    let me = std::process::id();
    let l = Listener::bind(PeerPolicy::SameUserAndProcess(me)).unwrap();
    l.gate.open_window(Instant::now());
    assert_eq!(l.gate.interference(), None);
    let hostile = hostile_holding(l.addr().port());
    let pid = hostile.0.id();
    let until = Instant::now() + 10 * SEC;
    while !l
        .gate
        .interference()
        .is_some_and(|t| t.contains(&format!("(bash, pid {pid})")))
    {
        assert!(
            Instant::now() < until,
            "not named: {:?}",
            l.gate.interference()
        );
        thread::sleep(Duration::from_millis(10));
    }
    // forty more, from a program the check denies as well (nobody holds these)
    for _ in 0..40 {
        drop(TcpStream::connect(l.addr()));
    }
    let _c = TcpStream::connect(l.addr()).unwrap();
    l.accepted()
        .recv_timeout(10 * SEC)
        .unwrap_or_else(|_| panic!("shut out: {:?}", l.gate.refused()));
}

/// Review 2 M2, the reviewer's probe: a program connecting in a loop while
/// the window is open.
#[cfg(target_os = "linux")]
#[test]
fn a_flood_of_denied_connections_does_not_keep_the_adb_server_out() {
    let me = std::process::id();
    for round in 0..5 {
        let l = Listener::bind(PeerPolicy::SameUserAndProcess(me)).unwrap();
        l.gate.open_window(Instant::now());
        let port = l.addr().port();
        let flood = Kid(std::process::Command::new("bash")
            .arg("-c")
            .arg(format!(
                "while :; do exec 3<>/dev/tcp/127.0.0.1/{port}; exec 3>&-; done 2>/dev/null"
            ))
            .spawn()
            .expect("bash"));
        let until = Instant::now() + 10 * SEC;
        while l.gate.refused().len() < 20 {
            assert!(Instant::now() < until, "no flood");
            thread::sleep(Duration::from_millis(5));
        }
        l.gate.open_window(Instant::now());
        let _real = TcpStream::connect(l.addr()).unwrap();
        l.accepted()
            .recv_timeout(10 * SEC)
            .unwrap_or_else(|_| panic!("round {round}: shut out: {:?}", l.gate.refused()));
        drop(flood);
    }
}

/// Review F5: dropping the listener never hangs, and closes its socket.
#[cfg(target_os = "linux")]
#[test]
fn dropping_the_listener_is_prompt_and_closes_the_port() {
    for _ in 0..30 {
        let l = Listener::bind(PeerPolicy::SameUser).unwrap();
        l.gate.open_window(Instant::now());
        let addr = l.addr();
        let _c = TcpStream::connect(addr);
        let _ = l.accepted().recv_timeout(10 * SEC);
        let t = Instant::now();
        drop(l);
        // (a thread that was let go took the whole second)
        assert!(t.elapsed() < SEC, "{:?}", t.elapsed());
        settles(
            || TcpStream::connect(addr).is_err(),
            true,
            "the port stays open",
        );
    }
}

/// Review F6: a dual-stack client (an AF_INET6 socket to ::ffff:127.0.0.1)
/// is the same user's and is taken, not denied for a missing row.
#[cfg(target_os = "linux")]
#[test]
fn a_dual_stack_client_of_this_user_is_taken() {
    use std::os::fd::FromRawFd;
    let l = Listener::bind(PeerPolicy::SameUser).unwrap();
    l.gate.open_window(Instant::now());
    // SAFETY: plain socket calls with a sockaddr_in6 that lives through them.
    let s = unsafe {
        let fd = libc::socket(libc::AF_INET6, libc::SOCK_STREAM, 0);
        if fd < 0 {
            eprintln!("no AF_INET6: skipped");
            return;
        }
        let mut a: libc::sockaddr_in6 = std::mem::zeroed();
        a.sin6_family = libc::AF_INET6 as libc::sa_family_t;
        a.sin6_port = l.addr().port().to_be();
        // ::ffff:127.0.0.1
        a.sin6_addr.s6_addr = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 127, 0, 0, 1];
        let r = libc::connect(
            fd,
            (&a as *const libc::sockaddr_in6).cast(),
            std::mem::size_of::<libc::sockaddr_in6>() as libc::socklen_t,
        );
        if r != 0 {
            eprintln!("no v4-mapped connect: skipped");
            libc::close(fd);
            return;
        }
        TcpStream::from_raw_fd(fd)
    };
    let got = l.accepted().recv_timeout(5 * SEC);
    drop(s);
    let got =
        got.unwrap_or_else(|_| panic!("a dual-stack client was denied: {:?}", l.gate.refused()));
    assert!(
        matches!(got.checked, Checked::Owner { .. }),
        "{:?}",
        got.checked
    );
}

/// Review F7: a socket that more than one process holds is the adb
/// server's when any holder is, whichever has the lowest pid.
#[cfg(target_os = "linux")]
#[test]
fn a_socket_held_by_two_processes_belongs_to_either_of_them() {
    use std::os::fd::FromRawFd;
    let me = std::process::id();
    // (who the connecting process must be, whether it is taken)
    for (who, taken) in [("child", true), ("parent", true), ("other", false)] {
        // SAFETY: plain socket calls; the fd is wrapped into a TcpStream once.
        let fd = unsafe { libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0) };
        assert!(fd >= 0);
        // the child inherits the (still unconnected) socket: two holders
        let kid = holder_of(fd);
        let want = match who {
            "child" => kid.0.id(),
            "parent" => me,
            _ => 1,
        };
        let l = Listener::bind(PeerPolicy::SameUserAndProcess(want)).unwrap();
        l.gate.open_window(Instant::now());
        // SAFETY: a sockaddr_in that lives through the call.
        let client = unsafe {
            let mut a: libc::sockaddr_in = std::mem::zeroed();
            a.sin_family = libc::AF_INET as libc::sa_family_t;
            a.sin_port = l.addr().port().to_be();
            a.sin_addr.s_addr = u32::from_ne_bytes([127, 0, 0, 1]);
            let r = libc::connect(
                fd,
                (&a as *const libc::sockaddr_in).cast(),
                std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
            );
            assert_eq!(r, 0, "{}", std::io::Error::last_os_error());
            TcpStream::from_raw_fd(fd)
        };
        let got = l.accepted().recv_timeout(if taken { 5 * SEC } else { SEC });
        match (taken, got) {
            (true, Ok(a)) => {
                assert!(
                    matches!(a.checked, Checked::Owner { pid: Some(p), .. } if p == want),
                    "{who}: {:?}",
                    a.checked
                );
            }
            (true, Err(_)) => panic!(
                "{who} (pid {want}) holds the socket: {:?}",
                l.gate.refused()
            ),
            (false, Ok(_)) => panic!("{who}: a non-holder was taken"),
            (false, Err(_)) => assert!(
                l.gate
                    .refused()
                    .iter()
                    .any(|r| matches!(r, Refused::Peer(_)))
            ),
        }
        drop(client);
    }
}

/// Review F7: the processes that listen on a port are all named; with more
/// than one holder `listening_pid` does not guess.
#[cfg(target_os = "linux")]
#[test]
fn every_holder_of_a_listening_socket_is_named_and_the_first_is_never_assumed() {
    use std::os::fd::AsRawFd;
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    settles(
        || peer::listening_pids(port),
        vec![std::process::id()],
        "one holder",
    );
    settles(
        || peer::listening_pid(port),
        Some(std::process::id()),
        "one holder",
    );
    let kid = holder_of(l.as_raw_fd());
    let mut want = vec![std::process::id(), kid.0.id()];
    want.sort_unstable();
    settles(|| peer::listening_pids(port), want, "two holders");
    settles(|| peer::listening_pid(port), None, "two holders: no guess");
}
