//! The phone's half of the sealed relay for the fake companion (PROTOCOL.md
//! section 14): `relay.enable` decided as the document says, relay frames as
//! inner kind 0x10, the loopback connector with its adb probe, and the ends
//! (Stop, switch off, forgotten, a killed app). Tests only.

use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use buddy_companion::relay::codec::{First, RstCode};
use buddy_companion::relay::enable::{self, PhoneState};
use buddy_companion::relay::end::EndReason;
use buddy_companion::relay::host::{Carrier, Connector, RelayHost};
use crossbeam_channel::{Receiver, Sender, unbounded};
use serde_json::{Value, json};

use crate::adbwire;

/// A control message that starts with this is not a frame: close the socket.
pub(crate) const CLOSE: [u8; 4] = [0xfe; 4];
/// The kind of a relay frame inside the seal.
pub(crate) const KIND_RELAY: u8 = 0x10;

/// The phone's side of the relay, shared by every session of one fake
/// companion (clones share).
#[derive(Clone)]
pub struct FakeRelay(Arc<Mutex<State>>);

impl std::fmt::Debug for FakeRelay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FakeRelay")
    }
}

struct State {
    /// Where adbd listens on the "phone's loopback".
    adbd: SocketAddr,
    switch: bool,
    adbd_secure: bool,
    notifications: bool,
    /// Other relay sessions of this computer, beside the ones here.
    other_sessions: u32,
    live: Vec<Arc<Live>>,
    /// Every `relay.enable` asked, with its parameters.
    asked: Vec<Value>,
    opens: u32,
    /// [`FakeRelay::set_delay`].
    delay: Duration,
    /// [`FakeRelay::set_frame_before_answer`].
    frame_first: bool,
}

/// One enabled session.
struct Live {
    host: RelayHost,
    ctrl: Sender<Vec<u8>>,
    /// The word the session closes with.
    closing: Arc<Mutex<Option<String>>>,
    socket: TcpStream,
}

impl FakeRelay {
    pub fn new(adbd: SocketAddr) -> FakeRelay {
        FakeRelay(Arc::new(Mutex::new(State {
            adbd,
            switch: true,
            adbd_secure: true,
            notifications: true,
            other_sessions: 0,
            live: Vec::new(),
            asked: Vec::new(),
            opens: 0,
            frame_first: false,
            delay: Duration::ZERO,
        })))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_adbd(&self, a: SocketAddr) {
        self.lock().adbd = a;
    }

    pub fn set_switch(&self, on: bool) {
        self.lock().switch = on;
    }

    /// The phone's switch "adb relay".
    pub fn switch(&self) -> bool {
        self.lock().switch
    }

    pub fn set_adbd_secure(&self, on: bool) {
        self.lock().adbd_secure = on;
    }

    pub fn set_notifications(&self, on: bool) {
        self.lock().notifications = on;
    }

    /// The round trip of the link the carrier goes over: every relay frame
    /// arrives this much later, one after another without holding each other
    /// up (a link's latency, not its speed).
    pub fn set_delay(&self, d: Duration) {
        self.lock().delay = d;
    }

    /// The phone sends a relay frame (a PING) before its answer to
    /// `relay.enable`: it must not be taken.
    pub fn set_frame_before_answer(&self, on: bool) {
        self.lock().frame_first = on;
    }

    pub(crate) fn frame_before_answer(&self) -> Option<Vec<u8>> {
        self.lock().frame_first.then(|| {
            relay_frame(&buddy_companion::relay::codec::encode(
                &buddy_companion::relay::codec::Frame::Ping { token: 1 },
            ))
        })
    }

    pub fn set_other_sessions(&self, n: u32) {
        self.lock().other_sessions = n;
    }

    /// Every `relay.enable` this phone was asked.
    pub fn asked(&self) -> Vec<Value> {
        self.lock().asked.clone()
    }

    /// Relay sessions open now.
    pub fn sessions(&self) -> usize {
        self.lock()
            .live
            .iter()
            .filter(|l| l.host.is_running())
            .count()
    }

    /// Bytes each open session holds for its peer.
    pub fn held_cost(&self) -> u64 {
        self.lock().live.iter().map(|l| l.host.held_cost()).sum()
    }

    /// OPENs that reached the connector.
    pub fn opens(&self) -> u32 {
        self.lock().opens
    }

    /// The phone ends every relay for `reason`, as the companion does:
    /// `RST(shutdown)` with the word, `session.closing`, the socket closed.
    /// Stop keeps the switch on; "switched off" and "forgotten" turn it off.
    pub fn end(&self, reason: EndReason) {
        let live = {
            let mut g = self.lock();
            if matches!(reason, EndReason::SwitchedOff | EndReason::Forgotten) {
                g.switch = false;
            }
            std::mem::take(&mut g.live)
        };
        for l in live {
            *l.closing.lock().unwrap() = Some(format!("relay_{}", reason.word()));
            l.host.stop_with(reason);
        }
    }

    /// The app is killed: the sockets close with no frame at all.
    pub fn kill(&self) {
        let live = std::mem::take(&mut self.lock().live);
        for l in live {
            let _ = l.socket.shutdown(Shutdown::Both);
        }
    }

    /// `relay.enable` of a session: the answer, or (code, data).
    pub(crate) fn decide(
        &self,
        authenticated: bool,
        sealed: bool,
        pin_current: bool,
        relay_enabled: bool,
        params: &Value,
    ) -> Result<enable::Agreed, (&'static str, Value)> {
        let mut g = self.lock();
        g.asked.push(params.clone());
        g.live.retain(|l| l.host.is_running());
        let state = PhoneState {
            authenticated,
            sealed,
            pin_current,
            relay_enabled,
            switch: g.switch,
            adbd_secure: g.adbd_secure,
            notifications: g.notifications,
            other_relay_sessions: g.other_sessions + g.live.len() as u32,
        };
        enable::decide(&state, params).map_err(|r| (r.code, r.data))
    }

    /// Starts the phone's half of an enabled session: `inbound` are the
    /// relay frames' payloads, `ctrl` the session's writer.
    pub(crate) fn start(
        &self,
        agreed: enable::Agreed,
        inbound: Receiver<Vec<u8>>,
        ctrl: Sender<Vec<u8>>,
        socket: TcpStream,
    ) {
        let closing = Arc::new(Mutex::new(None));
        let delay = self.lock().delay;
        let inbound = if delay.is_zero() {
            inbound
        } else {
            delayed(inbound, delay)
        };
        let carrier = Arc::new(PhoneCarrier {
            inbound,
            ctrl: ctrl.clone(),
            closing: closing.clone(),
        });
        // (weak: the state holds the host, which holds this - a cycle would
        // keep the sockets of an ended session open for ever)
        let me = Arc::downgrade(&self.0);
        let connector: Connector = Box::new(move |port| match me.upgrade() {
            Some(state) => FakeRelay(state).connect(port),
            None => Err((RstCode::Refused, "the phone is gone".into())),
        });
        let host = RelayHost::phone(carrier, agreed, connector);
        self.lock().live.push(Arc::new(Live {
            host,
            ctrl,
            closing,
            socket,
        }));
    }

    /// `session.closing` `reason` with no RST at all before it (a phone with
    /// no stream open), then the socket closes.
    pub fn close_with_event_only(&self, reason: EndReason) {
        let live = std::mem::take(&mut self.lock().live);
        for l in live {
            let _ = l
                .ctrl
                .send(closing_frame(&format!("relay_{}", reason.word())));
            let _ = l.ctrl.send(CLOSE.to_vec());
            *l.closing.lock().unwrap() = None;
        }
    }

    /// The loopback connector (LoopbackConnector): the switch, the port, the
    /// adb probe, then the pipe's connect.
    fn connect(&self, port: u16) -> Result<(TcpStream, First), (RstCode, String)> {
        let (adbd, on) = {
            let mut g = self.lock();
            g.opens += 1;
            (g.adbd, g.switch && g.notifications)
        };
        if !on || port < 1024 {
            return Err((RstCode::Policy, "the phone refuses".into()));
        }
        // (the receive buffer set before the connect, as LoopbackConnector does)
        let open = || {
            crate::connect_with_buffers(adbd, buddy_companion::relay::sock::BUFFER_MIN as i32)
                .map_err(|e| (RstCode::Refused, e.to_string()))
        };
        let first = probe(open()?).map_err(|_| (RstCode::NotAdb, "not adb".into()))?;
        Ok((open()?, first))
    }
}

/// The adb probe: CNXN, and the shape of the answer's header.
fn probe(mut s: TcpStream) -> io::Result<First> {
    s.set_read_timeout(Some(Duration::from_secs(5)))?;
    s.write_all(
        &adbwire::Packet::new(adbwire::CNXN, adbwire::VERSION, 4096, b"host::\0").encode(),
    )?;
    let mut h = [0u8; 24];
    s.read_exact(&mut h)?;
    let w = adbwire::header(&h)?;
    match w[0] {
        adbwire::AUTH if w[1] == 1 && (1..=1024).contains(&w[3]) => Ok(First::Auth),
        adbwire::STLS if w[3] == 0 => Ok(First::Stls),
        adbwire::CNXN => Ok(First::Cnxn),
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}

/// A relay frame's bytes, before the seal.
fn relay_frame(payload: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(5 + payload.len());
    f.extend_from_slice(&((payload.len() + 1) as u32).to_be_bytes());
    f.push(KIND_RELAY);
    f.extend_from_slice(payload);
    f
}

/// The `session.closing` event's frame.
pub(crate) fn closing_frame(reason: &str) -> Vec<u8> {
    crate::companion::json_frame(&json!({"event": "session.closing", "data": {"reason": reason}}))
}

struct PhoneCarrier {
    inbound: Receiver<Vec<u8>>,
    ctrl: Sender<Vec<u8>>,
    closing: Arc<Mutex<Option<String>>>,
}

impl Carrier for PhoneCarrier {
    fn send(&self, payload: &[u8]) -> io::Result<()> {
        // (as a socket write: it waits while the link is busy, so what the
        // machine puts first - control before DATA - is first on the wire)
        let began = Instant::now();
        while self.ctrl.len() >= 2 && began.elapsed() < Duration::from_secs(60) {
            std::thread::sleep(Duration::from_millis(1));
        }
        self.ctrl
            .send(relay_frame(payload))
            .map_err(|_| io::ErrorKind::BrokenPipe.into())
    }

    fn recv(&self) -> io::Result<Vec<u8>> {
        self.inbound
            .recv()
            .map_err(|_| io::ErrorKind::UnexpectedEof.into())
    }

    fn close(&self) {
        if let Some(reason) = self.closing.lock().unwrap().take() {
            let _ = self.ctrl.send(closing_frame(&reason));
        }
        let _ = self.ctrl.send(CLOSE.to_vec());
    }
}

/// A delay line: what comes out of the returned channel went into `from`
/// `delay` earlier. It ends when `from` does.
fn delayed(from: Receiver<Vec<u8>>, delay: Duration) -> Receiver<Vec<u8>> {
    let (in_tx, in_rx) = unbounded::<(Instant, Vec<u8>)>();
    let (out_tx, out_rx) = unbounded();
    let stamp = std::thread::Builder::new()
        .name("fake-delay-in".into())
        .spawn(move || {
            while let Ok(f) = from.recv() {
                if in_tx.send((Instant::now() + delay, f)).is_err() {
                    return;
                }
            }
        });
    let pass = std::thread::Builder::new()
        .name("fake-delay-out".into())
        .spawn(move || {
            while let Ok((due, f)) = in_rx.recv() {
                std::thread::sleep(due.saturating_duration_since(Instant::now()));
                if out_tx.send(f).is_err() {
                    return;
                }
            }
        });
    // (no thread: the channel is closed, and the session ends at once)
    drop((stamp, pass));
    out_rx
}

/// The channel a session's relay frames go into.
pub(crate) fn inbound() -> (Sender<Vec<u8>>, Receiver<Vec<u8>>) {
    unbounded()
}
