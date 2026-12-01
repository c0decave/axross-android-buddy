//! The live view's worker: one supervisor per phone (axross review M1:H4:
//! one reconnect loop, never several). It connects to the companion (APK
//! pinned, a token from the shell, the mutual proof), asks for the
//! screen-capture consent, starts a JPEG stream on a session of its own,
//! decodes pictures on a thread of its own, and routes input: taps,
//! swipes and text through the companion when its "control" switch and
//! accessibility service are on; keys always through ADB. Without the
//! companion (not installed, not trusted, too old) it mirrors slowly with
//! `screencap` and taps with `adb shell input`. When the phone's user said
//! no - a switch off, the capture not allowed - it stops and says so
//! (buddy review 1, M2): mirroring over ADB then is the user's explicit
//! choice ("Mirror with ADB screenshots"), never a silent fallback. The GUI gets the newest picture only, through a slot of
//! one (SPEC section 9): a slow window shows fewer pictures, never older.

use std::fs::File;
use std::io::BufWriter;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use buddy_adb::{Cancel, Ctl};
use buddy_companion::remote::{self, StreamParams};
use buddy_companion::setup::{self, SetupError, Trust};
use buddy_companion::{Error as CError, Session, Token};
use buddy_device::{Cmd, Device, SHORT, info};
use buddy_media::avi::MjpegWriter;
use crossbeam_channel::{Receiver, Sender, TrySendError, bounded};

use crate::jobs::{DeviceKey, Event, Jobs};

/// A picture for the view: decoded, with the JPEG it came from (to save).
#[derive(Clone)]
pub struct ViewFrame {
    pub seq: u64,
    pub image: Arc<egui::ColorImage>,
    pub jpeg: Option<Arc<Vec<u8>>>,
    pub size: [u32; 2],
}

/// Keys go through ADB only on the phone's control switch read this
/// recently (review 3, N3-M1).
pub const SWITCH_FRESH: Duration = Duration::from_secs(1);

/// Input that waited this long here for its turn (behind a slow call) is
/// dropped (chaos BUG-15); on the way, the companion refuses it past
/// `session::INPUT_EXPIRY`. (A second: an `adb shell input` of the slow
/// mirror takes about half of one.)
pub const INPUT_QUEUE_EXPIRY: Duration = Duration::from_secs(1);

/// Read silence on the screen session after which the picture counts as
/// stale: the heartbeat's ping went and was not answered at once.
pub const STALE_AFTER: Duration =
    Duration::from_millis(buddy_companion::session::PING_AFTER.as_millis() as u64 + 2000);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkState {
    Starting,
    WaitingConsent,
    Streaming,
    Mirroring,
    Reconnecting,
    /// The phone's user said no (a switch off, the capture not allowed):
    /// nothing is shown or sent until the user asks again or chooses ADB.
    Declined,
    Stopped,
    Failed,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LinkInfo {
    pub revision: u64,
    pub release: Option<String>,
    pub screen: bool,
    pub control: bool,
    pub clipboard: bool,
    pub accessibility: bool,
    pub companion: bool,
}

#[derive(Clone, Debug)]
pub enum LinkEvent {
    State(LinkState, String),
    Info(LinkInfo),
    Done(String, Result<String, String>),
    Recording(Option<String>),
    PhoneRecording(bool),
    /// Whether taps, keys and typing go through ADB by the user's choice.
    AdbControl(bool),
    /// The installed companion is not a release: its SHA-256 (the user may
    /// accept it for this phone and run).
    Untrusted(String),
}

/// Points are fractions (0..1) of the picture; the worker maps them to
/// the display's pixels.
#[derive(Clone, Debug, PartialEq)]
pub enum Cmd2 {
    Tap(f32, f32),
    LongPress(f32, f32, u64),
    Swipe(Vec<(f32, f32)>, u64),
    Key(u32),
    Global(&'static str),
    Text(String),
    Paste(String),
    ClipboardSet(String),
    /// Into a new file `<stem>[-n].avi` in the folder.
    StartRecording(PathBuf, String),
    StopRecording,
    PhoneRecording(bool, PathBuf),
    OpenAccessibility,
    /// The user's explicit choice: taps, keys and typing through
    /// `adb shell input` though the companion's control is off (review 2,
    /// N-M1). Off again with false.
    AdbControl(bool),
}

impl Cmd2 {
    /// What it is called when it steers the phone (input), else None.
    pub fn input_name(&self) -> Option<&'static str> {
        Some(match self {
            Cmd2::Tap(..) => "Tap",
            Cmd2::LongPress(..) => "Long press",
            Cmd2::Swipe(..) => "Swipe",
            Cmd2::Key(_) => "Key",
            Cmd2::Global(a) => a,
            Cmd2::Text(_) => "Typing",
            Cmd2::Paste(_) => "Paste",
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkOptions {
    pub use_companion: bool,
    pub trust: Trust,
    pub params: StreamParams,
    /// The slow mirror's pause between screenshots.
    pub mirror_every: Duration,
    /// How long the user has to allow the capture on the phone.
    pub consent_wait: Duration,
}

impl Default for LinkOptions {
    fn default() -> Self {
        LinkOptions {
            use_companion: true,
            trust: Trust::default(),
            params: StreamParams::default(),
            mirror_every: Duration::from_millis(400),
            consent_wait: Duration::from_secs(90),
        }
    }
}

/// The GUI's side of a link.
pub struct LinkHandle {
    /// Its events carry this ([`crate::jobs::worker_id`]).
    pub id: u64,
    /// Each command with when it was given (input that waited too long is
    /// dropped, never done late: chaos BUG-15).
    pub cmds: Sender<(Instant, Cmd2)>,
    pub frames: Receiver<ViewFrame>,
    pub cancel: Cancel,
}

impl LinkHandle {
    pub fn send(&self, c: Cmd2) -> bool {
        self.cmds.try_send((Instant::now(), c)).is_ok()
    }

    pub fn stop(&self) {
        self.cancel.cancel();
    }
}

impl Drop for LinkHandle {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// The newest-wins slot of one picture.
#[derive(Clone)]
struct Slot {
    tx: Sender<ViewFrame>,
    rx: Receiver<ViewFrame>,
    seq: Arc<AtomicU64>,
    jobs: Jobs,
    recorder: Arc<Mutex<Option<Sender<ViewFrame>>>>,
    /// The size of the newest picture (for mapping input).
    last_size: Arc<Mutex<Option<(u32, u32)>>>,
}

// gui-worker: the decoder and the link worker put pictures; the window only reads the channel
impl Slot {
    fn put(&self, image: egui::ColorImage, jpeg: Option<Arc<Vec<u8>>>) {
        let size = [image.size[0] as u32, image.size[1] as u32];
        let mut f = ViewFrame {
            seq: self.seq.fetch_add(1, Ordering::SeqCst) + 1,
            image: Arc::new(image),
            jpeg,
            size,
        };
        *self.last_size.lock().unwrap() = Some((size[0], size[1]));
        if let Some(rec) = self.recorder.lock().unwrap().as_ref() {
            let _ = rec.try_send(f.clone());
        }
        loop {
            match self.tx.try_send(f) {
                Ok(()) => break,
                Err(TrySendError::Full(back)) => {
                    let _ = self.rx.try_recv();
                    f = back;
                }
                Err(TrySendError::Disconnected(_)) => break,
            }
        }
        self.jobs.repaint();
    }
}

pub fn start(jobs: &Jobs, key: DeviceKey, dev: Device, opts: LinkOptions) -> LinkHandle {
    let (cmd_tx, cmd_rx) = bounded(256);
    let (ftx, frx) = bounded(1);
    let cancel = Cancel::new();
    let slot = Slot {
        tx: ftx,
        rx: frx.clone(),
        seq: Arc::new(AtomicU64::new(0)),
        jobs: jobs.clone(),
        recorder: Arc::new(Mutex::new(None)),
        last_size: Arc::new(Mutex::new(None)),
    };
    let c2 = cancel.clone();
    let id = crate::jobs::worker_id();
    jobs.spawn("link", move |jobs| {
        let mut sup = Supervisor {
            id,
            jobs: jobs.clone(),
            key,
            dev,
            opts,
            cancel: c2,
            cmds: cmd_rx,
            slot,
            control: None,
            info: LinkInfo::default(),
            display: None,
            phone_rec: None,
            adb_input: false,
            adb_chosen: false,
            backoff: crate::backoff::Backoff::new(),
            switches_at: None,
            ping_seen: None,
            stale: false,
        };
        sup.run();
        sup.emit(LinkEvent::State(LinkState::Stopped, String::new()));
    });
    LinkHandle {
        id,
        cmds: cmd_tx,
        frames: frx,
        cancel,
    }
}

struct PhoneRec {
    cancel: Cancel,
    done: Receiver<()>,
    path: Vec<u8>,
    into: PathBuf,
}

struct Supervisor {
    id: u64,
    jobs: Jobs,
    key: DeviceKey,
    dev: Device,
    opts: LinkOptions,
    cancel: Cancel,
    cmds: Receiver<(Instant, Cmd2)>,
    slot: Slot,
    control: Option<Session>,
    info: LinkInfo,
    /// The display's size in pixels, in the orientation it was read.
    display: Option<(u32, u32)>,
    phone_rec: Option<PhoneRec>,
    /// Taps and typing may go through `adb shell input`: only without the
    /// companion (absent, untrusted, too old, or ADB chosen by the user),
    /// never because the phone's user switched control off.
    adb_input: bool,
    /// The user chose "control over ADB" (review 2, N-M1).
    adb_chosen: bool,
    backoff: crate::backoff::Backoff,
    /// When the phone's switches were last read (keys need a fresh read).
    switches_at: Option<Instant>,
    /// The heartbeat's last answer, once applied.
    ping_seen: Option<serde_json::Value>,
    /// The stream is silent past the heartbeat's limit: the picture is
    /// stale, input is paused (chaos BUG-06, BUG-15).
    stale: bool,
}

enum Outcome {
    /// Try again after a pause.
    Again(String),
    /// The companion cannot be used: mirror.
    Mirror(String),
    /// The phone's user said no: stop, and say so.
    Declined(String),
    /// Nothing more (an impostor; cancelled).
    End(Option<String>),
}

// gui-worker: the link's own thread (start() spawns it)
impl Supervisor {
    fn emit(&self, ev: LinkEvent) {
        self.jobs.send(
            Event::Link {
                key: self.key.clone(),
                link: self.id,
                ev,
            },
            Some(&self.cancel),
        );
    }

    fn state(&self, s: LinkState, detail: impl Into<String>) {
        self.emit(LinkEvent::State(s, detail.into()));
    }

    fn run(&mut self) {
        let mut use_companion = self.opts.use_companion;
        while !self.cancel.is_cancelled() {
            let outcome = if use_companion {
                self.companion()
            } else {
                self.mirror("")
            };
            match outcome {
                Outcome::End(None) => return,
                Outcome::End(Some(why)) => {
                    self.state(LinkState::Failed, why);
                    // (input and keys still work through ADB)
                    self.idle();
                    return;
                }
                Outcome::Mirror(why) => {
                    use_companion = false;
                    self.control = None;
                    if let Outcome::End(_) = self.mirror(&why) {
                        return;
                    }
                }
                Outcome::Declined(why) => {
                    // (the control session stays: taps go through it when
                    // its own switch is on, never through ADB)
                    self.state(LinkState::Declined, why);
                    self.idle();
                    return;
                }
                Outcome::Again(why) => {
                    self.state(LinkState::Reconnecting, why);
                    // (reset only after a healthy stretch, with jitter:
                    // chaos BUG-09)
                    let pause = self.backoff.down();
                    if !self.wait(pause) {
                        return;
                    }
                    continue;
                }
            }
        }
    }

    /// Waits, taking commands meanwhile; false when cancelled.
    fn wait(&mut self, d: Duration) -> bool {
        let until = Instant::now() + d;
        while Instant::now() < until {
            if self.cancel.is_cancelled() {
                return false;
            }
            self.take_cmds(Duration::from_millis(50));
        }
        !self.cancel.is_cancelled()
    }

    fn idle(&mut self) {
        while !self.cancel.is_cancelled() {
            self.take_cmds(Duration::from_millis(100));
        }
    }

    fn companion(&mut self) -> Outcome {
        self.state(LinkState::Starting, "connecting to the companion");
        self.adb_input = false;
        let inst = match setup::find(&self.dev, self.opts.trust) {
            Ok(i) => i,
            Err(SetupError::NotTrusted { sha256 }) => {
                self.emit(LinkEvent::Untrusted(sha256));
                return Outcome::Mirror("the companion on the phone is not a known release".into());
            }
            Err(e @ SetupError::NotInstalled) => {
                return Outcome::Mirror(e.to_string());
            }
            Err(e) => return Outcome::Again(e.to_string()),
        };
        let token = Token::generate();
        if let Err(e) = setup::start(&self.dev, &inst, &token) {
            return Outcome::Again(e.to_string());
        }
        let control = match setup::connect(
            &self.dev,
            &inst,
            &token,
            env!("CARGO_PKG_VERSION"),
            Duration::from_secs(8),
        ) {
            Ok(s) => s,
            Err(SetupError::Companion(CError::Impostor)) => {
                return Outcome::End(Some(CError::Impostor.to_string()));
            }
            Err(e) => return Outcome::Again(e.to_string()),
        };
        let h = control.hello.clone();
        self.info = LinkInfo {
            revision: h.revision,
            release: inst.release.map(str::to_owned),
            screen: h.optins.screen,
            control: h.optins.control,
            clipboard: h.optins.clipboard,
            accessibility: h.accessibility,
            companion: true,
        };
        self.display = h.display.map(|d| (d.width, d.height));
        self.emit(LinkEvent::Info(self.info.clone()));
        self.control = Some(control);
        if !h.has("screen.jpeg") {
            return Outcome::Mirror(
                "the companion has no screen stream (revision 3 needed)".into(),
            );
        }
        if !h.optins.screen {
            return Outcome::Declined(
                "screen sharing is off in the companion app on the phone".into(),
            );
        }
        let screen = match setup::connect(
            &self.dev,
            &inst,
            &token,
            env!("CARGO_PKG_VERSION"),
            Duration::from_secs(5),
        ) {
            Ok(s) => s,
            Err(e) => return Outcome::Again(e.to_string()),
        };
        // the consent
        let granted = match remote::screen_prepare(self.control.as_ref().unwrap()) {
            Ok(g) => g,
            Err(e) => return Outcome::Again(e.to_string()),
        };
        if !granted {
            self.state(
                LinkState::WaitingConsent,
                "allow the screen capture on the phone",
            );
            if let Err(e) = setup::ask_screen_consent(&self.dev, &inst) {
                return Outcome::Again(e.to_string());
            }
            match self.wait_consent() {
                Some(Ok(())) => {}
                Some(Err(why)) => return Outcome::Declined(why),
                None => return Outcome::End(None),
            }
        }
        if let Err(e) = remote::screen_start(&screen, self.opts.params) {
            return Outcome::Again(e.to_string());
        }
        self.state(LinkState::Streaming, "");
        self.backoff.up();
        self.stale = false;
        let screen = Arc::new(screen);
        let decoding = self.decoder(screen.clone());
        let mut said_silent = 0;
        // commands while the stream lives
        loop {
            if self.cancel.is_cancelled() {
                let _ = remote::screen_stop(self.control.as_ref().unwrap());
                decoding.store(false, Ordering::SeqCst);
                self.stale = false;
                return Outcome::End(None);
            }
            self.take_cmds(Duration::from_millis(100));
            let control_open = self.control.as_ref().is_some_and(Session::is_open);
            if !screen.is_open() || !control_open {
                decoding.store(false, Ordering::SeqCst);
                self.stale = false;
                let why = if screen.is_open() {
                    "the control connection ended".into()
                } else {
                    screen.reason()
                };
                return Outcome::Again(why);
            }
            // (review 3, N3-M1) the phone's switches as the companion says
            // them on its own: its event, or the heartbeat's answer
            let said: Vec<serde_json::Value> = self
                .control
                .as_ref()
                .map(|c| {
                    let mut v: Vec<serde_json::Value> = c
                        .events()
                        .try_iter()
                        .filter(|e| e.name == "optins.changed")
                        .map(|e| e.data)
                        .collect();
                    // (a ping answer once, when a new one came: an older one
                    // never undoes a later read)
                    if let Some(p) = c.last_ping()
                        && Some(&p) != self.ping_seen.as_ref()
                    {
                        if let Some(o) = p.get("optins") {
                            v.insert(0, o.clone());
                        }
                        self.ping_seen = Some(p);
                    }
                    v
                })
                .unwrap_or_default();
            for o in said {
                self.apply_optins(Some(&o));
            }
            // (chaos BUG-06) the heartbeat asks after PING_AFTER of
            // silence; unanswered a moment later, the picture is stale:
            // never "Streaming" over it (it stays, marked), input paused
            let silent = screen.silent_for();
            if silent >= STALE_AFTER {
                let secs = silent.as_secs();
                if !self.stale || secs != said_silent {
                    self.stale = true;
                    said_silent = secs;
                    self.state(
                        LinkState::Reconnecting,
                        format!("no answer from the phone for {secs} s"),
                    );
                }
            } else if self.stale {
                self.stale = false;
                self.state(LinkState::Streaming, "");
            }
        }
    }

    /// screen.state from the control session: Some(Ok) ready, Some(Err) why
    /// not, None when cancelled.
    fn wait_consent(&mut self) -> Option<Result<(), String>> {
        let until = Instant::now() + self.opts.consent_wait;
        while Instant::now() < until {
            if self.cancel.is_cancelled() {
                return None;
            }
            self.take_cmds(Duration::from_millis(20));
            let ev = self
                .control
                .as_ref()?
                .events()
                .recv_timeout(Duration::from_millis(80));
            if let Ok(ev) = ev
                && ev.name == "screen.state"
            {
                match ev.data.get("state").and_then(|s| s.as_str()) {
                    Some("ready") => return Some(Ok(())),
                    Some("denied") => {
                        return Some(Err("the screen capture was not allowed on the phone".into()));
                    }
                    _ => {}
                }
            }
        }
        Some(Err("no answer on the phone to the screen capture".into()))
    }

    /// The decoder thread of a screen session: MEDIA in, pictures out.
    fn decoder(&self, screen: Arc<Session>) -> Arc<AtomicBool> {
        let on = Arc::new(AtomicBool::new(true));
        let (on2, slot) = (on.clone(), self.slot.clone());
        let _ = thread::Builder::new()
            .name("buddy-decode".into())
            .spawn(move || {
                let mut dec = buddy_media::JpegDecoder;
                while on2.load(Ordering::SeqCst) && screen.is_open() {
                    let Ok(m) = screen.media().recv_timeout(Duration::from_millis(100)) else {
                        continue;
                    };
                    if m.kind != buddy_companion::MediaType::Jpeg {
                        continue;
                    }
                    if let Ok(pic) = dec.decode_frame(&m.data)
                        && let Ok(img) = crate::texture::color_image(pic)
                    {
                        slot.put(img, Some(Arc::new(m.data)));
                    }
                }
            });
        on
    }

    /// The slow mirror: screenshots over ADB.
    fn mirror(&mut self, why: &str) -> Outcome {
        self.adb_input = true;
        self.state(LinkState::Mirroring, why.to_owned());
        if self.display.is_none() {
            self.display = wm_size(&self.dev);
        }
        while !self.cancel.is_cancelled() {
            match info::screenshot(&self.dev) {
                Ok(png) => {
                    if let Ok(pic) = buddy_media::decode_image(&png, image_png()) {
                        self.display = Some((pic.width, pic.height));
                        if let Ok(img) = crate::texture::color_image(pic) {
                            self.slot.put(img, None);
                        }
                    }
                }
                Err(e) => {
                    self.state(LinkState::Mirroring, format!("screenshot: {e}"));
                }
            }
            if !self.wait(self.opts.mirror_every) {
                break;
            }
        }
        Outcome::End(None)
    }

    fn take_cmds(&mut self, wait: Duration) {
        if let Ok((at, c)) = self.cmds.recv_timeout(wait) {
            self.cmd_at(at, c);
            // the rest that is waiting, without waiting again
            while let Ok((at, c)) = self.cmds.try_recv() {
                self.cmd_at(at, c);
            }
        }
        self.check_phone_rec();
    }

    /// The display's pixels for a fraction of the picture.
    fn to_display(&self, fx: f32, fy: f32) -> (u32, u32) {
        let (fw, fh) = self.frame_size_now();
        let (mut dw, mut dh) = self.display.unwrap_or((fw, fh));
        // (the display as read may be in the other orientation than now)
        if (dw > dh) != (fw > fh) {
            std::mem::swap(&mut dw, &mut dh);
        }
        let x = (fx.clamp(0.0, 1.0) * dw as f32).min(dw.saturating_sub(1) as f32);
        let y = (fy.clamp(0.0, 1.0) * dh as f32).min(dh.saturating_sub(1) as f32);
        (x as u32, y as u32)
    }

    fn frame_size_now(&self) -> (u32, u32) {
        let last = *self.slot.last_size.lock().unwrap();
        last.or(self.display).unwrap_or((1080, 1920))
    }

    fn can_control(&self) -> bool {
        self.control.as_ref().is_some_and(Session::is_open)
            && self.info.control
            && self.info.accessibility
    }

    /// Whether `adb shell input` may steer the phone now: no usable
    /// companion, the user's explicit choice, or the companion's control
    /// switch on (the phone's consent).
    fn input_by_adb(&self) -> bool {
        self.adb_input || self.adb_chosen
    }

    /// Whether keys may go (they go through ADB: the companion has none).
    /// With the companion, only on its switch read within the last
    /// [`SWITCH_FRESH`] (review 3, N3-M1: the phone's user may have turned
    /// control off mid-session; [`Supervisor::refresh_switches`] reads it).
    fn keys_allowed(&self) -> bool {
        self.input_by_adb()
            || (self.control.as_ref().is_some_and(Session::is_open)
                && self.info.control
                && self.switches_at.is_some_and(|t| t.elapsed() < SWITCH_FRESH))
    }

    /// The phone's switches, read again (`status`) unless read within
    /// [`SWITCH_FRESH`]: before keys, which go through ADB and which the
    /// companion therefore never sees. A failed read leaves keys off.
    fn refresh_switches(&mut self) {
        if self.input_by_adb() || self.switches_at.is_some_and(|t| t.elapsed() < SWITCH_FRESH) {
            return;
        }
        let Some(c) = self.control.as_ref().filter(|c| c.is_open()) else {
            return;
        };
        match c.call("status", serde_json::json!({}), Duration::from_secs(2)) {
            Ok(v) => {
                self.apply_optins(v.get("optins"));
                self.switches_at = Some(Instant::now());
            }
            Err(_) => self.switches_at = None,
        }
    }

    /// The switches as the companion said them (status, an event, a
    /// refusal): the view is told when they changed.
    fn apply_optins(&mut self, optins: Option<&serde_json::Value>) {
        let Some(o) = optins else { return };
        let b = |k: &str, was: bool| o.get(k).and_then(|v| v.as_bool()).unwrap_or(was);
        let before = self.info.clone();
        self.info.screen = b("screen", self.info.screen);
        self.info.control = b("control", self.info.control);
        self.info.clipboard = b("clipboard", self.info.clipboard);
        if self.info != before {
            self.emit(LinkEvent::Info(self.info.clone()));
        }
    }

    /// A refusal for a switch that is off: noted at once (N3-M1).
    fn note_refusal(&mut self, e: &CError) {
        if let CError::Remote { code, data, .. } = e
            && code == "opt_in_required"
            && let Some(name) = data.get("optin").and_then(|v| v.as_str())
        {
            self.apply_optins(Some(&serde_json::json!({ name: false })));
        }
    }

    /// Why a tap can't go: the companion is there, its control is not.
    fn no_control(&self) -> String {
        if !self.info.control {
            "remote control is off in the companion app on the phone".into()
        } else {
            "remote control needs the companion's accessibility service on the phone".into()
        }
    }

    /// Input that waited longer than [`INPUT_QUEUE_EXPIRY`] (behind a slow call)
    /// or comes while the picture is stale is dropped and said - never
    /// done later on whatever the screen shows by then (chaos BUG-15).
    fn cmd_at(&mut self, at: Instant, c: Cmd2) {
        if let Some(what) = c.input_name() {
            let waited = at.elapsed();
            let why = if self.stale {
                Some("input paused: the phone does not answer - not done".to_owned())
            } else if waited > INPUT_QUEUE_EXPIRY {
                Some(format!(
                    "dropped: it waited {} ms for the phone - input is never done late",
                    waited.as_millis()
                ))
            } else {
                None
            };
            if let Some(why) = why {
                self.emit(LinkEvent::Done(what.into(), Err(why)));
                return;
            }
        }
        self.cmd(c);
    }

    fn cmd(&mut self, c: Cmd2) {
        // (keys and the global actions may go through ADB: the phone's
        // switch is read first)
        if matches!(c, Cmd2::Key(_) | Cmd2::Global(_) | Cmd2::Paste(_)) {
            self.refresh_switches();
        }
        let (what, r): (String, Result<String, String>) = match c {
            Cmd2::Tap(x, y) => {
                let (x, y) = self.to_display(x, y);
                ("Tap".into(), self.gesture_tap(x, y))
            }
            Cmd2::LongPress(x, y, ms) => {
                let (x, y) = self.to_display(x, y);
                ("Long press".into(), self.gesture_long(x, y, ms))
            }
            Cmd2::Swipe(pts, ms) => {
                let pts: Vec<(u32, u32)> =
                    pts.iter().map(|&(x, y)| self.to_display(x, y)).collect();
                ("Swipe".into(), self.gesture_swipe(&pts, ms))
            }
            Cmd2::Key(code) => (
                "Key".into(),
                // (keys steer the phone as taps do: only with its consent -
                // the control switch on - or without a usable companion, or
                // by the user's explicit "control over ADB")
                if self.keys_allowed() {
                    adb_input(&self.dev, &["keyevent", &code.to_string()])
                } else {
                    Err(self.no_control())
                },
            ),
            Cmd2::AdbControl(on) => {
                self.adb_chosen = on;
                self.emit(LinkEvent::AdbControl(on));
                return;
            }
            Cmd2::Global(action) => {
                let r = if self.can_control() {
                    let r = remote::global(self.control.as_ref().unwrap(), action);
                    if let Err(e) = &r {
                        self.note_refusal(e);
                    }
                    r.map_err(|e| e.to_string())
                } else {
                    // (a key, as the hardware buttons: never the power key
                    // for the power dialog - that turns the screen off -
                    // and only where keys are allowed at all)
                    match global_key(action) {
                        Some(_) if !self.keys_allowed() => Err(self.no_control()),
                        Some(k) => adb_input(&self.dev, &["keyevent", &k.to_string()]).map(|_| ()),
                        None => Err(format!("{action} needs the companion's remote control")),
                    }
                };
                (action.to_owned(), r.map(|_| String::new()))
            }
            Cmd2::Text(t) => ("Typing".into(), self.type_text(&t)),
            Cmd2::Paste(t) => ("Paste".into(), self.paste(&t)),
            Cmd2::ClipboardSet(t) => ("Phone clipboard".into(), self.clipboard(&t)),
            Cmd2::StartRecording(dir, stem) => {
                ("Recording".into(), self.start_recording(dir, &stem))
            }
            Cmd2::StopRecording => {
                *self.slot.recorder.lock().unwrap() = None;
                self.emit(LinkEvent::Recording(None));
                return;
            }
            Cmd2::PhoneRecording(on, into) => {
                ("Phone recording".into(), self.phone_recording(on, into))
            }
            Cmd2::OpenAccessibility => (
                "Accessibility settings".into(),
                setup::open_accessibility_settings(&self.dev)
                    .map(|_| "opened on the phone".into())
                    .map_err(|e| e.to_string()),
            ),
        };
        // (quiet when it worked: a tap needs no message)
        if r.is_err() || r.as_ref().is_ok_and(|s| !s.is_empty()) {
            self.emit(LinkEvent::Done(what, r));
        }
    }

    /// A companion call's result; a refusal for a switch is noted.
    fn via_companion(&mut self, r: Result<(), CError>) -> Result<(), String> {
        if let Err(e) = &r {
            self.note_refusal(e);
        }
        r.map_err(|e| e.to_string())
    }

    fn gesture_tap(&mut self, x: u32, y: u32) -> Result<String, String> {
        if self.can_control() {
            let r = remote::tap(self.control.as_ref().unwrap(), x, y);
            self.via_companion(r)?;
        } else if self.input_by_adb() {
            adb_input(&self.dev, &["tap", &x.to_string(), &y.to_string()])?;
        } else {
            return Err(self.no_control());
        }
        Ok(String::new())
    }

    fn gesture_long(&mut self, x: u32, y: u32, ms: u64) -> Result<String, String> {
        if self.can_control() {
            let r = remote::long_press(self.control.as_ref().unwrap(), x, y, ms);
            self.via_companion(r)?;
        } else if !self.input_by_adb() {
            return Err(self.no_control());
        } else {
            let (xs, ys, ms) = (
                x.to_string(),
                y.to_string(),
                ms.clamp(400, 10_000).to_string(),
            );
            adb_input(&self.dev, &["swipe", &xs, &ys, &xs, &ys, &ms])?;
        }
        Ok(String::new())
    }

    fn gesture_swipe(&mut self, pts: &[(u32, u32)], ms: u64) -> Result<String, String> {
        if pts.len() < 2 {
            return Ok(String::new());
        }
        if self.can_control() {
            let r = remote::swipe(self.control.as_ref().unwrap(), pts, ms);
            self.via_companion(r)?;
        } else if !self.input_by_adb() {
            return Err(self.no_control());
        } else {
            let (a, b) = (pts[0], pts[pts.len() - 1]);
            adb_input(
                &self.dev,
                &[
                    "swipe",
                    &a.0.to_string(),
                    &a.1.to_string(),
                    &b.0.to_string(),
                    &b.1.to_string(),
                    &ms.clamp(1, 10_000).to_string(),
                ],
            )?;
        }
        Ok(String::new())
    }

    fn type_text(&self, t: &str) -> Result<String, String> {
        if self.can_control() {
            match remote::text(self.control.as_ref().unwrap(), t, true) {
                Ok(()) => return Ok(String::new()),
                // a password field takes no "append" (its text is never
                // read back): typed as keys instead, where they can be
                Err(CError::Remote { code, data, .. })
                    if code == "bad_request"
                        && data.get("field").and_then(|f| f.as_str()) == Some("mode") => {}
                Err(e) => return Err(e.to_string()),
            }
        } else if !self.input_by_adb() {
            return Err(self.no_control());
        }
        // `input text`: ASCII only, a space as %s
        if !t.chars().all(|c| c.is_ascii_graphic() || c == ' ') {
            return Err(
                "typing other than plain ASCII needs the companion's remote control".into(),
            );
        }
        adb_input(
            &self.dev,
            &["text", &t.replace('%', "\\%").replace(' ', "%s")],
        )?;
        Ok(String::new())
    }

    fn clipboard(&self, t: &str) -> Result<String, String> {
        let s = self
            .control
            .as_ref()
            .filter(|s| s.is_open() && self.info.clipboard)
            .ok_or("the phone's clipboard needs the companion with \"Let the computer set the clipboard\" on")?;
        remote::clipboard_set(s, t).map_err(|e| e.to_string())?;
        Ok("set on the phone".into())
    }

    /// The text into the phone's clipboard, then KEYCODE_PASTE; without
    /// the clipboard switch it is typed.
    fn paste(&self, t: &str) -> Result<String, String> {
        if self.control.as_ref().is_some_and(Session::is_open) && self.info.clipboard {
            self.clipboard(t)?;
            // (the paste key steers the phone: only where keys may go)
            if !self.keys_allowed() {
                return Ok(
                    "set in the phone's clipboard: paste it there (remote control is off)".into(),
                );
            }
            adb_input(&self.dev, &["keyevent", "279"])?;
            return Ok(String::new());
        }
        self.type_text(t)
    }

    fn start_recording(&mut self, dir: PathBuf, stem: &str) -> Result<String, String> {
        let (tx, rx) = bounded::<ViewFrame>(64);
        let fps = self.opts.params.max_fps.max(1);
        // a new file, never over another
        let (file, path) = (0..1000)
            .find_map(|n| {
                let p = dir.join(if n == 0 {
                    format!("{stem}.avi")
                } else {
                    format!("{stem}-{n}.avi")
                });
                std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&p)
                    .ok()
                    .map(|f| (f, p))
            })
            .ok_or_else(|| format!("no new file in {}", dir.display()))?;
        let jobs = self.jobs.clone();
        let key = self.key.clone();
        let link = self.id;
        let p2 = path.clone();
        thread::Builder::new()
            .name("buddy-record".into())
            .spawn(move || {
                let r = record(rx, BufWriter::new(file), fps);
                let text = match r {
                    Ok(n) => Ok(format!("{n} pictures saved to {}", p2.display())),
                    Err(e) => Err(e),
                };
                jobs.send(
                    Event::Link {
                        key,
                        link,
                        ev: LinkEvent::Done("Recording".into(), text),
                    },
                    None,
                );
            })
            .map_err(|e| e.to_string())?;
        *self.slot.recorder.lock().unwrap() = Some(tx);
        self.emit(LinkEvent::Recording(Some(path.display().to_string())));
        Ok(String::new())
    }

    /// `screenrecord` on the phone (at most 3 minutes), then pulled.
    fn phone_recording(&mut self, on: bool, into: PathBuf) -> Result<String, String> {
        if on {
            if self.phone_rec.is_some() {
                return Ok(String::new());
            }
            let path = format!(
                "/data/local/tmp/buddy-rec-{}.mp4",
                &buddy_adb::shell::marker()[..12]
            )
            .into_bytes();
            let cancel = Cancel::new();
            let (done_tx, done_rx) = bounded(1);
            let (dev, p, c) = (self.dev.clone(), path.clone(), cancel.clone());
            thread::Builder::new()
                .name("buddy-screenrecord".into())
                .spawn(move || {
                    let cmd = Cmd::new("screenrecord")
                        .lit("--time-limit")
                        .lit("180")
                        .path(&p);
                    if let Ok(cmd) = cmd {
                        let _ = dev.run(
                            &cmd,
                            &Ctl::timeout(Duration::from_secs(200)).with_cancel(&c),
                        );
                    }
                    let _ = done_tx.send(());
                })
                .map_err(|e| e.to_string())?;
            self.phone_rec = Some(PhoneRec {
                cancel,
                done: done_rx,
                path,
                into,
            });
            self.emit(LinkEvent::PhoneRecording(true));
            Ok(String::new())
        } else {
            // SIGINT to this recording only (its own file in its command
            // line): screenrecord finishes the file; another tool's
            // recording is left alone
            let Some(r) = &self.phone_rec else {
                return Ok(String::new());
            };
            let pattern = String::from_utf8_lossy(&r.path).into_owned();
            let _ = self.dev.run(
                &Cmd::new("pkill")
                    .lit("-2")
                    .lit("-f")
                    .arg(&pattern)
                    .map_err(|e| e.to_string())?,
                &Ctl::timeout(SHORT),
            );
            Ok(String::new())
        }
    }

    fn check_phone_rec(&mut self) {
        let finished = self
            .phone_rec
            .as_ref()
            .is_some_and(|r| r.done.try_recv().is_ok());
        if !finished {
            return;
        }
        let r = self.phone_rec.take().unwrap();
        r.cancel.cancel();
        let res = buddy_device::files::pull(
            &self.dev,
            &r.path,
            &r.into,
            buddy_device::files::Conflict::Skip,
            &Cancel::new(),
            &mut |_| {},
        )
        .map(|_| format!("saved to {}", r.into.display()))
        .map_err(|e| {
            format!(
                "{e} (the recording stays on the phone: {})",
                String::from_utf8_lossy(&r.path)
            )
        });
        // (removed from the phone only once it is here)
        if res.is_ok()
            && let Ok(rm) = Cmd::new("rm").lit("-f").lit("--").path(&r.path)
        {
            let _ = self.dev.run(&rm, &Ctl::timeout(SHORT));
        }
        self.emit(LinkEvent::PhoneRecording(false));
        self.emit(LinkEvent::Done("Phone recording".into(), res));
    }
}

/// The pictures into an MJPEG AVI until the sender is dropped; how many.
// gui-worker: the recording thread
fn record(rx: Receiver<ViewFrame>, out: BufWriter<File>, fps: u32) -> Result<u32, String> {
    let mut w: Option<MjpegWriter<BufWriter<File>>> = None;
    let mut out = Some(out);
    let mut size = [0, 0];
    while let Ok(f) = rx.recv() {
        let jpeg = match &f.jpeg {
            Some(j) => j.as_ref().clone(),
            None => {
                let rgba = buddy_media::Rgba {
                    width: f.size[0],
                    height: f.size[1],
                    pixels: f.image.as_raw().to_vec(),
                };
                buddy_media::encode_jpeg(&rgba, 80)?
            }
        };
        if w.is_none() {
            size = f.size;
            w = Some(
                MjpegWriter::new(out.take().unwrap(), f.size[0], f.size[1], fps)
                    .map_err(|e| e.to_string())?,
            );
        }
        // (a picture of another size - a rotation - ends the file's run of
        // that size: AVI has one size per stream)
        if f.size != size {
            continue;
        }
        let writer = w.as_mut().unwrap();
        if !writer.fits(jpeg.len()) {
            break;
        }
        writer.add(&jpeg).map_err(|e| e.to_string())?;
    }
    match w {
        Some(w) => {
            let n = w.frames();
            w.finish().map_err(|e| e.to_string())?;
            Ok(n)
        }
        None => Ok(0),
    }
}

fn image_png() -> image::ImageFormat {
    image::ImageFormat::Png
}

/// `wm size`: the display's pixels.
fn wm_size(dev: &Device) -> Option<(u32, u32)> {
    let t = dev.text(&Cmd::new("wm").lit("size")).ok()?;
    let line = t.lines().rev().find(|l| l.contains("size:"))?;
    let (w, h) = line.rsplit(':').next()?.trim().split_once('x')?;
    Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
}

/// `input <args>` through ADB (keys always; taps where the companion
/// cannot).
fn adb_input(dev: &Device, args: &[&str]) -> Result<String, String> {
    let mut c = Cmd::new("input");
    for a in args {
        c = c.arg(a).map_err(|e| e.to_string())?;
    }
    dev.run_ok(&c, &Ctl::timeout(SHORT))
        .map(|_| String::new())
        .map_err(|e| e.to_string())
}

/// The key for a global action, where there is one.
fn global_key(action: &str) -> Option<u32> {
    Some(match action {
        "back" => 4,
        "home" => 3,
        "recents" => 187,
        "notifications" => 83,
        "lock_screen" => 223,
        "screenshot" => 120,
        _ => return None,
    })
}

/// egui's key to Android's KEYCODE_*, for the keys typed into the view.
pub fn keycode(k: egui::Key) -> Option<u32> {
    use egui::Key as K;
    Some(match k {
        K::Enter => 66,
        K::Backspace => 67,
        K::Delete => 112,
        K::Tab => 61,
        K::Escape => 4,
        K::ArrowUp => 19,
        K::ArrowDown => 20,
        K::ArrowLeft => 21,
        K::ArrowRight => 22,
        K::Home => 122,
        K::End => 123,
        K::PageUp => 92,
        K::PageDown => 93,
        _ => return None,
    })
}
