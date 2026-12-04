//! The Modem tab's work, on workers (SPEC section 9: the tab only draws and
//! sends commands here).
//!
//! - one AT session per phone or serial port: a stream job owning the link
//!   ([`start_session`]); commands queue and run one at a time, never
//!   interleaved; what arrives between them is read as unsolicited codes;
//! - the radio's facts without root, read again while the tab is shown
//!   ([`info_stream`]): `dumpsys telephony.registry`, `gsm.*` properties
//!   and, where the companion offers `telephony.info`, its TelephonyManager;
//! - the catalog loaded and searched ([`load_catalog`], [`search`]);
//! - gate A's identity read, the journal of commands that change things,
//!   an explicit export, the serial ports, the devinfo report.
//!
//! IMEI, IMSI, ICCID, phone numbers and cell ids never leave here in a log:
//! answers go to the window only; the journal gets the command with them
//! masked and how it ended, never the answer. Nothing here logs content:
//! the log lines are the job names the runtime writes.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use buddy_adb::{Cancel, Ctl};
use buddy_device::Device;
use buddy_device::identity::{self, Identity};
use buddy_modem::catalog::{Catalog, Query};
use buddy_modem::frame::{AtSession, Options, Response, Status};
use buddy_modem::link::Link;
use buddy_modem::phone::{PhoneLink, Root};
use buddy_modem::risk::Risk;
use buddy_modem::serial::{SerialLink, Settings as SerialSettings};
use buddy_modem::support::Support;
use buddy_modem::telephony::ModemInfo;
use crossbeam_channel::{Receiver, Sender};

use crate::jobs::{DeviceKey, Event, Jobs};

/// What the workers tell the tab. `key` of the event: the phone, or None
/// for the serial modems of this computer.
#[derive(Debug)]
pub enum ModemEvent {
    Catalog(Result<Arc<Catalog>, String>),
    Search {
        seq: u64,
        hits: Vec<usize>,
    },
    /// The model, its modem and the AT transport, and root as the phone
    /// shows it without being asked.
    Support(Result<(Box<Support>, buddy_modem::support::RootHint), String>),
    Info(Result<ModemInfo, String>),
    /// The AT session `id`: started (what it is), or ended (why).
    Ready {
        id: u64,
        what: String,
    },
    Ended {
        id: u64,
        why: String,
    },
    Answer {
        id: u64,
        job: u64,
        response: Box<Response>,
    },
    Urcs {
        id: u64,
        lines: Vec<String>,
    },
    /// Gate A's identity read for the question `seq`.
    Identity {
        seq: u64,
        result: Result<Identity, String>,
    },
    Ports(Vec<buddy_modem::serial::PortInfo>),
    Devinfo(Result<buddy_modem::devinfo::Report, String>),
    /// A result to say (text, is an error).
    Note(String, bool),
}

fn send(jobs: &Jobs, key: &Option<DeviceKey>, ev: ModemEvent) -> bool {
    jobs.send(
        Event::Modem {
            key: key.clone(),
            ev,
        },
        None,
    )
}

// --- the catalog ---

static BASE: OnceLock<Arc<Catalog>> = OnceLock::new();

/// The embedded catalog (read once per run), plus a user's file.
pub fn load_catalog(jobs: &Jobs, key: Option<DeviceKey>, user_file: Option<PathBuf>) {
    jobs.spawn("modem-catalog", move |jobs| {
        let result = base().and_then(|b| match &user_file {
            None => Ok(b),
            Some(p) => {
                let text = read_capped(p, 4 << 20)?;
                let mut c = (*b).clone();
                c.load_tsv(&text, &p.display().to_string(), true)?;
                Ok(Arc::new(c))
            }
        });
        send(jobs, &key, ModemEvent::Catalog(result));
    });
}

// gui-worker: called by load_catalog's worker
fn base() -> Result<Arc<Catalog>, String> {
    if let Some(c) = BASE.get() {
        return Ok(c.clone());
    }
    let c = Arc::new(Catalog::embedded()?);
    Ok(BASE.get_or_init(|| c).clone())
}

// gui-worker: a user's catalog file, read by a worker
fn read_capped(p: &std::path::Path, max: u64) -> Result<String, String> {
    use std::io::Read;
    let f = std::fs::File::open(p).map_err(|e| format!("{}: {e}", p.display()))?;
    let mut b = Vec::new();
    f.take(max + 1)
        .read_to_end(&mut b)
        .map_err(|e| e.to_string())?;
    if b.len() as u64 > max {
        return Err(format!("{}: larger than {} MB", p.display(), max >> 20));
    }
    String::from_utf8(b).map_err(|_| format!("{}: not UTF-8 text", p.display()))
}

/// Searches the catalog (2 MB of text: never on the GUI thread).
pub fn search(jobs: &Jobs, key: Option<DeviceKey>, seq: u64, catalog: Arc<Catalog>, q: Query) {
    jobs.spawn("modem-search", move |jobs| {
        let hits = catalog.search(&q);
        send(jobs, &key, ModemEvent::Search { seq, hits });
    });
}

// --- the phone, without root ---

pub fn detect(jobs: &Jobs, key: DeviceKey, dev: Device) {
    jobs.spawn("modem-detect", move |jobs| {
        let r = buddy_modem::support::detect(&dev);
        // (the model and the verdict's kind: nothing private)
        match &r {
            Ok((s, root)) => log::debug!(
                "modem: {} ({}), modem {}, AT {}, root {root:?}",
                s.model,
                s.device,
                s.modem,
                match s.verdict {
                    buddy_modem::support::Verdict::Supported => "supported",
                    buddy_modem::support::Verdict::Unverified(_) => "unverified",
                    buddy_modem::support::Verdict::Unsupported(_) => "not supported",
                }
            ),
            Err(_) => log::debug!("modem: the phone could not be checked"),
        }
        let r = r.map(|(s, root)| (Box::new(s), root));
        send(jobs, &Some(key), ModemEvent::Support(r));
    });
}

/// How often the radio's facts are read while the tab is shown.
pub const INFO_EVERY: Duration = Duration::from_secs(2);
/// A companion that could not be reached is tried again after this.
pub const COMPANION_RETRY: Duration = Duration::from_secs(60);

/// Reads the radio's facts every [`INFO_EVERY`] until `cancel`; the
/// companion's `telephony.info` is asked too when `trust` is given and it
/// offers it (one session, kept).
pub fn info_stream(
    jobs: &Jobs,
    key: DeviceKey,
    dev: Device,
    companion: Option<buddy_companion::setup::Trust>,
    cancel: Cancel,
) {
    jobs.spawn("modem-info", move |jobs| {
        let k = Some(key);
        let mut session: Option<buddy_companion::Session> = None;
        let mut tried: Option<Instant> = None;
        let mut companion_note: Option<String> = None;
        while !cancel.is_cancelled() {
            let started = Instant::now();
            let mut r = buddy_modem::telephony::read(&dev);
            if let (Some(trust), Ok(info)) = (companion, r.as_mut()) {
                if session.as_ref().is_none_or(|s| !s.is_open())
                    && tried.is_none_or(|t| t.elapsed() >= COMPANION_RETRY)
                {
                    tried = Some(Instant::now());
                    match companion_session(&dev, trust) {
                        Ok(s) => {
                            companion_note = None;
                            session = Some(s);
                        }
                        Err(e) => {
                            companion_note = Some(e);
                            session = None;
                        }
                    }
                }
                if let Some(s) = &session {
                    if s.hello.has("telephony.info") {
                        match s.call("telephony.info", serde_json::json!({}), Duration::from_secs(5)) {
                            Ok(v) => {
                                let sims = buddy_modem::telephony::from_companion(&v);
                                buddy_modem::telephony::merge(info, sims);
                                info.sources.push("companion telephony.info".into());
                            }
                            Err(e) => info.notes.push(format!("companion: {e}")),
                        }
                    } else {
                        info.notes.push(
                            "the companion installed has no telephony.info (revision 5): facts from dumpsys only".into(),
                        );
                    }
                }
                if let Some(n) = &companion_note {
                    info.notes.push(format!("companion: {n}"));
                }
            }
            if !send(jobs, &k, ModemEvent::Info(r)) {
                break;
            }
            // (the rest of the period, in slices: a cancel ends it at once)
            while !cancel.is_cancelled() && started.elapsed() < INFO_EVERY {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        if let Some(s) = session {
            s.close();
        }
    });
}

// gui-worker: the info stream's companion session
fn companion_session(
    dev: &Device,
    trust: buddy_companion::setup::Trust,
) -> Result<buddy_companion::Session, String> {
    use buddy_companion::setup;
    let inst = setup::find(dev, trust).map_err(|e| e.to_string())?;
    let token = buddy_companion::auth::Token::generate();
    setup::start(dev, &inst, &token).map_err(|e| e.to_string())?;
    setup::connect(
        dev,
        &inst,
        &token,
        env!("CARGO_PKG_VERSION"),
        Duration::from_secs(8),
    )
    .map_err(|e| e.to_string())
}

// --- the AT session ---

/// Where a session's link goes.
#[derive(Clone)]
pub enum Kind {
    /// The phone's `/dev/umts_router`, as root.
    Phone(Device),
    /// A serial port of this computer.
    Serial(String, SerialSettings),
}

/// A check right before a command is sent (gate A's second half).
#[derive(Clone)]
pub enum Check {
    None,
    /// The phone must still be the one asked about.
    Identity(Box<Identity>),
}

/// A note for the journal of commands that change things.
#[derive(Clone)]
pub struct JournalNote {
    /// The phone's serial or the port.
    pub target: String,
    pub risk: Risk,
    pub research: bool,
}

/// One command for the session.
#[derive(Clone)]
pub struct Job {
    pub id: u64,
    pub command: String,
    /// A message body after the `> ` prompt (`AT+CMGS`).
    pub body: Option<String>,
    pub slow: bool,
    pub check: Check,
    pub journal: Option<JournalNote>,
}

/// The running session (dropping it ends the session).
pub struct SessionHandle {
    pub id: u64,
    tx: Sender<Job>,
    cancel: Cancel,
}

impl SessionHandle {
    /// Queues a command (false: the session is gone).
    pub fn run(&self, job: Job) -> bool {
        self.tx.send(job).is_ok()
    }

    /// Ends the session: the running command is cancelled, the queue left.
    pub fn stop(&self) {
        self.cancel.cancel();
    }
}

impl Drop for SessionHandle {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// Starts a session: the link opened on a worker, then commands from the
/// queue one at a time.
pub fn start_session(jobs: &Jobs, key: Option<DeviceKey>, kind: Kind) -> SessionHandle {
    let id = crate::jobs::worker_id();
    let (tx, rx) = crossbeam_channel::unbounded::<Job>();
    let cancel = Cancel::new();
    let c = cancel.clone();
    jobs.spawn("modem", move |jobs| {
        let ended = |why: String| {
            send(jobs, &key, ModemEvent::Ended { id, why });
        };
        let opened: Result<Opened, String> = match &kind {
            Kind::Phone(dev) => open_phone(dev, &c)
                .map(|(l, p)| (Box::new(l) as Box<dyn Link>, p, Some(dev.clone()))),
            Kind::Serial(path, s) => SerialLink::open(path, s)
                .map(|l| (Box::new(l) as Box<dyn Link>, Vec::new(), None))
                .map_err(|e| e.to_string()),
        };
        let (link, pending, dev) = match opened {
            Ok(x) => x,
            Err(e) => {
                log::debug!("modem: the AT channel did not open");
                return ended(e);
            }
        };
        log::debug!(
            "modem: AT channel ready ({})",
            if dev.is_some() {
                "the phone's modem"
            } else {
                "a serial port"
            }
        );
        let what = link.describe();
        let mut at = AtSession::with_pending(link, pending);
        if !send(jobs, &key, ModemEvent::Ready { id, what }) {
            return;
        }
        serve(jobs, &key, id, &mut at, dev.as_ref(), &rx, &c);
    });
    SessionHandle { id, tx, cancel }
}

/// A link opened: the link, bytes that came first, the phone.
type Opened = (Box<dyn Link>, Vec<u8>, Option<Device>);

// gui-worker: the session's worker
fn open_phone(dev: &Device, cancel: &Cancel) -> Result<(PhoneLink, Vec<u8>), String> {
    let root = match buddy_device::packages::detect_root(dev).map_err(|e| e.to_string())? {
        buddy_device::packages::Root::Adbd => Root::Adbd,
        buddy_device::packages::Root::Su => Root::Su,
        buddy_device::packages::Root::No => {
            return Err("the phone gives no root (su): the AT channel needs it - the Radio facts work without".into());
        }
    };
    PhoneLink::open(dev, root, cancel).map_err(|e| e.to_string())
}

// gui-worker: the session's worker
fn serve(
    jobs: &Jobs,
    key: &Option<DeviceKey>,
    id: u64,
    at: &mut AtSession<Box<dyn Link>>,
    dev: Option<&Device>,
    rx: &Receiver<Job>,
    cancel: &Cancel,
) {
    let why = loop {
        if cancel.is_cancelled() {
            break "ended".to_owned();
        }
        // between commands: what arrives is unsolicited
        if let Err(e) = at.poll(Duration::from_millis(100)) {
            break e.to_string();
        }
        let urcs = at.take_urcs();
        if !urcs.is_empty() && !send(jobs, key, ModemEvent::Urcs { id, lines: urcs }) {
            return;
        }
        let job = match rx.try_recv() {
            Ok(j) => j,
            Err(crossbeam_channel::TryRecvError::Empty) => continue,
            Err(crossbeam_channel::TryRecvError::Disconnected) => break "ended".to_owned(),
        };
        let response = run_job(at, dev, &job, cancel);
        // (how it ended and how long it took - never the command or the
        // answer: they may carry an IMEI, a number or a cell id)
        log::debug!(
            "modem: a command ended: {}, {} ms",
            response.status.name(),
            response.elapsed.as_millis()
        );
        let lost = response.status == Status::Io;
        let detail = response.detail.clone();
        if !send(
            jobs,
            key,
            ModemEvent::Answer {
                id,
                job: job.id,
                response: Box::new(response),
            },
        ) {
            return;
        }
        if lost {
            break detail.unwrap_or_else(|| "the link failed".into());
        }
    };
    send(jobs, key, ModemEvent::Ended { id, why });
}

// gui-worker: one command on the session's worker
fn run_job(
    at: &mut AtSession<Box<dyn Link>>,
    dev: Option<&Device>,
    job: &Job,
    cancel: &Cancel,
) -> Response {
    // (gate A's second half: the phone is still the one asked about)
    if let (Check::Identity(i), Some(dev)) = (&job.check, dev)
        && let Err(e) = identity::verify(dev, i)
    {
        return Response::not_sent(&job.command, Status::Invalid, &format!("not sent: {e}"));
    }
    // (the policy once more on the worker: an identity writer never goes)
    if let Some(why) = buddy_modem::risk::not_offered(&job.command) {
        return Response::not_sent(
            &job.command,
            Status::Invalid,
            &format!("not offered: {why}"),
        );
    }
    let journal = job
        .journal
        .as_ref()
        .and_then(|n| journal_begin(n, &job.command).ok());
    let opts = if job.slow {
        Options::slow()
    } else {
        Options::default()
    };
    let stop = || cancel.is_cancelled();
    let r = match &job.body {
        Some(b) => at.execute_with_body(&job.command, b, &opts, &stop),
        None => at.execute(&job.command, &opts, &stop),
    };
    if let Some((path, token)) = journal {
        journal_end(&path, &token, &r);
    }
    r
}

// --- the journal ---

/// Where the journals of AT commands that change things go (beside the
/// fastboot ones).
pub fn journal_dir() -> PathBuf {
    let fb = crate::fb::journal_dir();
    fb.parent().map(|p| p.join("modem")).unwrap_or(fb)
}

// gui-worker: the session's worker
fn journal_begin(n: &JournalNote, command: &str) -> Result<(PathBuf, String), String> {
    let args = vec![
        "AT".to_owned(),
        n.risk.name().to_owned(),
        if n.research { "research" } else { "confirmed" }.to_owned(),
        // (identifiers, phone numbers and cell ids masked: the journal is
        // a file the log rules cover too)
        buddy_modem::mask::private_line(command),
    ];
    buddy_fastboot::run::journal::create(&journal_dir(), &n.target, &args)
        .map_err(|e| e.to_string())
}

// gui-worker: the session's worker
fn journal_end(path: &std::path::Path, token: &str, r: &Response) {
    use std::io::Write;
    let rc = match r.status {
        Status::Ok | Status::Connect | Status::Prompt => 0,
        Status::Error => 1,
        _ => 2,
    };
    if let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(path) {
        // (how it ended, never the answer: it may carry identifiers)
        let _ = writeln!(
            f,
            "status {} {}",
            r.status.name(),
            buddy_modem::mask::private_line(&r.terminal)
        );
        let _ = writeln!(f, "BUDDY-EXIT {token} {rc}");
        let _ = f.sync_all();
    }
}

// --- gate A, export, ports, devinfo ---

/// The phone's identity for the question `seq` (read when it opens).
pub fn read_identity(jobs: &Jobs, key: DeviceKey, dev: Device, seq: u64) {
    jobs.spawn("modem-identity", move |jobs| {
        let result = identity::read(&dev).map_err(|e| e.to_string());
        send(jobs, &Some(key), ModemEvent::Identity { seq, result });
    });
}

/// Writes `text` to a new file `name` in `dir` (0600; never over another).
pub fn export(jobs: &Jobs, key: Option<DeviceKey>, dir: PathBuf, name: String, text: String) {
    jobs.spawn("modem-export", move |jobs| {
        let r = write_new(&dir, &name, text.as_bytes());
        let ev = match r {
            Ok(p) => ModemEvent::Note(format!("Exported to {}", p.display()), false),
            Err(e) => ModemEvent::Note(format!("Export failed: {e}"), true),
        };
        send(jobs, &key, ev);
    });
}

// gui-worker: the export's worker (and the tests)
pub fn write_new(dir: &std::path::Path, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    use std::io::Write;
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, "txt"));
    for n in 0..1000 {
        let p = dir.join(if n == 0 {
            format!("{stem}.{ext}")
        } else {
            format!("{stem}-{n}.{ext}")
        });
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        match o.open(&p) {
            Ok(mut f) => {
                f.write_all(bytes).map_err(|e| e.to_string())?;
                f.sync_all().map_err(|e| e.to_string())?;
                return Ok(p);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("no free name".into())
}

/// Lists this computer's serial ports.
pub fn list_ports(jobs: &Jobs) {
    jobs.spawn("modem-ports", move |jobs| {
        send(jobs, &None, ModemEvent::Ports(buddy_modem::serial::ports()));
    });
}

/// Reads the devinfo partition as root (read only) and parses it.
pub fn devinfo(jobs: &Jobs, key: DeviceKey, dev: Device) {
    jobs.spawn("modem-devinfo", move |jobs| {
        let r = dev
            .run(
                &buddy_modem::devinfo::read_command(),
                &Ctl::timeout(Duration::from_secs(30)),
            )
            .map_err(|e| e.to_string())
            .and_then(|o| buddy_modem::devinfo::decode_read(&o.stdout))
            .and_then(|img| buddy_modem::devinfo::parse(&img));
        send(jobs, &Some(key), ModemEvent::Devinfo(r));
    });
}
