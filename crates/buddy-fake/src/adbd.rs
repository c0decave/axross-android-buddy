//! A fake adbd: the TCP side of `adb tcpip` / Wireless debugging as it looks
//! from the phone's own loopback. It greets with AUTH, STLS or CNXN, takes
//! several streams at once, and serves their services through a backend (the
//! fake server's own phone: shell, sync with adb's framing, exec, install).
//! It can be slow, silent, or restart. Tests only: never shipped.
//!
//! STLS is answered in the clear after the peer's STLS (no TLS here): what
//! it tests is that the relay carries whatever follows.

use std::io::{self, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::adbwire::{self, Link, Packet};

/// What adbd says first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Greeting {
    /// `adb tcpip`: a token to sign.
    Auth,
    /// Wireless debugging.
    Stls,
    /// A build that asks for nothing.
    Cnxn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdbdMode {
    Normal,
    /// Every packet taken this much later.
    Slow(Duration),
    /// Accepts and reads, never answers.
    Silent,
}

/// Serves one service: a stream past its status (an error: refused).
pub type Backend = Arc<dyn Fn(&[u8]) -> io::Result<TcpStream> + Send + Sync>;

struct Shared {
    greeting: Mutex<Greeting>,
    mode: Mutex<AdbdMode>,
    /// [`FakeAdbd::set_after_okay`].
    after_okay: Mutex<Duration>,
    /// [`FakeAdbd::set_max_data`].
    max_data: AtomicU32,
    backend: Backend,
    /// Restarting: nothing listens.
    down: AtomicBool,
    stop: AtomicBool,
    conns: Mutex<Vec<TcpStream>>,
    /// Connections accepted and services opened, for the tests.
    pub accepted: AtomicU64,
    pub opened: Mutex<Vec<String>>,
}

pub struct FakeAdbd {
    addr: SocketAddr,
    s: Arc<Shared>,
    listening: Arc<AtomicBool>,
}

impl FakeAdbd {
    pub fn start(greeting: Greeting, backend: Backend) -> io::Result<FakeAdbd> {
        let l = TcpListener::bind("127.0.0.1:0")?;
        let addr = l.local_addr()?;
        let s = Arc::new(Shared {
            greeting: Mutex::new(greeting),
            mode: Mutex::new(AdbdMode::Normal),
            after_okay: Mutex::new(Duration::ZERO),
            max_data: AtomicU32::new(adbwire::MAXDATA),
            backend,
            down: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            conns: Mutex::new(Vec::new()),
            accepted: AtomicU64::new(0),
            opened: Mutex::new(Vec::new()),
        });
        let listening = Arc::new(AtomicBool::new(true));
        let (s2, up) = (s.clone(), listening.clone());
        thread::Builder::new()
            .name("fake-adbd".into())
            .spawn(move || accept(l, addr, &s2, &up))?;
        Ok(FakeAdbd { addr, s, listening })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn set_greeting(&self, g: Greeting) {
        *self.s.greeting.lock().unwrap() = g;
    }

    pub fn set_mode(&self, m: AdbdMode) {
        *self.s.mode.lock().unwrap() = m;
    }

    /// What a service's thread does after its OKAY is out takes this much
    /// longer (tests: the peer's first WRTE arrives meanwhile).
    pub fn set_after_okay(&self, d: Duration) {
        *self.s.after_okay.lock().unwrap() = d;
    }

    /// The largest payload announced to hosts that connect from now on: the
    /// adb server's one unanswered WRTE of a stream is at most this long.
    pub fn set_max_data(&self, n: u32) {
        self.s.max_data.store(n, Ordering::SeqCst);
    }

    pub fn accepted(&self) -> u64 {
        self.s.accepted.load(Ordering::SeqCst)
    }

    /// The services opened, in order.
    pub fn opened(&self) -> Vec<String> {
        self.s.opened.lock().unwrap().clone()
    }

    /// adbd goes down (`adb tcpip`, `adb root`, an update): every connection
    /// ends and the port refuses. Returns once it does.
    pub fn go_down(&self) {
        self.s.down.store(true, Ordering::SeqCst);
        for c in self.s.conns.lock().unwrap().drain(..) {
            let _ = c.shutdown(Shutdown::Both);
        }
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(500));
        while self.listening.load(Ordering::SeqCst) {
            thread::yield_now();
        }
    }

    /// Listens again on the same port; returns once it does.
    pub fn come_up(&self) {
        self.s.down.store(false, Ordering::SeqCst);
        while !self.listening.load(Ordering::SeqCst) {
            thread::yield_now();
        }
    }
}

impl Drop for FakeAdbd {
    fn drop(&mut self) {
        self.s.stop.store(true, Ordering::SeqCst);
        self.go_down();
    }
}

fn accept(first: TcpListener, addr: SocketAddr, s: &Arc<Shared>, up: &AtomicBool) {
    let mut l = Some(first);
    loop {
        if s.down.load(Ordering::SeqCst) || s.stop.load(Ordering::SeqCst) {
            l = None;
            up.store(false, Ordering::SeqCst);
            if s.stop.load(Ordering::SeqCst) {
                return;
            }
            thread::sleep(Duration::from_millis(5));
            continue;
        }
        if l.is_none() {
            let Ok(new) = TcpListener::bind(addr) else {
                thread::sleep(Duration::from_millis(5));
                continue;
            };
            l = Some(new);
            up.store(true, Ordering::SeqCst);
        }
        let Some(listener) = &l else { continue };
        let Ok((c, _)) = listener.accept() else {
            continue;
        };
        if s.down.load(Ordering::SeqCst) || s.stop.load(Ordering::SeqCst) {
            continue;
        }
        s.accepted.fetch_add(1, Ordering::SeqCst);
        if let Ok(k) = c.try_clone() {
            s.conns.lock().unwrap().push(k);
        }
        let s = s.clone();
        let _ = thread::Builder::new()
            .name("fake-adbd-conn".into())
            .spawn(move || {
                let _ = serve(c, &s);
            });
    }
}

/// The most of one WRTE this adbd sends.
const WRITE_MAX: u32 = 16 * 1024;

/// The token of AUTH: 20 bytes, as adbd's.
const TOKEN: [u8; 20] = [7; 20];

fn serve(mut c: TcpStream, s: &Arc<Shared>) -> io::Result<()> {
    c.set_nodelay(true)?;
    let hello = adbwire::read_packet(&mut c)?;
    if hello.command != adbwire::CNXN {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mode = *s.mode.lock().unwrap();
    if mode == AdbdMode::Silent {
        let _ = io::copy(&mut c, &mut io::sink());
        return Ok(());
    }
    let greeting = *s.greeting.lock().unwrap();
    match greeting {
        Greeting::Auth => {
            c.write_all(&Packet::new(adbwire::AUTH, 1, 0, &TOKEN).encode())?;
            // (any signature is taken: the key check is adbd's, not the relay's)
            if adbwire::read_packet(&mut c)?.command != adbwire::AUTH {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        Greeting::Stls => {
            c.write_all(&Packet::new(adbwire::STLS, 0x0100_0000, 0, &[]).encode())?;
            if adbwire::read_packet(&mut c)?.command != adbwire::STLS {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        Greeting::Cnxn => {}
    }
    let banner = b"device::ro.product.name=fake;features=shell_v2,cmd";
    let max = s.max_data.load(Ordering::SeqCst);
    c.write_all(&Packet::new(adbwire::CNXN, adbwire::VERSION, max, banner).encode())?;
    // (small pieces: one WRTE of a stream is unanswered at a time, and what a
    // stream says waits behind all of it on a slow link)
    let link = Link::new(c.try_clone()?, hello.arg1.min(WRITE_MAX), false);
    let next = AtomicU32::new(1);
    let r = loop {
        let p = match adbwire::read_packet(&mut c) {
            Ok(p) => p,
            Err(e) => break Err(e),
        };
        let mode = *s.mode.lock().unwrap();
        match mode {
            AdbdMode::Slow(d) => thread::sleep(d),
            AdbdMode::Silent => continue,
            AdbdMode::Normal => {}
        }
        if p.command != adbwire::OPEN {
            link.handle(p);
            continue;
        }
        // (a service is bytes: a phone's file names need not be UTF-8)
        let name = p.data.strip_suffix(b"\0").unwrap_or(&p.data).to_vec();
        s.opened
            .lock()
            .unwrap()
            .push(String::from_utf8_lossy(&name).into_owned());
        let local = next.fetch_add(1, Ordering::SeqCst);
        let (link, s, remote) = (link.clone(), s.clone(), p.arg0);
        // (a service may take its time to start: the other streams go on)
        let _ = thread::Builder::new()
            .name("fake-adbd-open".into())
            .spawn(move || match (s.backend)(&name) {
                Ok(sock) => {
                    // (the OKAY goes before the first byte of the service)
                    let (go_tx, go) = crossbeam_channel::bounded(1);
                    let _ = link.attach(local, remote, sock, Some(go));
                    let _ = link.send(&Packet::new(adbwire::OKAY, local, remote, &[]));
                    thread::sleep(*s.after_okay.lock().unwrap());
                    let _ = go_tx.send(());
                }
                Err(_) => {
                    let _ = link.send(&Packet::new(adbwire::CLSE, 0, remote, &[]));
                }
            });
    };
    link.abort_all();
    r
}
