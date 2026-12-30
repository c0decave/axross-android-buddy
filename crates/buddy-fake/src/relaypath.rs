//! The harness: the computer's relay brought up over the fake companion, as
//! the program will do it (session, `relay.enable`, the listener, the adb
//! server's connect), and the whole path for a fake server's phone
//! ([`RoutedPhone`]): every service of that phone goes adb server -> relay
//! listener -> relay -> sealed carrier -> fake companion -> fake adbd.
//! Tests only.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use buddy_adb::{Adb, Server, Transport};
use buddy_companion::relay::carrier::{self, CarrierError, RelayConfig};
use buddy_companion::relay::enable::{self, Agreed};
use buddy_companion::relay::host::RelayHost;
use buddy_companion::relay::listener::Listener;
use buddy_companion::relay::peer::PeerPolicy;
use buddy_companion::relay::supervisor::{self, Link, Model, Plan};
use buddy_companion::secure::{self, BuddyKey, Pin, Policy, PublicKey};
use buddy_companion::{Session, Token};

use crate::adbd::{Backend, FakeAdbd, Greeting};
use crate::adbhost::AdbHost;
use crate::{FakeCompanion, FakeIdentity, FakeRelay, FakeServer, Phone};

/// What waits between a service and the fake adbd, each way.
pub(crate) const SERVICE_BUFFER: i32 = 16 * 1024;

static NEXT: AtomicU64 = AtomicU64::new(1);

/// A phone paired with this computer whose companion offers the relay.
pub struct Paired {
    pub phone: Phone,
    pub relay: FakeRelay,
    pub token: Token,
    /// The carrier's serial (the pairing policy is per transport).
    pub serial: String,
}

/// A companion phone for the carrier, paired, with the relay's switch on;
/// adbd is at `adbd` on its loopback. The policy for `Paired::serial` is set.
pub fn paired_phone(adbd: SocketAddr) -> Paired {
    let identity = FakeIdentity::ed25519();
    let key = Arc::new(BuddyKey::generate());
    let relay = FakeRelay::new(adbd);
    let token = Token::generate();
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    let serial = format!("10.99.{}.{}:5555", std::process::id() % 250, n);
    let pin = PublicKey::from_parts(identity.alg(), &crate::secure::hex(&identity.public()))
        .expect("the fake's key");
    let mine = key.public();
    let mut c = FakeCompanion::new();
    c.paired_buddy = Some((mine.alg().name().into(), mine.bytes().to_vec()));
    c.identity = Some(identity);
    c.relay = Some(relay.clone());
    c.tokens.push(token.hex().to_owned());
    let mut phone = Phone::default().with_companion(c);
    phone.abstract_sockets.insert("axross-companion".into());
    secure::set_policy(
        &serial,
        Some(Policy {
            key: Some(key),
            pins: vec![Pin {
                phone: serial.clone(),
                key: pin,
            }],
            expect: Some(serial.clone()),
        }),
    );
    Paired {
        phone,
        relay,
        token,
        serial,
    }
}

/// The computer's relay over one sealed session.
pub struct RelayPath {
    /// Dropped before the listener.
    pub host: RelayHost,
    pub listener: Listener,
    pub agreed: Agreed,
}

impl RelayPath {
    /// Session, `relay.enable`, listener. `cfg.gate` is the listener's.
    pub fn start(
        adb: &Adb,
        t: &Transport,
        token: &Token,
        mut cfg: RelayConfig,
    ) -> Result<RelayPath, CarrierError> {
        let session = Session::open(adb, t, token, "test").map_err(CarrierError::Session)?;
        let listener = Listener::bind(PeerPolicy::SameUser)
            .map_err(|e| CarrierError::Session(buddy_companion::Error::Protocol(e.to_string())))?;
        cfg.gate = Some(listener.gate.clone());
        let (host, agreed) = carrier::start(session, cfg, listener.accepted().clone())?;
        Ok(RelayPath {
            host,
            listener,
            agreed,
        })
    }

    /// What `adb connect 127.0.0.1:N` does.
    pub fn connect(&self) -> io::Result<Arc<AdbHost>> {
        self.listener.gate.open_window(Instant::now());
        AdbHost::connect(self.listener.addr())
    }
}

/// The window the harness asks for (`BUDDY_FAKE_RELAY_WINDOW`, else the
/// protocol's default).
pub fn window_from_env() -> u32 {
    std::env::var("BUDDY_FAKE_RELAY_WINDOW")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(enable::WINDOW_DEFAULT)
}

/// The backend of a fake adbd that serves `phone` (a phone of the fake server
/// at `server`), past the server's own status.
pub fn backend(server: SocketAddr, phone: &Arc<Mutex<Phone>>) -> Backend {
    backend_of(server, crate::phone_key(phone))
}

fn backend_of(server: SocketAddr, key: usize) -> Backend {
    Arc::new(move |service: &[u8]| {
        // (a phone's service writes to adbd over a local socket with a small
        // buffer: a loopback's grows to megabytes, which queue ahead of
        // whatever the service says next)
        let mut s = crate::connect_with_buffers(server, SERVICE_BUFFER)?;
        s.set_nodelay(true)?;
        request(&mut s, format!("host:direct:{key}").as_bytes())?;
        status(&mut s)?;
        request(&mut s, service)?;
        status(&mut s)?;
        Ok(s)
    })
}

fn request(s: &mut TcpStream, r: &[u8]) -> io::Result<()> {
    let mut m = format!("{:04x}", r.len()).into_bytes();
    m.extend_from_slice(r);
    s.write_all(&m)
}

fn status(s: &mut TcpStream) -> io::Result<()> {
    let mut st = [0u8; 4];
    s.read_exact(&mut st)?;
    if &st == b"OKAY" {
        Ok(())
    } else {
        Err(io::ErrorKind::ConnectionRefused.into())
    }
}

/// The whole path for one phone of a fake server, with a fake server of its
/// own for the carrier.
pub struct RoutedPhone {
    state: Arc<Mutex<Option<Stack>>>,
    server: SocketAddr,
    key: usize,
    /// What the phone says its serial number is: what the supervisor checks.
    phone_serial: String,
    /// The phone's link as the server models it (latency, bytes a second):
    /// it is the **carrier** that goes over it.
    link: (Duration, u64),
}

/// Every routed phone's stack, for [`take_down_idle`].
static STACKS: Mutex<Vec<Weak<Mutex<Option<Stack>>>>> = Mutex::new(Vec::new());

/// An idle stack this long unused is taken down by [`take_down_idle`].
const IDLE: Duration = Duration::from_millis(300);

/// Takes down every relay stack that carries no service now and has not been
/// asked for one lately: the harness's own threads and sockets are not the
/// code's, and a count of the code's must not see them (the leak checks). A
/// service the code holds open (a leak included) keeps its stack. A stack
/// taken down is brought up again by the next service.
pub(crate) fn take_down_idle() {
    let all: Vec<_> = {
        let mut g = STACKS.lock().unwrap_or_else(|e| e.into_inner());
        g.retain(|w| w.strong_count() > 0);
        g.iter().filter_map(Weak::upgrade).collect()
    };
    for state in all {
        let taken = match state.try_lock() {
            Ok(mut g) => {
                if g.as_ref()
                    .is_some_and(|s| s.host.open_streams() == 0 && s.used.elapsed() >= IDLE)
                {
                    g.take()
                } else {
                    None
                }
            }
            // (being brought up or asked right now)
            Err(_) => None,
        };
        drop(taken);
    }
}

struct Stack {
    /// The last time a service was asked of it.
    used: Instant,
    host: Arc<AdbHost>,
    /// Dropped before the listener.
    up: RelayHost,
    _listener: Listener,
    _adbd: FakeAdbd,
    _carrier: FakeServer,
    serial: String,
}

impl Drop for Stack {
    fn drop(&mut self) {
        secure::set_policy(&self.serial, None);
    }
}

impl RoutedPhone {
    pub(crate) fn new(
        server: SocketAddr,
        key: usize,
        phone_serial: String,
        link: (Duration, u64),
    ) -> RoutedPhone {
        let state = Arc::new(Mutex::new(None));
        STACKS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Arc::downgrade(&state));
        RoutedPhone {
            state,
            server,
            key,
            phone_serial,
            link,
        }
    }

    fn bring_up(&self) -> io::Result<Stack> {
        let other = |e: &dyn std::fmt::Display| io::Error::other(e.to_string());
        let adbd = FakeAdbd::start(Greeting::Auth, backend_of(self.server, self.key))?;
        let p = paired_phone(adbd.addr());
        let (latency, bps) = self.link;
        // (the carrier has the link's speed; its latency is a delay line at
        // the phone, so that frames in flight do not wait for each other)
        p.relay.set_delay(latency);
        let mut carrier = FakeServer::start_direct();
        if bps > 0 {
            carrier = carrier.with_link(Duration::ZERO, bps);
        }
        let id = carrier.add_phone(&p.serial, p.phone);
        let adb = Adb::new(Server::new(carrier.addr).map_err(|e| other(&e))?);
        let t = Transport {
            serial: p.serial.clone(),
            transport_id: Some(id),
        };
        // (the program's own steps and state: the supervisor's)
        let serial_number = self.phone_serial.clone();
        let session = Session::open(&adb, &t, &p.token, "test").map_err(|e| other(&e))?;
        let listener = Listener::bind(PeerPolicy::SameUser)?;
        let serial = listener.addr().to_string();
        carrier.expect_connect(&serial, Arc::new(Mutex::new(Phone::default())));
        let mut model = Model::new();
        model.carrier(true);
        let up = supervisor::bring_up(
            &Plan {
                adb: &adb,
                phone: &serial_number,
                adbd_port: 5555,
                link: Link {
                    kbit_s: (bps > 0).then_some((bps * 8 / 1000) as u32),
                    factor: 1,
                },
                cancel: &buddy_adb::Cancel::new(),
            },
            session,
            &listener,
        )
        .map_err(|e| other(&e.fail))?;
        model.up(Instant::now());
        buddy_adb::gate::set_relay(&serial, Some(model.gate()));
        let host = carrier
            .relay_connection(&serial)
            .ok_or_else(|| other(&"the server holds no connection to the relay"))?;
        // (so a whole run over the relay can show which tests went through it)
        if let Some(f) = std::env::var_os("BUDDY_FAKE_RELAY_TRACE")
            && let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(f)
        {
            let _ = writeln!(
                f,
                "{}",
                std::env::current_exe().map_or_else(
                    |_| "?".into(),
                    |p| p
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                )
            );
        }
        Ok(Stack {
            used: Instant::now(),
            host,
            up: up.host,
            _listener: listener,
            _adbd: adbd,
            _carrier: carrier,
            serial: p.serial,
        })
    }

    /// A stream to `service` over the relay (brought up, or brought up again
    /// after it ended).
    pub fn open(&self, service: &[u8]) -> io::Result<TcpStream> {
        let host = {
            let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if !g
                .as_ref()
                .is_some_and(|s| s.host.is_alive() && s.up.is_running())
            {
                *g = None;
                *g = Some(self.bring_up()?);
            }
            let s = g.as_mut().unwrap();
            s.used = Instant::now();
            s.host.clone()
        };
        host.open(service)
    }

    /// Streams the phone's side still has open (tests).
    pub fn live(&self) -> usize {
        self.state
            .lock()
            .unwrap()
            .as_ref()
            .map_or(0, |s| s.host.open_streams())
    }
}
