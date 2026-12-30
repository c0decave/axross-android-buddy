//! The relay's carrier: the companion's sealed session (PROTOCOL.md sections
//! 13 and 14). Relay frames travel as inner kind 0x10 inside SEALED.
//!
//! Only a session that is sealed **and** proved the pinned key is taken: any
//! other is refused before the first byte of the relay. The session is used
//! up (one job per session): after `relay.enable` it serves only the relay.
//!
//! The two rules of [`Carrier`]: a frame that cannot be written does not end
//! the session (the reader goes on delivering what the phone had sent), and
//! `session.closing` is noted by the session's reader before it goes on and
//! read by the host before it concludes anything.

use std::fmt;
use std::io;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use crossbeam_channel::{Receiver, bounded};

use super::enable::{self, Agreed, EnableError};
use super::host::{Carrier, Clock, HostConfig, OnCnxn, RelayHost, real_clock};
use super::listener::{Accepted, Gate};
use crate::session::{Error, RelayTap, Session};

/// The longest `relay.enable` waits for its answer.
pub const ENABLE_TIMEOUT: Duration = Duration::from_secs(10);
/// Relay frames waiting for the host's reader (it never waits for a socket;
/// this only bounds a hostile peer).
const QUEUE: usize = 256;

/// Why there is no relay over this session.
#[derive(Debug)]
pub enum CarrierError {
    /// The session is not sealed with the pinned key: nothing was sent.
    NotSealed,
    /// The phone refused `relay.enable`, or answered something else.
    Refused(EnableError),
    /// The session failed.
    Session(Error),
}

impl fmt::Display for CarrierError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CarrierError::NotSealed => f.write_str(
                "the relay needs the encrypted session with the paired companion: nothing was sent",
            ),
            CarrierError::Refused(e) => write!(f, "{e}"),
            CarrierError::Session(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for CarrierError {}

/// A [`Carrier`] over a relay-enabled session. Dropping it closes the session.
pub struct SealedCarrier {
    session: Session,
    frames: Receiver<Vec<u8>>,
}

impl fmt::Debug for SealedCarrier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SealedCarrier").finish_non_exhaustive()
    }
}

/// Sends `relay.enable` on `session` and reads the answer (every one of
/// section 14). `silence` and `window` are what is asked for; what the phone
/// agreed to is returned, and both sides use exactly that.
pub fn enable(
    session: Session,
    silence: Duration,
    window: u32,
) -> Result<(Arc<SealedCarrier>, Agreed), CarrierError> {
    let wire = session.wire();
    if !wire.sealed_and_pinned() {
        return Err(CarrierError::NotSealed);
    }
    let (tx, rx) = bounded(QUEUE);
    *wire.relay.lock().unwrap_or_else(|e| e.into_inner()) = Some(RelayTap {
        enable_id: None,
        on: false,
        frames: Some(tx),
        closing: None,
    });
    let answer = session
        .call(
            "relay.enable",
            enable::request(silence, window),
            ENABLE_TIMEOUT,
        )
        .map_err(|e| match e {
            Error::Remote { code, data, .. } => {
                CarrierError::Refused(EnableError::from_remote(&code, &data))
            }
            e => CarrierError::Session(e),
        })?;
    let agreed = enable::read_answer(&answer).map_err(CarrierError::Refused)?;
    Ok((
        Arc::new(SealedCarrier {
            session,
            frames: rx,
        }),
        agreed,
    ))
}

impl SealedCarrier {
    /// The session's heartbeat is off and its events are not read: what the
    /// companion said at `hello`.
    pub fn session(&self) -> &Session {
        &self.session
    }

    /// A frame could not be written: nothing more is sent, the receiving goes on.
    pub fn send_failed(&self) -> bool {
        self.session.wire().relay_send_failed()
    }

    /// Test hook: the longest a frame's write may take from now on (zero:
    /// the next write fails).
    #[doc(hidden)]
    pub fn set_send_timeout(&self, t: Duration) {
        self.session
            .wire()
            .relay_write_ms
            .store(t.as_millis() as u64, Ordering::SeqCst);
    }
}

impl Carrier for SealedCarrier {
    fn send(&self, frame: &[u8]) -> io::Result<()> {
        self.session.wire().send_relay(&[frame])
    }

    fn send_all(&self, frames: &[Vec<u8>]) -> io::Result<()> {
        let frames: Vec<&[u8]> = frames.iter().map(Vec::as_slice).collect();
        self.session.wire().send_relay(&frames)
    }

    fn recv(&self) -> io::Result<Vec<u8>> {
        self.frames
            .recv()
            .map_err(|_| io::ErrorKind::UnexpectedEof.into())
    }

    fn close(&self) {
        self.session.wire().cancel();
    }

    fn closing_reason(&self) -> Option<String> {
        self.session
            .wire()
            .relay
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .and_then(|t| t.closing.clone())
    }
}

/// What the computer's relay over a sealed session is set up with.
pub struct RelayConfig {
    /// Silence before a PING, as asked for (clamped by the phone).
    pub silence: Duration,
    /// The window asked for ([`enable::window_for_link`]).
    pub window: u32,
    /// adbd's port on the phone.
    pub adbd_port: u16,
    pub on_cnxn: OnCnxn,
    pub gate: Option<Gate>,
    /// The timers' clock ([`real_clock`]; tests: a virtual one).
    pub clock: Clock,
}

impl RelayConfig {
    pub fn new(window: u32, adbd_port: u16) -> RelayConfig {
        RelayConfig {
            silence: enable::SILENCE_DEFAULT,
            window,
            adbd_port,
            on_cnxn: OnCnxn::Refuse,
            gate: None,
            clock: real_clock(),
        }
    }
}

/// `relay.enable` on `session`, then the computer's relay over it: the
/// connections `accepted` gives (a [`super::listener::Listener`]'s) are
/// carried to the phone.
pub fn start(
    session: Session,
    cfg: RelayConfig,
    accepted: Receiver<Accepted>,
) -> Result<(RelayHost, Agreed), CarrierError> {
    let (carrier, agreed) = enable(session, cfg.silence, cfg.window)?;
    let host = RelayHost::computer_with_clock(
        carrier,
        HostConfig {
            agreed,
            adbd_port: cfg.adbd_port,
            on_cnxn: cfg.on_cnxn,
            gate: cfg.gate,
        },
        accepted,
        cfg.clock,
    );
    Ok((host, agreed))
}
