//! adb's device-side wire protocol, as the adb server speaks it to adbd: the
//! 24-byte header (`command, arg0, arg1, length, checksum, magic`), and the
//! stream rules (OPEN, OKAY, WRTE with one unanswered at a time, CLSE) that
//! the fake adbd ([`crate::adbd`]) and the fake adb server's side
//! ([`crate::adbhost`]) share.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use buddy_companion::relay::sock;
use crossbeam_channel::{Sender, unbounded};

pub const CNXN: u32 = 0x4e58_4e43;
pub const AUTH: u32 = 0x4854_5541;
pub const STLS: u32 = 0x534c_5453;
pub const OPEN: u32 = 0x4e45_504f;
pub const OKAY: u32 = 0x5941_4b4f;
pub const CLSE: u32 = 0x4553_4c43;
pub const WRTE: u32 = 0x4554_5257;

pub const VERSION: u32 = 0x0100_0001;
/// What each side announces (adb's own is 1 MiB; 256 KiB keeps tests small).
pub const MAXDATA: u32 = 256 * 1024;
/// The largest payload taken.
const LIMIT: usize = 1 << 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    pub command: u32,
    pub arg0: u32,
    pub arg1: u32,
    pub data: Vec<u8>,
}

impl Packet {
    pub fn new(command: u32, arg0: u32, arg1: u32, data: &[u8]) -> Packet {
        Packet {
            command,
            arg0,
            arg1,
            data: data.to_vec(),
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let sum: u32 = self.data.iter().map(|&b| u32::from(b)).sum();
        let mut out = Vec::with_capacity(24 + self.data.len());
        for w in [
            self.command,
            self.arg0,
            self.arg1,
            self.data.len() as u32,
            sum,
            !self.command,
        ] {
            out.extend_from_slice(&w.to_le_bytes());
        }
        out.extend_from_slice(&self.data);
        out
    }
}

/// A header's words; an error for a wrong magic or length.
pub fn header(h: &[u8; 24]) -> io::Result<[u32; 6]> {
    let mut w = [0u32; 6];
    for (i, x) in w.iter_mut().enumerate() {
        *x = u32::from_le_bytes(h[i * 4..i * 4 + 4].try_into().unwrap());
    }
    if w[5] != !w[0] || w[3] as usize > LIMIT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(w)
}

pub fn read_packet(s: &mut impl Read) -> io::Result<Packet> {
    let mut h = [0u8; 24];
    s.read_exact(&mut h)?;
    let w = header(&h)?;
    let mut data = vec![0u8; w[3] as usize];
    s.read_exact(&mut data)?;
    if data.iter().map(|&b| u32::from(b)).sum::<u32>() != w[4] {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Packet {
        command: w[0],
        arg0: w[1],
        arg1: w[2],
        data,
    })
}

/// A connected loopback pair.
pub fn pair() -> io::Result<(TcpStream, TcpStream)> {
    let l = TcpListener::bind("127.0.0.1:0")?;
    let a = TcpStream::connect(l.local_addr()?)?;
    let want = a.local_addr()?;
    loop {
        let (b, from) = l.accept()?;
        if from == want {
            a.set_nodelay(true)?;
            b.set_nodelay(true)?;
            return Ok((a, b));
        }
    }
}

/// How long the phone's side still reads a service after CLSE.
const CLOSE_DRAIN: Duration = Duration::from_millis(500);

/// Takes what still comes, for at most two seconds of silence.
fn drain(s: &mut TcpStream) {
    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
    let mut b = [0u8; 8192];
    while matches!(s.read(&mut b), Ok(n) if n > 0) {}
}

struct Stream {
    /// The peer's id (0 until its OKAY).
    remote: u32,
    ack: Sender<()>,
    /// Bytes for the local socket; dropping it ends the writer.
    data: Option<Sender<Vec<u8>>>,
    sock: Arc<TcpStream>,
    /// Reset, not closed: the writer must not end its side cleanly.
    aborted: Arc<AtomicBool>,
}

/// One side of an adb connection: the streams that live on it.
pub struct Link {
    w: Mutex<TcpStream>,
    streams: Mutex<HashMap<u32, Stream>>,
    /// The most bytes of one WRTE the peer takes.
    peer_max: usize,
    /// The adb server's side: a stream the other end closed still takes what
    /// its client writes for a moment, so the client is not reset before it
    /// read the last bytes.
    lingers: bool,
}

impl Link {
    pub fn new(writer: TcpStream, peer_max: u32, lingers: bool) -> Arc<Link> {
        Arc::new(Link {
            w: Mutex::new(writer),
            streams: Mutex::new(HashMap::new()),
            peer_max: (peer_max as usize).clamp(4096, LIMIT),
            lingers,
        })
    }

    pub fn send(&self, p: &Packet) -> io::Result<()> {
        self.w
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .write_all(&p.encode())
    }

    pub fn live(&self) -> usize {
        self.streams.lock().unwrap().len()
    }

    /// Stream `local` carries `sock`: what is read from it goes out in WRTEs
    /// (after `ready`, if given: the OKAY of our OPEN), what comes in is
    /// written to it.
    pub fn attach(
        self: &Arc<Link>,
        local: u32,
        remote: u32,
        sock: TcpStream,
        ready: Option<crossbeam_channel::Receiver<()>>,
    ) -> io::Result<()> {
        let (ack_tx, ack_rx) = unbounded();
        let (data_tx, data_rx) = unbounded::<Vec<u8>>();
        let mut reader = sock.try_clone()?;
        let mut writer = sock.try_clone()?;
        let sock = Arc::new(sock);
        let aborted = Arc::new(AtomicBool::new(false));
        let cut = aborted.clone();
        self.streams.lock().unwrap().insert(
            local,
            Stream {
                remote,
                ack: ack_tx,
                data: Some(data_tx),
                sock,
                aborted,
            },
        );
        let me = self.clone();
        thread::Builder::new()
            .name("adbwire-write".into())
            .spawn(move || {
                while let Ok(d) = data_rx.recv() {
                    if writer.write_all(&d).is_err() {
                        break;
                    }
                    // (the OKAY of a WRTE: only once it is written)
                    let Some(remote) = me.remote(local) else {
                        continue;
                    };
                    let _ = me.send(&Packet::new(OKAY, local, remote, &[]));
                }
                if !cut.load(Ordering::SeqCst) {
                    let _ = writer.shutdown(Shutdown::Write);
                }
            })?;
        let me = self.clone();
        thread::Builder::new()
            .name("adbwire-read".into())
            .spawn(move || {
                if let Some(r) = ready
                    && r.recv().is_err()
                {
                    return;
                }
                let mut buf = vec![0u8; me.peer_max];
                loop {
                    let n = match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => n,
                    };
                    let Some(remote) = me.remote(local) else {
                        drain(&mut reader);
                        return;
                    };
                    if me
                        .send(&Packet::new(WRTE, local, remote, &buf[..n]))
                        .is_err()
                        || ack_rx.recv().is_err()
                    {
                        return;
                    }
                }
                if me.remote(local).is_none() {
                    drain(&mut reader);
                }
                me.close(local);
            })?;
        Ok(())
    }

    fn remote(&self, local: u32) -> Option<u32> {
        self.streams.lock().unwrap().get(&local).map(|s| s.remote)
    }

    /// This side closes `local`: CLSE, and what is queued for the socket is
    /// still written.
    pub fn close(&self, local: u32) {
        let s = self.streams.lock().unwrap().remove(&local);
        if let Some(s) = s {
            let _ = self.send(&Packet::new(CLSE, local, s.remote, &[]));
            let _ = s.sock.shutdown(Shutdown::Read);
        }
    }

    /// OKAY, WRTE or CLSE from the peer for our stream `p.arg1`.
    pub fn handle(&self, p: Packet) {
        let local = p.arg1;
        let mut g = self.streams.lock().unwrap();
        match p.command {
            OKAY => {
                if let Some(s) = g.get_mut(&local) {
                    // (the first OKAY of a stream we opened only names the
                    // peer's end; the later ones answer a WRTE)
                    if s.remote == 0 {
                        s.remote = p.arg0;
                    } else {
                        let _ = s.ack.send(());
                    }
                }
            }
            WRTE => match g.get(&local).and_then(|s| s.data.as_ref()) {
                Some(d) => {
                    let _ = d.send(p.data);
                }
                None => {
                    drop(g);
                    let _ = self.send(&Packet::new(CLSE, local, p.arg0, &[]));
                }
            },
            CLSE => {
                if let Some(s) = g.remove(&local)
                    && !self.lingers
                {
                    // (read on for a moment, then stop: closed with its
                    // receive window shut, a loopback socket sends no reset
                    // and the service's write waits for a minute and more -
                    // a phone's local socket fails it at once)
                    let sock = s.sock.clone();
                    let _ = thread::Builder::new()
                        .name("adbwire-close".into())
                        .spawn(move || {
                            thread::sleep(CLOSE_DRAIN);
                            let _ = sock.shutdown(Shutdown::Read);
                        });
                }
            }
            _ => {}
        }
    }

    /// The connection is gone: every socket is reset, never closed cleanly.
    pub fn abort_all(&self) {
        for (_, s) in self.streams.lock().unwrap().drain() {
            s.aborted.store(true, Ordering::SeqCst);
            sock::abort(&s.sock);
            let _ = s.sock.shutdown(Shutdown::Read);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The peer closes a stream while its service still writes: the writes
    /// are taken for a moment, none of them hangs.
    #[test]
    fn a_service_still_writing_at_clse_is_read_on() {
        let (link_w, _peer) = pair().unwrap();
        let link = Link::new(link_w, MAXDATA, false);
        let (sock, mut service) = pair().unwrap();
        // (not ready yet: nothing is read, as with a full window)
        let (ready_tx, ready_rx) = unbounded();
        link.attach(1, 2, sock, Some(ready_rx)).unwrap();
        service
            .set_write_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        link.handle(Packet::new(CLSE, 2, 1, &[]));
        ready_tx.send(()).unwrap();
        service.write_all(&vec![7u8; 32 << 20]).unwrap();
    }
}
