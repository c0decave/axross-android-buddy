//! One phone's clipboard, on a worker of its own: through the helper
//! (crate::clipboard::helper) where it runs (no app in front, changes told),
//! else through the companion; a picture to the phone always through the
//! companion (docs/CLIPBOARD.md, "The way to the phone's clipboard").

use std::sync::Arc;
use std::time::Duration;

use buddy_adb::{Cancel, Conn, Ctl};
use buddy_companion::{Session, Token, remote, setup};
use buddy_device::{Cmd, Device, SHORT};
use crossbeam_channel::{Receiver, Sender};

use super::helper::{self, Line};
use super::{Clip, Content, MAX_IMAGE, MAX_SET_UNITS, Picture};
use crate::helper_source::{self, PlaceError, Placed};
use crate::jobs::Jobs;

/// The helper answers each call within this long (a slow provider: 3 s on
/// its side). Never a deadline of the stream: live lasts for hours of
/// silence.
const ANSWER: Duration = Duration::from_secs(20);
/// The companion's answer to a read (20 MiB over Wi-Fi takes a while).
const COMPANION_READ: Duration = Duration::from_secs(30);

/// [`ANSWER`], or in a debug build the tests' `BUDDY_CLIPBOARD_ANSWER_MS`.
fn answer_within() -> Duration {
    cfg!(debug_assertions)
        .then(|| std::env::var("BUDDY_CLIPBOARD_ANSWER_MS").ok())
        .flatten()
        .and_then(|v| v.parse().ok())
        .map_or(ANSWER, Duration::from_millis)
}

pub enum PhoneCmd {
    /// Read now; `reveal`: give the sensitive clip of this stamp.
    Read {
        reveal: Option<u64>,
    },
    /// The text, and whether it is to be marked sensitive on the phone.
    SetText(Arc<str>, bool),
    SetImage(Picture, bool),
    /// Tell of new clips (the helper only).
    Watch(bool),
    /// Open the companion at one of its switches.
    ShowSwitch(&'static str),
}

/// How the phone's clipboard is reached now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Way {
    /// The helper; where it runs from.
    Helper(helper_source::HelperWay),
    /// The companion, and why not the helper.
    Companion(String),
}

/// The button that helps with a problem.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fix {
    /// A switch of the companion that is off.
    Switch(&'static str),
    /// Install or update the companion (its tab).
    Companion,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub text: String,
    pub fix: Option<Fix>,
}

impl Problem {
    fn new(text: impl Into<String>) -> Problem {
        Problem {
            text: text.into(),
            fix: None,
        }
    }

    fn fix(text: impl Into<String>, fix: Fix) -> Problem {
        Problem {
            text: text.into(),
            fix: Some(fix),
        }
    }
}

pub enum PhoneEvent {
    Way(Way),
    /// The answer to a read.
    Read(Result<Clip, Problem>),
    /// A new clip while watching.
    Changed(Clip),
    /// The answer to a set: what was sent.
    Sent(Result<super::Key, Problem>),
    /// Watching now, or why not (any more).
    Watching(Result<bool, Problem>),
}

/// The worker; dropping it ends it (and the helper).
pub struct PhoneHandle {
    cmds: Sender<(Option<setup::Trust>, PhoneCmd)>,
    pub events: Receiver<PhoneEvent>,
    cancel: Cancel,
    /// Disconnects when the worker is over: its helper has ended and its
    /// files are off the phone.
    pub ended: Receiver<()>,
}

impl PhoneHandle {
    /// `trust`: what the companion may be used with at this moment (None:
    /// switched off on the Screen page) - said with every command.
    pub fn send(&self, trust: Option<setup::Trust>, c: PhoneCmd) {
        let _ = self.cmds.send((trust, c));
    }
}

impl Drop for PhoneHandle {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// `after`: the [`PhoneHandle::ended`] of the worker this one replaces; it is
/// waited for, so one phone never has two helpers.
pub fn start(jobs: &Jobs, dev: Device, after: Option<Receiver<()>>) -> PhoneHandle {
    let (cmds, rx) = crossbeam_channel::unbounded();
    let (tx, events) = crossbeam_channel::unbounded();
    let cancel = Cancel::new();
    let stop = cancel.clone();
    let (over, ended) = crossbeam_channel::bounded::<()>(0);
    jobs.spawn("clipboard of the phone", move |jobs| {
        let _over = over;
        if let Some(old) = after {
            // (a stuck one is not waited for for ever)
            let _ = old.recv_timeout(Duration::from_secs(10));
        }
        let mut w = Worker {
            dev,
            trust: None,
            cancel: stop,
            tx,
            jobs: jobs.clone(),
            helper: None,
            session: None,
            watching: false,
            changed_pending: false,
            way: None,
        };
        w.run(&rx);
        w.end_helper();
    });
    PhoneHandle {
        cmds,
        events,
        cancel,
        ended,
    }
}

/// The helper's stream between two calls: the worker's end does not cut it,
/// so that `quit` reaches the helper and its leaving is seen. (A call under
/// way has the worker's cancel, and is cut.)
fn idle(mut conn: Conn) -> Conn {
    conn.set_ctl(Ctl::until_cancelled());
    conn
}

struct Helper {
    conn: Conn,
    lines: Receiver<Option<Line>>,
    placed: Placed,
}

struct Companion {
    session: Session,
    inst: setup::Installed,
}

struct Worker {
    dev: Device,
    /// None: the companion is not to be used (switched off on the Screen).
    trust: Option<setup::Trust>,
    cancel: Cancel,
    tx: Sender<PhoneEvent>,
    jobs: Jobs,
    helper: Option<Helper>,
    session: Option<Companion>,
    watching: bool,
    /// A change seen while something else was answered: read next.
    changed_pending: bool,
    way: Option<Way>,
}

impl Worker {
    fn tell(&self, e: PhoneEvent) {
        let _ = self.tx.send(e);
        self.jobs.repaint();
    }

    fn open_link(&self) -> bool {
        crate::linkgate::private_adb_ok(&self.dev.t.serial)
    }

    // gui-worker: the clipboard worker
    fn run(&mut self, cmds: &Receiver<(Option<setup::Trust>, PhoneCmd)>) {
        let never = crossbeam_channel::never();
        while !self.cancel.is_cancelled() {
            // (the question reopened: nothing more goes over adb)
            if self.helper.is_some() && !self.open_link() {
                self.stop_watching("this connection's question is open again");
                self.end_helper();
            }
            if std::mem::take(&mut self.changed_pending) {
                self.changed();
            }
            let lines = self.helper.as_ref().map_or(&never, |h| &h.lines).clone();
            crossbeam_channel::select! {
                recv(cmds) -> c => match c {
                    Ok((trust, c)) => {
                        // (switched off or on since: the session with it goes)
                        if trust != self.trust {
                            self.trust = trust;
                            self.session = None;
                        }
                        self.command(c);
                    }
                    Err(_) => return,
                },
                recv(lines) -> l => match l {
                    Ok(Some(Line::Changed)) => self.changed(),
                    Ok(Some(_)) => {}
                    Ok(None) | Err(_) => self.end_helper(),
                },
                default(Duration::from_millis(100)) => {}
            }
        }
    }

    fn stop_watching(&mut self, why: &str) {
        if std::mem::take(&mut self.watching) {
            self.tell(PhoneEvent::Watching(Err(Problem::new(format!(
                "Live stopped: {why}"
            )))));
        }
    }

    // gui-worker: the clipboard worker
    fn command(&mut self, c: PhoneCmd) {
        match c {
            PhoneCmd::Read { reveal } => {
                let r = self.read(reveal);
                self.tell(PhoneEvent::Read(r));
            }
            PhoneCmd::SetText(t, secret) => {
                let r = self.set_text(&t, secret);
                self.tell(PhoneEvent::Sent(r));
            }
            PhoneCmd::SetImage(p, secret) => {
                let r = self.set_image(&p, secret);
                self.tell(PhoneEvent::Sent(r));
            }
            PhoneCmd::Watch(on) => {
                let r = self.watch(on);
                self.tell(PhoneEvent::Watching(r));
            }
            PhoneCmd::ShowSwitch(sw) => {
                let dev = self.dev.clone();
                let r = self.companion().and_then(|c| {
                    setup::show_optin(&dev, &c.inst, sw).map_err(|e| Problem::new(e.to_string()))
                });
                if let Err(p) = r {
                    self.tell(PhoneEvent::Read(Err(p)));
                }
            }
        }
    }

    // --- the helper ---

    /// The helper ended; live, which only it can do, ends with it.
    fn end_helper(&mut self) {
        self.stop_watching("the clipboard helper ended");
        if let Some(mut h) = self.helper.take() {
            h.conn.set_ctl(Ctl::timeout(Duration::from_millis(500)));
            if h.conn.write_all(b"quit\n").is_ok() {
                // (its stream ends when it has)
                let until = std::time::Instant::now() + Duration::from_secs(1);
                while let Ok(Some(_)) = h.lines.recv_deadline(until) {}
            }
            h.conn.shutdown();
            h.placed.remove(&self.dev, Duration::from_secs(3));
        }
    }

    /// The helper running, started if need be; Err: why it cannot.
    // gui-worker: the clipboard worker
    fn ensure_helper(&mut self) -> Result<(), String> {
        if self.helper.is_some() {
            return Ok(());
        }
        if !self.open_link() {
            return Err(crate::linkgate::REFUSED.into());
        }
        let ctl = Ctl::timeout(SHORT).with_cancel(&self.cancel);
        let number = |c: &Cmd| -> Option<u32> {
            self.dev
                .run(c, &ctl)
                .ok()?
                .stdout_text()
                .trim()
                .parse()
                .ok()
        };
        let sdk = number(&Cmd::new("getprop").lit("ro.build.version.sdk"))
            .ok_or("the phone's Android version could not be read")?;
        if sdk < helper::MIN_SDK {
            return Err(format!(
                "the helper needs Android 8 (this phone: API {sdk})"
            ));
        }
        // (an older Android has no such command: its only user is 0)
        if number(&Cmd::new("am").lit("get-current-user")).is_some_and(|u| u != 0) {
            return Err("the helper reaches the owner's clipboard only".into());
        }
        let jar = || {
            crate::companion_update::phone_jar(&self.dev, "clipboard", &self.cancel)
                .or_else(|| helper::find_jar().ok())
        };
        let why = |e: PlaceError| match e {
            PlaceError::NoJar => helper::find_jar()
                .err()
                .unwrap_or_else(|| "no helper".into()),
            PlaceError::Again(m) | PlaceError::Fatal(m) => m,
        };
        let mut placed =
            helper_source::place(&self.dev, &helper::HELPER, &jar, &self.cancel).map_err(why)?;
        loop {
            match self.start_placed(&placed) {
                Ok(h) => {
                    self.helper = Some(h);
                    return Ok(());
                }
                // (a companion APK without this helper, or with another: the jar)
                Err(e) if placed.from_apk() => {
                    log::warn!(
                        "clipboard: the companion's helper did not start: the jar is pushed"
                    );
                    placed = helper_source::push_instead(
                        &self.dev,
                        &helper::HELPER,
                        &jar,
                        &e,
                        &self.cancel,
                    )
                    .map_err(why)?;
                }
                Err(e) => {
                    placed.remove(&self.dev, Duration::from_secs(3));
                    return Err(e);
                }
            }
        }
    }

    // gui-worker: the clipboard worker
    fn start_placed(&self, placed: &Placed) -> Result<Helper, String> {
        let conn = self
            .dev
            .adb
            .open(
                &self.dev.t,
                placed.command(helper::MAIN_CLASS, "").as_bytes(),
                &Ctl::timeout(answer_within()).with_cancel(&self.cancel),
            )
            .map_err(|e| format!("starting the clipboard helper: {e}"))?;
        let mut rd = conn
            // (not cancelled with the worker: it sees the helper end; the
            // connection's shutdown ends it)
            .try_clone(Ctl::until_cancelled())
            .map_err(|e| e.to_string())?;
        let (tx, lines) = crossbeam_channel::bounded(4);
        std::thread::Builder::new()
            .name("buddy-clip-reader".into())
            .spawn(move || {
                let mut r = ConnRead(&mut rd);
                loop {
                    let l = helper::read_line(&mut r).ok().flatten();
                    let end = l.is_none();
                    if tx.send(l).is_err() || end {
                        break;
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        let first = lines.recv_timeout(answer_within());
        if !matches!(first, Ok(Some(Line::Ready(_)))) {
            conn.shutdown();
        }
        match first {
            Ok(Some(Line::Ready(_))) => Ok(Helper {
                conn: idle(conn),
                lines,
                placed: placed.clone(),
            }),
            Ok(Some(Line::Refused(why))) => {
                Err(format!("the clipboard helper refused to start ({why})"))
            }
            _ => Err("the clipboard helper did not start".into()),
        }
    }

    /// A command to the helper and the line that answers it; a change told
    /// meanwhile is read after.
    // gui-worker: the clipboard worker
    fn ask(&mut self, send: &[u8]) -> Result<(Line, bool), String> {
        let within = answer_within();
        let h = self.helper.as_mut().ok_or("no helper")?;
        let fail = || "the clipboard helper does not answer".to_owned();
        // (a deadline of this call: the stream itself has none)
        h.conn
            .set_ctl(Ctl::timeout(within).with_cancel(&self.cancel));
        h.conn.write_all(send).map_err(|_| fail())?;
        let until = std::time::Instant::now() + within;
        let mut changed = false;
        let answer = loop {
            match h.lines.recv_deadline(until) {
                Ok(Some(Line::Changed)) => changed = true,
                Ok(Some(l)) => break l,
                _ => return Err(fail()),
            }
        };
        h.conn.set_ctl(Ctl::until_cancelled());
        Ok((answer, changed))
    }

    // gui-worker: the clipboard worker
    fn helper_read(&mut self, reveal: Option<u64>) -> Result<Clip, String> {
        let cmd = match reveal {
            Some(s) => format!("get reveal {s}\n"),
            None => "get\n".into(),
        };
        match self.ask(cmd.as_bytes()) {
            Ok((Line::Clip(stamp, a), changed)) => {
                // (copied on the phone while this one was being fetched:
                // read next)
                self.changed_pending |= changed;
                let mut clip = Clip::new(a.content(), stamp);
                clip.revealed = reveal == Some(stamp) && clip.content != Content::Sensitive;
                Ok(clip)
            }
            Ok(_) => {
                self.end_helper();
                Err("the clipboard helper answered something else".into())
            }
            Err(e) => {
                self.end_helper();
                Err(e)
            }
        }
    }

    fn changed(&mut self) {
        if !self.watching || !self.open_link() {
            return;
        }
        match self.helper_read(None) {
            Ok(c) => self.tell(PhoneEvent::Changed(c)),
            Err(e) => self.stop_watching(&e),
        }
    }

    fn say_way(&mut self, way: Way) {
        if self.way.as_ref() != Some(&way) {
            self.way = Some(way.clone());
            self.tell(PhoneEvent::Way(way));
        }
    }

    /// The helper's way when it runs; else why not.
    fn helper_way(&mut self) -> Result<(), String> {
        self.ensure_helper()?;
        if let Some(h) = &self.helper {
            let way = Way::Helper(h.placed.way.clone());
            self.say_way(way);
        }
        Ok(())
    }

    // --- the companion ---

    // gui-worker: the clipboard worker
    fn companion(&mut self) -> Result<&Companion, Problem> {
        if !self.session.as_ref().is_some_and(|c| c.session.is_open()) {
            self.session = None;
            let Some(trust) = self.trust else {
                return Err(Problem::new(
                    "this needs the companion app, which is switched off on the Screen page",
                ));
            };
            let fix =
                |e: setup::SetupError| Problem::fix(format!("the companion: {e}"), Fix::Companion);
            let inst = setup::find_with(&self.dev, trust, &self.cancel).map_err(fix)?;
            let token = Token::generate();
            setup::start(&self.dev, &inst, &token).map_err(fix)?;
            let session = setup::connect(
                &self.dev,
                &inst,
                &token,
                env!("CARGO_PKG_VERSION"),
                Duration::from_secs(8),
            )
            .map_err(fix)?;
            self.session = Some(Companion { session, inst });
        }
        self.session
            .as_ref()
            .ok_or_else(|| Problem::new("the companion does not answer"))
    }

    /// The companion for something the helper could not do: a refusal says
    /// both.
    fn companion_after(&mut self, helper: String) -> Result<&Companion, Problem> {
        self.say_way(Way::Companion(helper.clone()));
        match self.companion() {
            Ok(c) => Ok(c),
            Err(mut p) => {
                p.text = format!("{}. Without it: {helper}", p.text);
                Err(p)
            }
        }
    }

    // gui-worker: the clipboard worker
    fn companion_read(&mut self, helper: String, reveal: bool) -> Result<Clip, Problem> {
        let dev = self.dev.clone();
        let c = self.companion_after(helper)?;
        if !c.session.hello.has("clipboard.get") {
            return Err(Problem::fix(
                "this companion can't read the clipboard: update it",
                Fix::Companion,
            ));
        }
        let new = c.session.hello.has("clipboard.image");
        // (Android 10+: only the app in front may read it)
        let (d, inst) = (dev, c.inst.clone());
        // (a call refused at once - a switch off - brings nothing to the
        // front)
        let (answered, wait) = crossbeam_channel::bounded::<()>(1);
        let asker = std::thread::Builder::new()
            .name("buddy-clip-front".into())
            .spawn(move || {
                if matches!(
                    wait.recv_timeout(Duration::from_millis(150)),
                    Err(crossbeam_channel::RecvTimeoutError::Timeout)
                ) {
                    let _ = setup::ask_clipboard_read(&d, &inst);
                }
            });
        let r = remote::clipboard_read(&c.session, new.then_some(MAX_IMAGE), COMPANION_READ);
        let _ = answered.send(());
        if let Ok(a) = asker {
            let _ = a.join();
        }
        let content = match r.map_err(refusal)? {
            remote::PageClip::None => Content::Empty,
            remote::PageClip::Sensitive if reveal => {
                return Err(Problem::new(
                    "the companion never sends a sensitive clip: only the helper can show it",
                ));
            }
            remote::PageClip::Sensitive => Content::Sensitive,
            remote::PageClip::Text { text, truncated } => Content::Text {
                text: text.into(),
                also: Vec::new(),
                truncated,
            },
            remote::PageClip::Image(bytes) => match super::picture(bytes) {
                Ok(p) => Content::Image(p),
                Err(e) => Content::Refused(e),
            },
            remote::PageClip::TooLarge => Content::Refused(super::TOO_BIG_IMAGE.into()),
        };
        Ok(Clip::new(content, 0))
    }

    // --- what the page asks ---

    fn read(&mut self, reveal: Option<u64>) -> Result<Clip, Problem> {
        if !self.open_link() {
            return Err(Problem::new(crate::linkgate::REFUSED));
        }
        let why = match self.helper_way().and_then(|()| self.helper_read(reveal)) {
            Ok(c) => return Ok(c),
            Err(why) => why,
        };
        self.companion_read(why, reveal.is_some())
    }

    fn set_text(&mut self, text: &str, secret: bool) -> Result<super::Key, Problem> {
        if text.is_empty() {
            return Err(Problem::new("there is no text"));
        }
        if text.contains('\0') || text.encode_utf16().count() > MAX_SET_UNITS {
            return Err(Problem::new(
                "a phone's clipboard takes 100 000 characters at most: nothing was sent",
            ));
        }
        if !self.open_link() {
            return Err(Problem::new(crate::linkgate::REFUSED));
        }
        let key = super::text_key(text);
        let why = match self.helper_way() {
            Ok(()) => {
                let verb = if secret { "settext-secret" } else { "settext" };
                let mut send = format!("{verb} {}\n", text.len()).into_bytes();
                send.extend_from_slice(text.as_bytes());
                match self.ask(&send) {
                    Ok((Line::Ok, changed)) => {
                        // (our own clip: read after the answer is told;
                        // live's memory keeps it from coming back)
                        self.changed_pending |= changed;
                        return Ok(key);
                    }
                    Ok((Line::Error(class), _)) => {
                        format!("the phone did not take it ({class})")
                    }
                    Ok(_) => "the clipboard helper answered something else".into(),
                    Err(e) => {
                        self.end_helper();
                        e
                    }
                }
            }
            Err(e) => e,
        };
        let c = self.companion_after(why)?;
        let new = c.session.hello.has("clipboard.image");
        // (the companion marks every text unless told not to)
        remote::clipboard_put(&c.session, text, new && !secret).map_err(refusal)?;
        Ok(key)
    }

    fn set_image(&mut self, p: &Picture, secret: bool) -> Result<super::Key, Problem> {
        if !self.open_link() {
            return Err(Problem::new(crate::linkgate::REFUSED));
        }
        let c = self.companion()?;
        if !c.session.hello.has("clipboard.image") {
            return Err(Problem::fix(
                "a picture needs a newer companion app on the phone: update it",
                Fix::Companion,
            ));
        }
        // (the companion marks no picture: a sensitive one stays here)
        if secret {
            return Err(Problem::new(
                "this picture is marked sensitive, and the phone would not keep the mark: not sent",
            ));
        }
        if let Err(e) = remote::clipboard_set_image(&c.session, p.mime, &p.bytes) {
            // (what was sent of it stays pending on the phone until the
            // session ends)
            self.session = None;
            return Err(refusal(e));
        }
        Ok(p.key)
    }

    fn watch(&mut self, on: bool) -> Result<bool, Problem> {
        if !on {
            self.watching = false;
            if self.helper.is_some() {
                let _ = self.ask(b"watch off\n");
            }
            return Ok(false);
        }
        self.helper_way().map_err(|why| {
            Problem::new(format!(
                "live needs the clipboard helper, which can't run here: {why}"
            ))
        })?;
        match self.ask(b"watch on\n") {
            Ok((Line::Ok, _)) => {
                self.watching = true;
                Ok(true)
            }
            _ => {
                self.end_helper();
                Err(Problem::new("the clipboard helper does not answer"))
            }
        }
    }
}

/// The companion's refusals in words, with the button that helps.
fn refusal(e: buddy_companion::Error) -> Problem {
    match &e {
        buddy_companion::Error::Remote { code, data, .. } if code == "opt_in_required" => {
            let (sw, label) = match data.get("optin").and_then(|v| v.as_str()) {
                Some("clipboard_read") => ("clipboard_read", "Let the computer read the clipboard"),
                _ => ("clipboard", "Let the computer set the clipboard"),
            };
            Problem::fix(format!("\"{label}\" is off on the phone"), Fix::Switch(sw))
        }
        buddy_companion::Error::Remote { code, .. } if code == "unavailable" => {
            Problem::new("the phone's clipboard could not be read: unlock the phone and try again")
        }
        _ => Problem::new(e.to_string()),
    }
}

struct ConnRead<'a>(&'a mut Conn);

impl std::io::Read for ConnRead<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0
            .read_some(buf)
            .map_err(|e| std::io::Error::other(e.to_string()))
    }
}
