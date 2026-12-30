//! The adb server's side of one TCP transport: what a real `adb connect
//! 127.0.0.1:N` does to the relay's listener - CNXN, AUTH (or STLS), then
//! streams multiplexed on the one connection. Tests only.

use std::collections::HashMap;
use std::io::{self, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crossbeam_channel::{Sender, bounded};

use crate::adbd::Greeting;
use crate::adbwire::{self, Link, Packet};

/// The longest a connect or an OPEN waits (a slow link's bytes are on the
/// way, a dead one ends the relay long before).
const WAIT: Duration = Duration::from_secs(120);

type Opening = Arc<Mutex<HashMap<u32, Sender<bool>>>>;

pub struct AdbHost {
    link: Arc<Link>,
    raw: TcpStream,
    next: AtomicU32,
    alive: Arc<AtomicBool>,
    opening: Opening,
    greeting: Greeting,
}

impl AdbHost {
    /// Connects and authenticates.
    pub fn connect(addr: SocketAddr) -> io::Result<Arc<AdbHost>> {
        let mut c = TcpStream::connect_timeout(&addr, Duration::from_secs(5))?;
        c.set_nodelay(true)?;
        c.set_read_timeout(Some(WAIT))?;
        let banner = b"host::features=shell_v2,cmd\0";
        c.write_all(
            &Packet::new(adbwire::CNXN, adbwire::VERSION, adbwire::MAXDATA, banner).encode(),
        )?;
        let mut p = adbwire::read_packet(&mut c)?;
        let greeting = match p.command {
            adbwire::AUTH => {
                c.write_all(&Packet::new(adbwire::AUTH, 2, 0, &[9; 256]).encode())?;
                p = adbwire::read_packet(&mut c)?;
                Greeting::Auth
            }
            adbwire::STLS => {
                c.write_all(&Packet::new(adbwire::STLS, 0x0100_0000, 0, &[]).encode())?;
                p = adbwire::read_packet(&mut c)?;
                Greeting::Stls
            }
            _ => Greeting::Cnxn,
        };
        if p.command != adbwire::CNXN {
            return Err(io::ErrorKind::InvalidData.into());
        }
        c.set_read_timeout(None)?;
        let link = Link::new(c.try_clone()?, p.arg1, true);
        let alive = Arc::new(AtomicBool::new(true));
        let opening: Opening = Default::default();
        let (l2, a2, o2, mut r) = (link.clone(), alive.clone(), opening.clone(), c.try_clone()?);
        thread::Builder::new()
            .name("fake-adbhost".into())
            .spawn(move || {
                while let Ok(p) = adbwire::read_packet(&mut r) {
                    let waiting = match p.command {
                        adbwire::OKAY | adbwire::CLSE => o2.lock().unwrap().remove(&p.arg1),
                        _ => None,
                    };
                    let ok = p.command == adbwire::OKAY;
                    l2.handle(p);
                    if let Some(w) = waiting {
                        let _ = w.send(ok);
                    }
                }
                a2.store(false, Ordering::SeqCst);
                o2.lock().unwrap().clear();
                l2.abort_all();
            })?;
        Ok(Arc::new(AdbHost {
            link,
            raw: c,
            next: AtomicU32::new(1),
            alive,
            opening,
            greeting,
        }))
    }

    pub fn greeting(&self) -> Greeting {
        self.greeting
    }

    /// Whether the transport is still there.
    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    pub fn open_streams(&self) -> usize {
        self.link.live()
    }

    /// Opens `service`; the stream's other end is the returned socket. An
    /// error: adbd refused it, or the transport is gone.
    pub fn open(&self, service: &[u8]) -> io::Result<TcpStream> {
        if !self.is_alive() {
            return Err(io::ErrorKind::NotConnected.into());
        }
        let local = self.next.fetch_add(1, Ordering::SeqCst);
        let (near, far) = adbwire::pair()?;
        let (status_tx, status) = bounded(1);
        let (go_tx, go) = bounded(1);
        self.opening.lock().unwrap().insert(local, status_tx);
        // (the reading side starts only once the OKAY came: `go`)
        self.link.attach(local, 0, far, Some(go))?;
        let mut name = service.to_vec();
        name.push(0);
        self.link
            .send(&Packet::new(adbwire::OPEN, local, 0, &name))?;
        match status.recv_timeout(WAIT) {
            Ok(true) => {
                let _ = go_tx.send(());
                Ok(near)
            }
            _ => {
                self.link.close(local);
                Err(io::ErrorKind::ConnectionRefused.into())
            }
        }
    }

    /// `adb disconnect`.
    pub fn close(&self) {
        let _ = self.raw.shutdown(Shutdown::Both);
    }
}

impl Drop for AdbHost {
    fn drop(&mut self) {
        self.close();
    }
}
