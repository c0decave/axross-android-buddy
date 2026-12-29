//! The harness: the computer's relay brought up over the fake companion, as
//! the program will do it (session, `relay.enable`, the listener, the adb
//! server's connect), and the whole path for a fake server's phone
//! ([`RoutedPhone`]): every service of that phone goes adb server -> relay
//! listener -> relay -> sealed carrier -> fake companion -> fake adbd.
//! Tests only.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use buddy_adb::{Adb, Server, Transport};
use buddy_companion::relay::carrier::{self, CarrierError, RelayConfig};
use buddy_companion::relay::enable::{self, Agreed};
use buddy_companion::relay::host::RelayHost;
use buddy_companion::relay::listener::Listener;
use buddy_companion::relay::peer::PeerPolicy;
use buddy_companion::secure::{self, BuddyKey, Pin, Policy, PublicKey};
use buddy_companion::{Session, Token};

use crate::adbd::{Backend, FakeAdbd, Greeting};
use crate::adbhost::AdbHost;
use crate::{FakeCompanion, FakeIdentity, FakeRelay, FakeServer, Phone};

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
    Arc::new(move |service: &str| {
        let mut s = TcpStream::connect(server)?;
        s.set_nodelay(true)?;
        request(&mut s, format!("host:direct:{key}").as_bytes())?;
        status(&mut s)?;
        request(&mut s, service.as_bytes())?;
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
    state: Mutex<Option<Stack>>,
    server: SocketAddr,
    key: usize,
}

struct Stack {
    host: Arc<AdbHost>,
    path: RelayPath,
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
    pub(crate) fn new(server: SocketAddr, key: usize) -> RoutedPhone {
        RoutedPhone {
            state: Mutex::new(None),
            server,
            key,
        }
    }

    fn bring_up(&self) -> io::Result<Stack> {
        let other = |e: &dyn std::fmt::Display| io::Error::other(e.to_string());
        let adbd = FakeAdbd::start(Greeting::Auth, backend_of(self.server, self.key))?;
        let p = paired_phone(adbd.addr());
        let carrier = FakeServer::start_direct();
        let id = carrier.add_phone(&p.serial, p.phone);
        let adb = Adb::new(Server::new(carrier.addr).map_err(|e| other(&e))?);
        let t = Transport {
            serial: p.serial.clone(),
            transport_id: Some(id),
        };
        let cfg = RelayConfig {
            on_cnxn: buddy_companion::relay::host::OnCnxn::Warn,
            ..RelayConfig::new(window_from_env(), 5555)
        };
        let path = RelayPath::start(&adb, &t, &p.token, cfg).map_err(|e| other(&e))?;
        let host = path.connect()?;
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
            host,
            path,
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
                .is_some_and(|s| s.host.is_alive() && s.path.host.is_running())
            {
                *g = None;
                *g = Some(self.bring_up()?);
            }
            g.as_ref().unwrap().host.clone()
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
