//! The Modem tab: the radio without root (operator, technology, signal,
//! cells, a signal history), an AT terminal to the phone's modem
//! (`/dev/umts_router` as root, Pixel 6-8) or to a serial modem of this
//! computer, the research catalog of 1,269 commands, SMS PDUs and USSD, a
//! read-only devinfo report.
//!
//! **The gate** (buddy_modem::risk): read-only commands run; sensitive ones
//! run with their answer hidden until revealed; active, dangerous and
//! unknown ones need gate A - the phone's serial typed, its identity read
//! when the question opens and checked again on the worker - and are
//! journaled; destructive ones need gate A always. Research Mode, a switch
//! of this session only (never saved), unmasks and skips gate A for the
//! active, dangerous and unknown - never for the destructive. Identity
//! writers are never sent, in any mode.
//!
//! IMEI, IMSI and ICCID (and the IMEI-SHA) are masked on screen and in a
//! copy unless revealed or in Research Mode; only an explicit export may
//! hold them unmasked.
//!
//! Only drawing here: the work is `crate::modem`'s, on workers.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use buddy_adb::Cancel;
use buddy_device::Device;
use buddy_device::identity::Identity;
use buddy_modem::catalog::{self, Catalog, Query};
use buddy_modem::frame::{Response, Status};
use buddy_modem::mask;
use buddy_modem::risk::{self, Gate, Risk};
use buddy_modem::support::{RootHint, Support, Verdict};
use buddy_modem::telephony::{ModemInfo, Signal};
use egui::{Key, RichText, Ui};

use super::{error_label, gate_banner};
use crate::jobs::{DeviceKey, Jobs};
use crate::modem::{self, Check, Job, JournalNote, Kind, ModemEvent, SessionHandle};
use crate::theme::Palette;

/// Entries kept in the terminal.
pub const MAX_ENTRIES: usize = 5000;
/// Lines of one answer shown (Copy has them all).
pub const SHOW_LINES: usize = 2000;
/// Signal samples kept (30 minutes at one each 2 s).
pub const HISTORY: usize = 900;
/// The most lines the recall history keeps.
pub const MAX_HISTORY: usize = 500;
/// The search waits this long after the last key.
pub const SEARCH_DEBOUNCE: Duration = Duration::from_millis(150);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Radio,
    Terminal,
    Catalog,
    Devinfo,
}

/// Whose modem the pane talks to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Phone,
    /// A serial port of this computer.
    Pc,
}

/// The session's state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    Idle,
    Starting,
    Ready(String),
    Ended(String),
}

/// One terminal entry.
#[derive(Clone, Debug)]
pub struct TermEntry {
    /// The job's number (0: not a command).
    pub job: u64,
    /// Seconds since the epoch (UTC), with milliseconds.
    pub at_ms: u128,
    pub command: String,
    pub risk: Option<Risk>,
    /// Where it came from ("typed", "profile overview", ...).
    pub source: String,
    pub response: Option<Response>,
    /// Unsolicited codes or a note (no command).
    pub lines: Vec<String>,
    pub note: bool,
    pub error: bool,
    /// Its answer hidden until revealed (a sensitive command).
    pub sensitive: bool,
    pub revealed: bool,
    pub parsed: bool,
    /// Something of it is masked (Reveal shows it).
    pub maskable: bool,
}

/// A row of the terminal as drawn.
#[derive(Clone, Debug)]
struct Row {
    entry: usize,
    text: String,
    style: RowStyle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowStyle {
    Header,
    Out,
    Err,
    Urc,
    Note,
    Hidden,
    Fact,
}

/// One command waiting for gate A.
#[derive(Clone, Debug)]
pub struct Pending {
    pub command: String,
    pub risk: Risk,
    pub body: Option<String>,
    pub slow: bool,
    pub source: String,
}

/// Gate A's question.
pub struct ModemAsk {
    pub title: String,
    pub items: Vec<Pending>,
    pub worst: Risk,
    pub typed: String,
    /// What must be typed: the phone's serial, or the port.
    pub expect: String,
    /// The identity read when the question opened (a phone).
    pub identity: Option<Identity>,
    pub seq: u64,
    /// The session it was asked for.
    pub session: u64,
    pub generation: u64,
}

/// One signal sample for the history.
#[derive(Clone, Copy, Debug)]
pub struct Sample {
    pub at: Instant,
    pub rsrp: Option<i32>,
    pub rsrq: Option<i32>,
    pub sinr: Option<i32>,
    pub rssi: Option<i32>,
}

pub struct ModemPane {
    pub side: Side,
    pub view: View,
    /// This session's Research Mode: never saved, off at every start.
    pub research: bool,
    // the catalog
    pub catalog: Option<Arc<Catalog>>,
    catalog_loading: bool,
    pub catalog_error: Option<String>,
    pub query: Query,
    query_sent: Query,
    query_due: Option<Instant>,
    query_seq: u64,
    pub hits: Vec<usize>,
    pub selected: Option<usize>,
    pub user_file: String,
    pending_user_file: Option<String>,
    // the phone without root
    pub support: Option<Result<Support, String>>,
    /// Root as the phone shows it without being asked (`su` installed).
    pub root: Option<RootHint>,
    /// Privacy mode (the Messages tab's switch, kept): identifiers, phone
    /// numbers and cell ids masked on screen, in a copy and in a masked
    /// export - Research Mode and Reveal do not lift it.
    pub privacy: bool,
    detecting: bool,
    pub try_unverified: bool,
    /// Settings: connect the AT channel by itself when the phone has root
    /// (the App copies it in and out every frame).
    pub auto_connect: bool,
    /// The automatic connect was tried for this phone: it never retries
    /// (after a failure or a Disconnect only a click connects).
    auto_tried: bool,
    /// The answer to the one-time notice for this phone (the App copies it
    /// in from the settings and out again): None = not asked yet.
    pub auto_answer: Option<bool>,
    /// When the automatic connect started (its 60 s deadline).
    auto_since: Option<Instant>,
    /// The user asked for the serial modems of this computer (the App
    /// opens that page and clears this).
    pub want_serial: bool,
    pub info: Option<ModemInfo>,
    pub info_error: Option<String>,
    info_cancel: Option<Cancel>,
    pub history: VecDeque<Sample>,
    pub sim: usize,
    // the AT session
    pub session: Option<SessionHandle>,
    pub link: Link,
    pub entries: Vec<TermEntry>,
    rows: Vec<Row>,
    /// The rows are rebuilt from this entry on (None: they are current).
    rows_from: Option<usize>,
    next_job: u64,
    pub input: String,
    history_cmds: Vec<String>,
    hist_pos: Option<usize>,
    pub ask: Option<ModemAsk>,
    ask_seq: u64,
    pub export_unmasked: bool,
    // tools
    pub sms_to: String,
    pub sms_text: String,
    pub sms_hex: String,
    pub sms_out: Vec<String>,
    pub ussd: String,
    // this computer's ports
    pub ports: Vec<buddy_modem::serial::PortInfo>,
    pub port: String,
    pub baud: u32,
    pub rts_cts: bool,
    pub vendor: usize,
    ports_listed: bool,
    // devinfo
    pub devinfo: Option<Result<buddy_modem::devinfo::Report, String>>,
    devinfo_loading: bool,
    pub notice: Option<(String, bool)>,
    /// The phone's serial or the port (the journal's and gate A's name).
    pub target: String,
    /// The input line's class, worked out when it changed.
    hint: (String, Risk),
    /// A category's invocations, worked out when it changed.
    category_inv: (String, Vec<String>),
}

impl ModemPane {
    pub fn new(side: Side) -> ModemPane {
        ModemPane {
            side,
            view: match side {
                Side::Phone => View::Radio,
                Side::Pc => View::Terminal,
            },
            research: false,
            catalog: None,
            catalog_loading: false,
            catalog_error: None,
            query: Query::default(),
            query_sent: Query {
                text: "\u{0}".into(),
                ..Default::default()
            },
            query_due: None,
            query_seq: 0,
            hits: Vec::new(),
            selected: None,
            user_file: String::new(),
            pending_user_file: None,
            support: None,
            root: None,
            privacy: false,
            detecting: false,
            try_unverified: false,
            auto_connect: true,
            auto_tried: false,
            auto_since: None,
            auto_answer: None,
            want_serial: false,
            info: None,
            info_error: None,
            info_cancel: None,
            history: VecDeque::new(),
            sim: 0,
            session: None,
            link: Link::Idle,
            entries: Vec::new(),
            rows: Vec::new(),
            rows_from: None,
            next_job: 1,
            input: String::new(),
            history_cmds: Vec::new(),
            hist_pos: None,
            ask: None,
            ask_seq: 0,
            export_unmasked: false,
            sms_to: String::new(),
            sms_text: String::new(),
            sms_hex: String::new(),
            sms_out: Vec::new(),
            ussd: String::new(),
            ports: Vec::new(),
            port: String::new(),
            baud: 115_200,
            rts_cts: false,
            vendor: 0,
            ports_listed: false,
            devinfo: None,
            devinfo_loading: false,
            notice: None,
            target: String::new(),
            hint: (String::new(), Risk::Unknown),
            category_inv: (String::new(), Vec::new()),
        }
    }

    /// The terminal of a phone that came back (never its session, never
    /// Research Mode).
    pub fn carry_view(&mut self, old: &ModemPane) {
        self.entries = old.entries.clone();
        self.history_cmds = old.history_cmds.clone();
        self.view = old.view;
        self.all_dirty();
    }

    /// Ends the AT session and the radio reads (the phone left).
    pub fn stop(&mut self) {
        if let Some(s) = self.session.take() {
            s.stop();
        }
        if self.link != Link::Idle {
            self.link = Link::Ended("stopped".into());
        }
        self.pause();
        self.ask = None;
    }

    /// The tab is not shown: the radio reads stop (the session stays).
    pub fn pause(&mut self) {
        if let Some(c) = self.info_cancel.take() {
            c.cancel();
        }
    }

    /// Whether the radio reads run.
    pub fn reading(&self) -> bool {
        self.info_cancel.is_some()
    }

    /// The rows of entry `i` on are drawn anew.
    fn dirty(&mut self, i: usize) {
        self.rows_from = Some(self.rows_from.map_or(i, |f| f.min(i)));
    }

    fn all_dirty(&mut self) {
        self.rows_from = Some(0);
    }

    pub fn event(&mut self, ev: ModemEvent) {
        match ev {
            ModemEvent::Catalog(r) => {
                self.catalog_loading = false;
                match r {
                    Ok(c) => {
                        self.catalog = Some(c);
                        self.catalog_error = None;
                        // (searched again with what is asked now)
                        self.query_sent.text = "\u{0}".into();
                    }
                    Err(e) => self.catalog_error = Some(e),
                }
            }
            ModemEvent::Search { seq, hits } => {
                if seq == self.query_seq {
                    self.hits = hits;
                }
            }
            ModemEvent::Support(r) => {
                self.detecting = false;
                match r {
                    Ok((s, root)) => {
                        self.support = Some(Ok(*s));
                        self.root = Some(root);
                    }
                    Err(e) => self.support = Some(Err(e)),
                }
            }
            ModemEvent::Info(r) => match r {
                Ok(i) => {
                    let s = i
                        .sims
                        .get(self.sim)
                        .or(i.sims.first())
                        .map(|s| s.signal.clone());
                    if let Some(sig) = s {
                        self.push_sample(&sig);
                    }
                    self.info = Some(i);
                    self.info_error = None;
                }
                Err(e) => self.info_error = Some(e),
            },
            ModemEvent::Ready { id, what } => {
                if self.session.as_ref().is_some_and(|s| s.id == id) {
                    self.link = Link::Ready(what.clone());
                    self.note(format!("connected: {what}"), false);
                }
            }
            ModemEvent::Ended { id, why } => {
                if self.session.as_ref().is_some_and(|s| s.id == id) {
                    self.session = None;
                    self.link = Link::Ended(why.clone());
                    // (queued commands that never got their turn)
                    for i in 0..self.entries.len() {
                        let e = &mut self.entries[i];
                        if e.job > 0 && e.response.is_none() && e.lines.is_empty() {
                            e.lines = vec![
                                "no answer: the session ended before it was sent or answered"
                                    .into(),
                            ];
                            e.error = true;
                            self.dirty(i);
                        }
                    }
                    self.note(format!("the AT session ended: {why}"), true);
                }
            }
            ModemEvent::Answer { id, job, response } => {
                if self.session.as_ref().is_none_or(|s| s.id != id) {
                    return;
                }
                if let Some(i) = self.entries.iter().rposition(|e| e.job == job) {
                    let e = &mut self.entries[i];
                    e.error = !matches!(
                        response.status,
                        Status::Ok | Status::Prompt | Status::Connect
                    );
                    e.response = Some(*response);
                    self.dirty(i);
                }
            }
            ModemEvent::Urcs { id, lines } => {
                if self.session.as_ref().is_some_and(|s| s.id == id) {
                    let maskable = lines.iter().any(|l| mask::has_identifiers(l));
                    self.push(TermEntry {
                        maskable,
                        lines,
                        ..entry(0, String::new(), None, "unsolicited")
                    });
                }
            }
            ModemEvent::Identity { seq, result } => {
                if let Some(a) = &mut self.ask
                    && a.seq == seq
                {
                    match result {
                        Ok(i) => a.identity = Some(i),
                        Err(e) => {
                            self.ask = None;
                            self.notice = Some((
                                format!("The phone could not be checked: {e}. Nothing was sent."),
                                true,
                            ));
                        }
                    }
                }
            }
            ModemEvent::Ports(p) => {
                if self.port.is_empty()
                    && let Some(first) = p.first()
                {
                    self.port = first.path.clone();
                }
                self.ports = p;
            }
            ModemEvent::Devinfo(r) => {
                self.devinfo_loading = false;
                self.devinfo = Some(r);
            }
            ModemEvent::Note(t, err) => self.notice = Some((t, err)),
        }
    }

    fn push_sample(&mut self, s: &Signal) {
        let pick = |a: Option<i32>, b: Option<i32>| a.or(b);
        self.history.push_back(Sample {
            at: Instant::now(),
            rsrp: pick(s.nr_ss_rsrp, s.rsrp),
            rsrq: pick(s.nr_ss_rsrq, s.rsrq),
            sinr: pick(s.nr_ss_sinr, s.sinr),
            rssi: s.rssi,
        });
        while self.history.len() > HISTORY {
            self.history.pop_front();
        }
    }

    fn push(&mut self, e: TermEntry) {
        self.entries.push(e);
        let i = self.entries.len() - 1;
        self.dirty(i);
        // (dropped in chunks: the rows are drawn anew once per chunk)
        if self.entries.len() > MAX_ENTRIES + MAX_ENTRIES / 10 {
            let drop = self.entries.len() - MAX_ENTRIES;
            self.entries.drain(..drop);
            self.all_dirty();
        }
    }

    fn note(&mut self, text: String, error: bool) {
        self.push(TermEntry {
            lines: vec![text],
            note: true,
            error,
            ..entry(0, String::new(), None, "")
        });
    }

    // --- running commands ---

    /// A command line asked for: through the gate. `twin`: another device
    /// has the phone's serial (no gated command then).
    pub fn submit(&mut self, line: &str, source: &str, twin: bool, ussd: bool) {
        self.submit_many(&[(line.trim().to_owned(), None)], source, twin, ussd);
    }

    /// Several commands (a profile, a category, an SMS's parts) through the
    /// gate: the refused are said, the rest run - one question for all
    /// that need gate A; a destructive one is never part of a batch.
    pub fn submit_many(
        &mut self,
        lines: &[(String, Option<String>)],
        source: &str,
        twin: bool,
        ussd: bool,
    ) {
        let Some(cat) = self.catalog.clone() else {
            self.notice = Some((
                "The catalog is still loading: try again in a moment.".into(),
                true,
            ));
            return;
        };
        let Some(session) = self.session.as_ref().map(|s| s.id) else {
            self.notice = Some(("Connect the AT channel first.".into(), true));
            return;
        };
        let mut run = Vec::new();
        let mut asks = Vec::new();
        for (line, body) in lines {
            if let Some(why) = buddy_modem::frame::check_command(line) {
                self.note(
                    format!("{}: not sent - {why}", (self.command_masker())(line)),
                    true,
                );
                continue;
            }
            if body.is_none() && !ussd && buddy_modem::catalog::has_placeholders(line) {
                self.note(
                    format!(
                        "{}: not sent - it still has <placeholders>: fill them in first",
                        (self.command_masker())(line)
                    ),
                    true,
                );
                continue;
            }
            // (the one history of the terminal: what a click ran is as if
            // typed; an SMS or a USSD code stays out of it)
            if body.is_none() && !ussd {
                self.remember(line);
            }
            let r = cat.risk_of(line);
            let mut gate = risk::gate(r, self.research, risk::not_offered(line));
            // (a USSD code can change forwarding or a subscription: it
            // always asks, Research Mode or not)
            if ussd && !matches!(gate, Gate::Refused(_)) {
                gate = Gate::ConfirmAlways;
            }
            let slow = line.to_ascii_uppercase().contains("+COPS=?");
            let p = Pending {
                command: line.clone(),
                risk: r,
                body: body.clone(),
                slow,
                source: source.to_owned(),
            };
            match gate {
                Gate::Refused(why) => {
                    let mut e = entry(0, line.clone(), Some(r), source);
                    e.lines = vec![format!("not offered, never sent: {why}")];
                    e.error = true;
                    self.push(e);
                }
                Gate::Run | Gate::RunMasked => run.push(p),
                Gate::Confirm => asks.push(p),
                Gate::ConfirmAlways if lines.len() > 1 && !ussd && body.is_none() => {
                    let mut e = entry(0, line.clone(), Some(r), source);
                    e.lines = vec![
                        "destructive: not run as part of a batch - run it alone (it asks)".into(),
                    ];
                    e.error = true;
                    self.push(e);
                }
                Gate::ConfirmAlways => asks.push(p),
            }
        }
        if !asks.is_empty() && twin {
            self.notice = Some((
                "Another device has this phone's serial: commands that need a confirmation are off until only one is attached.".into(),
                true,
            ));
            asks.clear();
        }
        // (a batch with an SMS body runs as a whole: asked together)
        if !asks.is_empty() && lines.iter().any(|(_, b)| b.is_some()) {
            asks.append(&mut run);
        }
        // (one question at a time: an open one is never replaced)
        if !asks.is_empty() && self.ask.is_some() {
            self.notice = Some((
                "Answer the open question first: nothing more was asked.".into(),
                true,
            ));
            asks.clear();
        }
        for p in run {
            self.queue(p, Check::None, session);
        }
        if !asks.is_empty() {
            let worst = asks
                .iter()
                .map(|p| p.risk)
                .max_by_key(|r| r.strictness())
                .unwrap_or(Risk::Unknown);
            self.ask_seq += 1;
            self.ask = Some(ModemAsk {
                title: if ussd {
                    "Send a USSD code".into()
                } else if asks.len() == 1 {
                    format!("Send an AT command ({})", worst.name())
                } else {
                    format!("Send {} AT commands", asks.len())
                },
                items: asks,
                worst,
                typed: String::new(),
                expect: String::new(),
                identity: None,
                seq: self.ask_seq,
                session,
                generation: 0,
            });
        }
    }

    fn queue(&mut self, p: Pending, check: Check, session: u64) {
        let Some(h) = &self.session else { return };
        if h.id != session {
            self.note("The AT session changed: nothing was sent.".into(), true);
            return;
        }
        let job = self.next_job;
        self.next_job += 1;
        let journal = p.risk.journaled().then(|| JournalNote {
            target: self.target.clone(),
            risk: p.risk,
            research: self.research,
        });
        let sensitive = p.risk == Risk::Sensitive;
        let ok = h.run(Job {
            id: job,
            command: p.command.clone(),
            body: p.body.clone(),
            slow: p.slow,
            check,
            journal,
        });
        let mut e = entry(job, p.command, Some(p.risk), &p.source);
        e.sensitive = sensitive;
        if !ok {
            e.lines = vec!["the session is gone: not sent".into()];
            e.error = true;
        }
        self.push(e);
    }

    /// Gate A answered yes (as its button; for the tests).
    pub fn ask_yes(&mut self) {
        let Some(a) = self.ask.take() else { return };
        if a.typed != a.expect || a.expect.is_empty() {
            self.notice = Some((
                "What was typed is not the phone's serial: nothing was sent.".into(),
                true,
            ));
            return;
        }
        let check = match (self.side, a.identity) {
            (Side::Phone, Some(i)) => Check::Identity(Box::new(i)),
            (Side::Phone, None) => {
                self.notice = Some((
                    "The phone was not checked yet: nothing was sent.".into(),
                    true,
                ));
                return;
            }
            (Side::Pc, _) => Check::None,
        };
        for p in a.items {
            self.queue(p, check.clone(), a.session);
        }
    }

    /// Opens the AT session.
    pub fn connect(&mut self, jobs: &Jobs, key: Option<DeviceKey>, kind: Kind) {
        if self.session.is_some() {
            return;
        }
        self.link = Link::Starting;
        self.session = Some(modem::start_session(jobs, key, kind));
    }

    pub fn disconnect(&mut self) {
        if let Some(s) = self.session.take() {
            s.stop();
        }
        self.link = Link::Ended("closed".into());
        self.ask = None;
    }

    fn ensure_catalog(&mut self, jobs: &Jobs, key: &Option<DeviceKey>) {
        if self.catalog.is_none() && !self.catalog_loading && self.catalog_error.is_none() {
            self.catalog_loading = true;
            modem::load_catalog(jobs, key.clone(), None);
        }
    }

    /// The search, debounced, on a worker.
    fn tick_search(&mut self, jobs: &Jobs, key: &Option<DeviceKey>, ctx: &egui::Context) {
        let Some(cat) = self.catalog.clone() else {
            return;
        };
        if self.query != self.query_sent && self.query_due.is_none() {
            self.query_due = Some(Instant::now() + SEARCH_DEBOUNCE);
        }
        if let Some(due) = self.query_due {
            if Instant::now() >= due {
                self.query_due = None;
                self.query_seq += 1;
                self.query_sent = self.query.clone();
                modem::search(jobs, key.clone(), self.query_seq, cat, self.query.clone());
            } else {
                ctx.request_repaint_after(due.saturating_duration_since(Instant::now()));
            }
        }
    }

    // --- the terminal's rows ---

    fn shown_masked(&self, e: &TermEntry) -> bool {
        self.privacy || !(self.research || e.revealed)
    }

    /// Privacy mode on or off (each frame, from the session's switch).
    pub fn set_privacy(&mut self, on: bool) {
        if self.privacy != on {
            self.privacy = on;
            self.all_dirty();
        }
    }

    /// A line as a masked view shows it: privacy mode masks phone numbers
    /// and cell ids too.
    fn masker(&self) -> fn(&str) -> String {
        if self.privacy {
            mask::private_line
        } else {
            mask::line
        }
    }

    /// Puts a typed or run line into the recall history: not an empty one,
    /// a repeat, or one the masker changes (it holds an identifier), and at
    /// most [`MAX_HISTORY`] lines. An SMS or USSD never gets here.
    pub fn remember(&mut self, line: &str) {
        self.hist_pos = None;
        if line.is_empty()
            || self.history_cmds.last().map(String::as_str) == Some(line)
            || (self.command_masker())(line) != line
        {
            return;
        }
        self.history_cmds.push(line.to_owned());
        let over = self.history_cmds.len().saturating_sub(MAX_HISTORY);
        if over > 0 {
            self.history_cmds.drain(..over);
        }
    }

    /// A command as a masked view shows it.
    fn command_masker(&self) -> fn(&str) -> String {
        if self.privacy {
            mask::private_line
        } else {
            mask::identifiers
        }
    }

    fn rebuild(&mut self) {
        let Some(from) = self.rows_from.take() else {
            return;
        };
        let keep = self.rows.partition_point(|r| r.entry < from);
        let mut rows = std::mem::take(&mut self.rows);
        rows.truncate(keep);
        let (maskf, cmdf) = (self.masker(), self.command_masker());
        for (i, e) in self.entries.iter().enumerate().skip(from) {
            let masked = self.shown_masked(e);
            let show = |l: &str| if masked { maskf(l) } else { l.to_owned() };
            if e.note {
                for l in &e.lines {
                    rows.push(Row {
                        entry: i,
                        text: format!("[{}] {l}", clock(e.at_ms)),
                        style: if e.error {
                            RowStyle::Err
                        } else {
                            RowStyle::Note
                        },
                    });
                }
                continue;
            }
            if e.command.is_empty() {
                for l in &e.lines {
                    rows.push(Row {
                        entry: i,
                        text: format!("[{}] {}", clock(e.at_ms), show(l)),
                        style: RowStyle::Urc,
                    });
                }
                continue;
            }
            let cmd = if masked {
                cmdf(&e.command)
            } else {
                e.command.clone()
            };
            let state = match &e.response {
                None if e.lines.is_empty() => "…".to_owned(),
                None => String::new(),
                Some(r) => format!("{} {} ms", r.status.name(), r.elapsed.as_millis()),
            };
            rows.push(Row {
                entry: i,
                text: format!(
                    "[{}] $ {cmd}   · {}{}",
                    clock(e.at_ms),
                    e.source,
                    if state.is_empty() {
                        String::new()
                    } else {
                        format!(" · {state}")
                    }
                ),
                style: RowStyle::Header,
            });
            for l in &e.lines {
                rows.push(Row {
                    entry: i,
                    text: format!("  {l}"),
                    style: RowStyle::Err,
                });
            }
            let Some(r) = &e.response else { continue };
            if e.sensitive && masked && !r.lines.is_empty() {
                rows.push(Row {
                    entry: i,
                    text: format!("  {}", mask::hidden(r.lines.len())),
                    style: RowStyle::Hidden,
                });
            } else {
                for l in r.lines.iter().take(SHOW_LINES) {
                    rows.push(Row {
                        entry: i,
                        text: format!("  {}", show(l)),
                        style: RowStyle::Out,
                    });
                }
                if r.lines.len() > SHOW_LINES {
                    rows.push(Row {
                        entry: i,
                        text: format!(
                            "  … {} more line(s): Copy has them all",
                            r.lines.len() - SHOW_LINES
                        ),
                        style: RowStyle::Note,
                    });
                }
                if e.parsed && !(e.sensitive && masked) {
                    for (k, v) in buddy_modem::parse::facts(r) {
                        rows.push(Row {
                            entry: i,
                            text: format!("  = {k}: {}", show(&v)),
                            style: RowStyle::Fact,
                        });
                    }
                    for l in r.lines.iter().take(200) {
                        let (p, f) = buddy_modem::parse::fields(l);
                        if f.len() > 1 {
                            let cells: Vec<String> = f
                                .iter()
                                .enumerate()
                                .map(|(n, v)| format!("[{n}] {}", show(v)))
                                .collect();
                            rows.push(Row {
                                entry: i,
                                text: format!("  = {p} {}", cells.join("  ")),
                                style: RowStyle::Fact,
                            });
                        }
                    }
                }
            }
            for u in &r.urcs {
                rows.push(Row {
                    entry: i,
                    text: format!("  (unsolicited) {}", show(u)),
                    style: RowStyle::Urc,
                });
            }
            let end = if r.terminal.is_empty() {
                r.status.name().to_owned()
            } else {
                r.terminal.clone()
            };
            let detail = r
                .detail
                .as_ref()
                .map(|d| format!(" - {d}"))
                .unwrap_or_default();
            rows.push(Row {
                entry: i,
                text: format!("  {end}{detail}"),
                style: if e.error {
                    RowStyle::Err
                } else {
                    RowStyle::Note
                },
            });
        }
        self.rows = rows;
    }

    /// An entry as text, as it is shown (masked unless revealed).
    pub fn entry_text(&self, i: usize) -> String {
        let e = &self.entries[i];
        let masked = self.shown_masked(e);
        let (maskf, cmdf) = (self.masker(), self.command_masker());
        let show = |l: &str| if masked { maskf(l) } else { l.to_owned() };
        let mut t = String::new();
        if !e.command.is_empty() {
            t.push_str(&if masked {
                cmdf(&e.command)
            } else {
                e.command.clone()
            });
            t.push('\n');
        }
        for l in &e.lines {
            t.push_str(&show(l));
            t.push('\n');
        }
        if let Some(r) = &e.response {
            if e.sensitive && masked {
                t.push_str(&mask::hidden(r.lines.len()));
                t.push('\n');
            } else {
                for l in &r.lines {
                    t.push_str(&show(l));
                    t.push('\n');
                }
            }
            t.push_str(if r.terminal.is_empty() {
                r.status.name()
            } else {
                &r.terminal
            });
            t.push('\n');
        }
        t
    }

    /// The history as JSON lines (identifiers masked unless asked).
    /// The terminal's command history (typed or run from a click).
    pub fn history_cmds(&self) -> &[String] {
        &self.history_cmds
    }

    pub fn export_jsonl(&self, unmasked: bool) -> String {
        let mut out = String::new();
        for e in &self.entries {
            // (a masked export masks as privacy mode does: numbers and
            // cells too)
            let show = |l: &str| {
                if unmasked {
                    l.to_owned()
                } else {
                    mask::private_line(l)
                }
            };
            let mut v = serde_json::json!({
                "time_ms": e.at_ms as u64,
                "command": if unmasked { e.command.clone() } else { mask::private_line(&e.command) },
                "risk": e.risk.map(Risk::name),
                "source": e.source,
            });
            if !e.lines.is_empty() {
                v["notes"] = e.lines.iter().map(|l| show(l)).collect();
            }
            if let Some(r) = &e.response {
                v["status"] = r.status.name().into();
                v["terminal"] = r.terminal.clone().into();
                v["elapsed_ms"] = (r.elapsed.as_millis() as u64).into();
                v["lines"] = if e.sensitive && !unmasked {
                    serde_json::json!([mask::hidden(r.lines.len())])
                } else {
                    r.lines.iter().map(|l| show(l)).collect()
                };
                v["unsolicited"] = r.urcs.iter().map(|l| show(l)).collect();
            }
            out.push_str(&v.to_string());
            out.push('\n');
        }
        out
    }

    // --- drawing ---

    /// The phone's Modem tab.
    #[allow(clippy::too_many_arguments)]
    pub fn ui(
        &mut self,
        ui: &mut Ui,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        generation: u64,
        local: &Path,
        twin: bool,
        companion: Option<buddy_companion::setup::Trust>,
    ) {
        let k = Some(key.clone());
        self.target = key.serial.clone();
        self.ensure_catalog(jobs, &k);
        self.tick_search(jobs, &k, ui.ctx());
        if self.support.is_none() && !self.detecting {
            self.detecting = true;
            modem::detect(jobs, key.clone(), dev.clone());
        }
        self.rebuild();
        self.auto_connect_step(ui.ctx(), jobs, key, dev);
        self.auto_notice_card(ui);
        self.top_bar(ui, Some(key), Some(dev), jobs);
        self.no_root_card(ui);
        self.research_bar(ui);
        // (tabs inside the page: DESIGN.md 3)
        crate::ui::kit::tabs(
            ui,
            &mut self.view,
            &[
                (View::Radio, "Radio"),
                (View::Terminal, "AT terminal"),
                (View::Catalog, "Catalog"),
                (View::Devinfo, "Devinfo"),
            ],
        );
        if let Some((t, err)) = &self.notice {
            let (t, err) = (t.clone(), *err);
            ui.horizontal(|ui| {
                if err {
                    error_label(ui, &t);
                } else {
                    ui.label(&t);
                }
                if ui.small_button("OK").clicked() {
                    self.notice = None;
                }
            });
        }
        ui.separator();
        // (the radio is read only while it is shown)
        if self.view == View::Radio {
            if self.info_cancel.is_none() {
                let c = Cancel::new();
                self.info_cancel = Some(c.clone());
                modem::info_stream(jobs, key.clone(), dev.clone(), companion, c);
            }
        } else {
            self.pause();
        }
        match self.view {
            View::Radio => self.radio(ui),
            View::Terminal => self.terminal(ui, jobs, &k, twin, local),
            View::Catalog => self.catalog_view(ui, twin),
            View::Devinfo => self.devinfo_view(ui, jobs, key, dev, local),
        }
        self.load_user_file(jobs, &k);
        self.ask_dialog(ui.ctx(), jobs, Some((key, dev, generation)));
    }

    /// The serial modems of this computer.
    pub fn ui_pc(&mut self, ui: &mut Ui, jobs: &Jobs, local: &Path) {
        if let Link::Ready(w) = &self.link {
            self.target = w.split(" at ").next().unwrap_or(w).to_owned();
        }
        self.ensure_catalog(jobs, &None);
        self.tick_search(jobs, &None, ui.ctx());
        if !self.ports_listed {
            self.ports_listed = true;
            modem::list_ports(jobs);
        }
        self.rebuild();
        crate::ui::kit::section(ui, "Modems on this computer (serial ports)");
        ui.label(
            RichText::new("A phone in modem or diag USB mode, a USB LTE/5G modem: a generic AT terminal. Nothing is sent until you connect.")
                .weak(),
        );
        self.top_bar(ui, None, None, jobs);
        self.research_bar(ui);
        crate::ui::kit::tabs(
            ui,
            &mut self.view,
            &[(View::Terminal, "AT terminal"), (View::Catalog, "Catalog")],
        );
        if let Some((t, err)) = self.notice.clone() {
            ui.horizontal(|ui| {
                if err {
                    error_label(ui, &t);
                } else {
                    ui.label(&t);
                }
                if ui.small_button("OK").clicked() {
                    self.notice = None;
                }
            });
        }
        ui.separator();
        match self.view {
            View::Catalog => self.catalog_view(ui, false),
            _ => self.terminal(ui, jobs, &None, false, local),
        }
        self.load_user_file(jobs, &None);
        self.ask_dialog(ui.ctx(), jobs, None);
    }

    /// The automatic connect: once per phone, when the model is supported
    /// (or tried anyway) and the phone has root; a deadline of 60 s.
    fn auto_connect_step(
        &mut self,
        ctx: &egui::Context,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
    ) {
        if let (Some(t), Link::Starting) = (self.auto_since, &self.link)
            && t.elapsed() > Duration::from_secs(60)
        {
            self.auto_since = None;
            self.disconnect();
            self.link = Link::Ended("no answer within 60 s (su asks on the phone)".into());
            return;
        }
        if matches!(self.link, Link::Ready(_) | Link::Ended(_)) {
            self.auto_since = None;
        }
        if self.link == Link::Starting && self.auto_since.is_some() {
            // (the 60 s deadline is checked in a frame: one is asked for)
            ctx.request_repaint_after(Duration::from_secs(1));
        }
        if !self.auto_connect
            || self.side != Side::Phone
            || self.auto_tried
            || self.session.is_some()
            || self.link != Link::Idle
        {
            return;
        }
        let allowed = self.auto_supported();
        if allowed && matches!(self.root, Some(RootHint::Adbd | RootHint::SuInstalled)) {
            match self.auto_answer {
                // (the one-time notice first: su may ask on the phone)
                None => return,
                Some(false) => {
                    self.auto_tried = true;
                    return;
                }
                Some(true) => {}
            }
            self.auto_tried = true;
            self.auto_since = Some(Instant::now());
            self.connect(jobs, Some(key.clone()), Kind::Phone(dev.clone()));
        }
    }

    /// The model is supported (or tried anyway).
    fn auto_supported(&self) -> bool {
        match self
            .support
            .as_ref()
            .and_then(|s| s.as_ref().ok())
            .map(|s| &s.verdict)
        {
            Some(Verdict::Supported) => true,
            Some(Verdict::Unverified(_)) => self.try_unverified,
            _ => false,
        }
    }

    /// The one-time notice before the first automatic connect of a phone:
    /// su may ask on the phone. The answer is kept per phone.
    fn auto_notice_card(&mut self, ui: &mut Ui) {
        if !self.auto_connect
            || self.side != Side::Phone
            || self.auto_tried
            || self.auto_answer.is_some()
            || self.session.is_some()
            || self.link != Link::Idle
            || !self.auto_supported()
            || !matches!(self.root, Some(RootHint::Adbd | RootHint::SuInstalled))
        {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(
                "This phone has root: the AT channel can connect by itself when this page opens. \
                 su may then ask for permission on the phone.",
            );
            if ui.button("Connect by itself").clicked() {
                self.auto_answer = Some(true);
            }
            if ui.button("Not by itself").clicked() {
                self.auto_answer = Some(false);
            }
        });
    }

    /// Why AT needs root and what works without (once, on a phone without
    /// root).
    fn no_root_card(&mut self, ui: &mut Ui) {
        if self.side != Side::Phone || self.root != Some(RootHint::None) {
            return;
        }
        let pal = crate::theme::palette(ui.ctx());
        egui::Frame::new()
            .fill(pal.cool_soft)
            .inner_margin(egui::Margin::symmetric(6, 3))
            .corner_radius(3.0)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(NO_ROOT).color(pal.ink));
                ui.horizontal_wrapped(|ui| {
                    ui.hyperlink_to("Root with Magisk (buddy's docs)", ROOT_DOCS);
                    ui.label("or");
                    if ui
                        .button("Serial modem on this computer")
                        .on_hover_text("A USB modem, or a phone in a USB modem mode (for example Samsung's), needs no root here")
                        .clicked()
                    {
                        self.want_serial = true;
                    }
                });
            });
    }

    fn load_user_file(&mut self, jobs: &Jobs, key: &Option<DeviceKey>) {
        if let Some(p) = self.pending_user_file.take() {
            modem::load_catalog(jobs, key.clone(), Some(std::path::PathBuf::from(p)));
        }
    }

    fn top_bar(&mut self, ui: &mut Ui, key: Option<&DeviceKey>, dev: Option<&Device>, jobs: &Jobs) {
        let pal = crate::theme::palette(ui.ctx());
        if self.side == Side::Phone {
            match &self.support {
                None => {
                    ui.label(
                        RichText::new("Checking the phone against the support matrix…").weak(),
                    );
                }
                Some(Err(e)) => error_label(ui, &format!("The phone could not be checked: {e}")),
                Some(Ok(s)) => {
                    let color = match s.verdict {
                        Verdict::Supported => pal.ok,
                        Verdict::Unverified(_) => pal.warn,
                        Verdict::Unsupported(_) => pal.bad,
                    };
                    ui.colored_label(color, s.summary()).on_hover_text(format!(
                        "Baseband: {}\nThe AT channel is {} (IPC_RAW, the DUN channel), as root. Never the RIL, diagnostic or OEM channels.",
                        if s.baseband.is_empty() { "?" } else { &s.baseband },
                        buddy_modem::phone::CHANNEL
                    ));
                    model_panel(ui, s);
                }
            }
        }
        ui.horizontal_wrapped(|ui| {
            match &self.link {
                Link::Idle => ui.label("AT channel: not connected"),
                Link::Starting => ui.label(if self.auto_since.is_some() {
                    "AT channel: connecting by itself (the phone has root; su may ask on the phone)…"
                } else {
                    "AT channel: starting… (su may ask on the phone)"
                }),
                Link::Ready(w) => ui.colored_label(pal.ok, format!("AT channel: {w}")),
                Link::Ended(w) => ui.colored_label(
                    pal.warn,
                    if self.auto_tried {
                        format!("AT channel: ended ({w}) - not retried by itself: click Connect to try again")
                    } else {
                        format!("AT channel: ended ({w})")
                    },
                ),
            };
            if self.side == Side::Phone {
                ui.checkbox(
                    &mut self.auto_connect,
                    "Connect the AT channel automatically when the phone has root",
                )
                .on_hover_text("Once per phone, when the Modem tab opens. After a failure or Disconnect it waits for your click. The hard limits and the gate stay as they are.");
            }
            if self.session.is_some() {
                if ui.button("Disconnect").clicked() {
                    self.disconnect();
                }
                return;
            }
            match (self.side, key, dev) {
                (Side::Phone, Some(key), Some(dev)) => {
                    let verdict = self.support.as_ref().and_then(|s| s.as_ref().ok()).map(|s| s.verdict.clone());
                    let allowed = match &verdict {
                        Some(Verdict::Supported) => true,
                        Some(Verdict::Unverified(_)) => {
                            ui.checkbox(&mut self.try_unverified, "try anyway (unverified)");
                            self.try_unverified
                        }
                        _ => false,
                    };
                    let rooted = self.root != Some(RootHint::None);
                    let b = ui
                        .add_enabled(allowed && rooted, egui::Button::new("Connect the AT channel (root)"))
                        .on_disabled_hover_text(if allowed {
                            NO_ROOT
                        } else {
                            "This phone's modem is not supported for the AT channel (Model and modem says why): the Radio view works without."
                        });
                    if b.clicked() {
                        self.auto_tried = true;
                        self.auto_since = None;
                        self.connect(jobs, Some(key.clone()), Kind::Phone(dev.clone()));
                    }
                }
                _ => {
                    egui::ComboBox::from_id_salt("modem-port")
                        .selected_text(if self.port.is_empty() { "a port" } else { &self.port })
                        .show_ui(ui, |ui| {
                            for p in &self.ports {
                                let label = if p.description.is_empty() {
                                    p.path.clone()
                                } else {
                                    format!("{} - {}", p.path, p.description)
                                };
                                ui.selectable_value(&mut self.port, p.path.clone(), label);
                            }
                        });
                    let l = ui.label("Port:");
                    ui.add(egui::TextEdit::singleline(&mut self.port).desired_width(140.0).hint_text("/dev/ttyUSB2, COM5"))
                        .labelled_by(l.id);
                    egui::ComboBox::from_id_salt("modem-baud")
                        .selected_text(self.baud.to_string())
                        .show_ui(ui, |ui| {
                            for b in [9600u32, 19_200, 38_400, 57_600, 115_200, 230_400, 460_800, 921_600] {
                                ui.selectable_value(&mut self.baud, b, b.to_string());
                            }
                        });
                    ui.checkbox(&mut self.rts_cts, "RTS/CTS");
                    if ui.button("List ports").clicked() {
                        modem::list_ports(jobs);
                    }
                    if self.ports.is_empty() {
                        ui.label(RichText::new("no serial ports found").weak());
                    }
                    if ui
                        .add_enabled(!self.port.trim().is_empty(), egui::Button::new("Connect"))
                        .clicked()
                    {
                        let s = buddy_modem::serial::Settings {
                            baud: self.baud,
                            rts_cts: self.rts_cts,
                        };
                        self.connect(jobs, None, Kind::Serial(self.port.trim().to_owned(), s));
                    }
                }
            }
        });
    }

    fn research_bar(&mut self, ui: &mut Ui) {
        let pal = crate::theme::palette(ui.ctx());
        ui.horizontal(|ui| {
            let before = self.research;
            ui.toggle_value(&mut self.research, "Research Mode (this session)")
                .on_hover_text("Unmasks answers and identifiers, and skips the confirmation of active, dangerous and unknown commands - as the research tool's switch. Destructive commands still ask; identity writers never run. Never saved: off at every start.");
            if before != self.research {
                self.all_dirty();
            }
        });
        if self.research {
            egui::Frame::new()
                .fill(pal.bad_soft)
                .inner_margin(egui::Margin::symmetric(6, 3))
                .corner_radius(3.0)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new("RESEARCH MODE is on for this session: answers and identifiers are unmasked, and active, dangerous and unknown commands run without asking. Destructive commands still ask; identity writers never run.")
                            .color(pal.ink)
                            .strong(),
                    );
                });
        }
    }

    fn radio(&mut self, ui: &mut Ui) {
        let pal = crate::theme::palette(ui.ctx());
        if let Some(e) = &self.info_error {
            error_label(ui, e);
        }
        let privacy = self.privacy;
        let Some(info) = &self.info else {
            ui.label(RichText::new("Reading the radio (dumpsys telephony.registry, gsm.* properties; the companion where it can)…").weak());
            return;
        };
        // (under a tall header there is no room left for a scroll area of its
        // own: its viewport would be empty and its rows out of reach - the
        // page's own scroll carries them then: review net-8 R8-6)
        let mut body = |ui: &mut Ui| {
            if let Some(b) = &info.baseband {
                ui.label(format!("Baseband: {b}"));
            }
            if info.sims.len() > 1 {
                ui.horizontal(|ui| {
                    ui.label("Graph for:");
                    for i in 0..info.sims.len() {
                        ui.selectable_value(&mut self.sim, i, format!("SIM {}", i + 1));
                    }
                });
            }
            for s in &info.sims {
                ui.group(|ui| {
                    ui.strong(format!(
                        "Slot {}: {}",
                        s.slot + 1,
                        s.operator.clone().unwrap_or_else(|| "no operator".into())
                    ));
                    egui::Grid::new(("sim", s.slot))
                        .num_columns(2)
                        .show(ui, |ui| {
                            let mut row = |k: &str, v: String| {
                                ui.label(RichText::new(k).weak());
                                ui.label(v);
                                ui.end_row();
                            };
                            row("Network", s.mcc_mnc.clone().unwrap_or_else(|| "?".into()));
                            row(
                                "Technology",
                                format!(
                                    "{} ({}), voice {}{}",
                                    s.data_rat.name(),
                                    s.data_rat.generation(),
                                    s.voice_rat.name(),
                                    s.nr_state
                                        .as_ref()
                                        .map(|n| format!(", NR {n}"))
                                        .unwrap_or_default()
                                ),
                            );
                            row(
                                "Roaming",
                                match s.roaming {
                                    Some(true) => "yes".into(),
                                    Some(false) => "no".into(),
                                    None => "?".into(),
                                },
                            );
                            row("SIM", s.sim_state.clone().unwrap_or_else(|| "?".into()));
                            if let Some(sv) = &s.service {
                                row("Service", sv.clone());
                            }
                            row("Signal", signal_text(&s.signal));
                        });
                });
            }
            ui.add_space(6.0);
            ui.strong("Signal history (this window's session)");
            signal_plot(ui, &pal, &self.history);
            ui.add_space(6.0);
            ui.strong(format!("Cells ({})", info.cells.len()));
            if info.cells.is_empty() {
                ui.label(RichText::new("No cells listed (Android lists them to apps with location access; dumpsys may not have them).").weak());
            } else {
                egui::ScrollArea::horizontal()
                    .id_salt("modem-cells")
                    .show(ui, |ui| {
                        egui::Grid::new("modem-cells-grid")
                            .striped(true)
                            .num_columns(10)
                            .show(ui, |ui| {
                                for h in [
                                    "", "RAT", "MCC-MNC", "Cell", "TAC/LAC", "PCI", "ARFCN",
                                    "Band", "BW", "Signal",
                                ] {
                                    ui.label(RichText::new(h).strong());
                                }
                                ui.end_row();
                                for c in &info.cells {
                                    ui.label(if c.registered { "serving" } else { "neighbour" });
                                    ui.label(c.rat.name());
                                    ui.label(c.mcc_mnc.clone().unwrap_or_default());
                                    // (where the phone is: masked in privacy mode)
                                    let cell = |v: Option<u64>| match v {
                                        Some(_) if privacy => mask::DOT.to_string().repeat(4),
                                        Some(v) => v.to_string(),
                                        None => String::new(),
                                    };
                                    ui.label(cell(c.cell_id));
                                    ui.label(cell(c.tac_lac.map(u64::from)));
                                    ui.label(cell(c.pci.map(u64::from)));
                                    ui.label(c.arfcn.map(|v| v.to_string()).unwrap_or_default());
                                    ui.label(c.band.clone().unwrap_or_default());
                                    ui.label(
                                        c.bandwidth_khz
                                            .map(|v| format!("{} MHz", v / 1000))
                                            .unwrap_or_default(),
                                    );
                                    ui.label(signal_text(&c.signal));
                                    ui.end_row();
                                }
                            });
                    });
            }
            if !info.sources.is_empty() {
                ui.label(
                    RichText::new(format!("From: {}", info.sources.join(", ")))
                        .weak()
                        .small(),
                );
            }
            for n in &info.notes {
                ui.label(RichText::new(n).weak().small());
            }
        };
        if ui.available_height() < 260.0 {
            body(ui);
        } else {
            egui::ScrollArea::vertical()
                .id_salt("modem-radio")
                .auto_shrink([false, false])
                .show(ui, body);
        }
    }

    fn terminal(
        &mut self,
        ui: &mut Ui,
        jobs: &Jobs,
        key: &Option<DeviceKey>,
        twin: bool,
        local: &Path,
    ) {
        let pal = crate::theme::palette(ui.ctx());
        let connected = matches!(self.link, Link::Ready(_));
        ui.horizontal_wrapped(|ui| {
            if self.side == Side::Phone {
                ui.label("Profiles:");
                for p in catalog::PROFILES {
                    if ui
                        .add_enabled(connected, egui::Button::new(*p).small())
                        .on_hover_text(catalog::profile(p).join(" "))
                        .clicked()
                    {
                        let lines: Vec<(String, Option<String>)> = catalog::profile(p).iter().map(|c| ((*c).to_owned(), None)).collect();
                        self.submit_many(&lines, &format!("profile {p}"), twin, false);
                    }
                }
            } else {
                let vendors = vendor_list();
                egui::ComboBox::from_id_salt("modem-vendor")
                    .selected_text(vendors[self.vendor.min(vendors.len() - 1)].name())
                    .show_ui(ui, |ui| {
                        for (i, v) in vendors.iter().enumerate() {
                            ui.selectable_value(&mut self.vendor, i, v.name());
                        }
                    });
                let v = vendors[self.vendor.min(vendors.len() - 1)];
                ui.menu_button("Presets", |ui| {
                    egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                        for p in buddy_modem::vendor::presets(v) {
                            if ui.button(format!("{}: {}", p.group, p.label)).on_hover_text(format!("{}\n{}", p.command, p.note)).clicked() {
                                self.input = p.command.to_owned();
                                ui.close();
                            }
                        }
                    });
                });
            }
            ui.separator();
            if ui.button("Copy all (as shown)").clicked() {
                let t: Vec<String> = (0..self.entries.len()).map(|i| self.entry_text(i)).collect();
                ui.ctx().copy_text(t.join(""));
            }
            ui.checkbox(&mut self.export_unmasked, "export with identifiers")
                .on_hover_text("An explicit export may hold IMEI, IMSI and ICCID unmasked: keep such a file private.");
            if ui.button("Export…").on_hover_text(format!("JSON lines into {}", local.display())).clicked() {
                let name = format!("modem-{}.jsonl", stamp());
                modem::export(jobs, key.clone(), local.to_path_buf(), name, self.export_jsonl(self.export_unmasked));
            }
            if ui.button("Clear").clicked() {
                self.entries.clear();
                self.all_dirty();
            }
        });
        let input_h = 36.0;
        let row_h = (ui.text_style_height(&egui::TextStyle::Monospace) + 2.0)
            .max(ui.spacing().interact_size.y);
        self.rebuild();
        let mut toggle: Option<(usize, u8)> = None;
        egui::Frame::new()
            .fill(pal.sunken)
            .inner_margin(4.0)
            .show(ui, |ui| {
                egui::ScrollArea::both()
                    .id_salt("modem-term")
                    .max_height((ui.available_height() - input_h - 170.0).max(120.0))
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show_rows(ui, row_h, self.rows.len(), |ui, range| {
                        for i in range {
                            let r = &self.rows[i];
                            let (shown, _) = super::shell::shown(&r.text);
                            let color = match r.style {
                                RowStyle::Header => pal.ink,
                                RowStyle::Out | RowStyle::Fact => pal.ink,
                                RowStyle::Err => pal.bad,
                                RowStyle::Urc => pal.cool,
                                RowStyle::Note => pal.muted,
                                RowStyle::Hidden => pal.warn,
                            };
                            let mut rt = RichText::new(shown).monospace().color(color);
                            if r.style == RowStyle::Header {
                                rt = rt.strong();
                            }
                            ui.horizontal(|ui| {
                                ui.add(egui::Label::new(rt).extend());
                                if r.style == RowStyle::Header {
                                    let e = &self.entries[r.entry];
                                    if let Some(risk) = e.risk {
                                        ui.label(risk_tag(&pal, risk));
                                    }
                                    if ui.small_button("Copy").clicked() {
                                        toggle = Some((r.entry, 0));
                                    }
                                    if e.response.is_some()
                                        && ui
                                            .small_button(if e.parsed { "Raw" } else { "Parsed" })
                                            .clicked()
                                    {
                                        toggle = Some((r.entry, 1));
                                    }
                                    if !self.research
                                        && !self.privacy
                                        && e.maskable
                                        && ui
                                            .small_button(if e.revealed {
                                                "Hide"
                                            } else {
                                                "Reveal"
                                            })
                                            .clicked()
                                    {
                                        toggle = Some((r.entry, 2));
                                    }
                                } else if r.style == RowStyle::Urc
                                    && !self.research
                                    && !self.privacy
                                    && self.entries[r.entry].command.is_empty()
                                    && self.entries[r.entry].maskable
                                    && ui
                                        .small_button(if self.entries[r.entry].revealed {
                                            "Hide"
                                        } else {
                                            "Reveal"
                                        })
                                        .clicked()
                                {
                                    toggle = Some((r.entry, 2));
                                }
                            });
                        }
                    });
            });
        match toggle {
            Some((i, 0)) => {
                let t = self.entry_text(i);
                ui.ctx().copy_text(t);
            }
            Some((i, 1)) => {
                self.entries[i].parsed = !self.entries[i].parsed;
                self.dirty(i);
            }
            Some((i, 2)) => {
                self.entries[i].revealed = !self.entries[i].revealed;
                self.dirty(i);
            }
            _ => {}
        }
        ui.horizontal(|ui| {
            let l = ui.label(RichText::new("AT>").monospace());
            let r = ui
                .add(
                    egui::TextEdit::singleline(&mut self.input)
                        .font(egui::TextStyle::Monospace)
                        .hint_text("AT+CSQ - one command line; it passes the gate first")
                        .desired_width(ui.available_width() - 170.0),
                )
                .labelled_by(l.id);
            let mut send = false;
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                send = true;
                r.request_focus();
            }
            if r.has_focus() {
                let (up, down) =
                    ui.input(|i| (i.key_pressed(Key::ArrowUp), i.key_pressed(Key::ArrowDown)));
                if up && !self.history_cmds.is_empty() {
                    let p = self
                        .hist_pos
                        .map_or(self.history_cmds.len() - 1, |p| p.saturating_sub(1));
                    self.hist_pos = Some(p);
                    self.input = self.history_cmds[p].clone();
                }
                if down && let Some(p) = self.hist_pos {
                    if p + 1 < self.history_cmds.len() {
                        self.hist_pos = Some(p + 1);
                        self.input = self.history_cmds[p + 1].clone();
                    } else {
                        self.hist_pos = None;
                        self.input.clear();
                    }
                }
            }
            if ui
                .add_enabled(connected, egui::Button::new("Send"))
                .clicked()
            {
                send = true;
            }
            if send && connected {
                let line = self.input.trim().to_owned();
                if !line.is_empty() {
                    self.remember(&line);
                    self.input.clear();
                    self.submit(&line, "typed", twin, false);
                }
            }
            if let Some(c) = self.catalog.as_ref()
                && !self.input.trim().is_empty()
            {
                let line = self.input.trim();
                // (worked out when the line changes, not per frame)
                if self.hint.0 != line {
                    self.hint = (line.to_owned(), c.risk_of(line));
                }
                let r = self.hint.1;
                if let Some(why) = risk::not_offered(line) {
                    ui.colored_label(pal.bad, "not offered").on_hover_text(why);
                } else {
                    ui.colored_label(risk_color(&pal, r), r.name());
                }
            }
        });
        egui::CollapsingHeader::new("SMS PDU and USSD")
            .id_salt("modem-tools")
            .show(ui, |ui| {
                self.tools(ui, connected, twin);
            });
    }

    fn tools(&mut self, ui: &mut Ui, connected: bool, twin: bool) {
        ui.horizontal(|ui| {
            let l = ui.label("SMS to");
            ui.add(
                egui::TextEdit::singleline(&mut self.sms_to)
                    .desired_width(140.0)
                    .hint_text("+4917…"),
            )
            .labelled_by(l.id);
            let l = ui.label("text");
            ui.add(
                egui::TextEdit::singleline(&mut self.sms_text)
                    .desired_width(260.0)
                    .hint_text("text"),
            )
            .labelled_by(l.id);
            if ui.button("Make PDU").clicked() {
                self.sms_out = match buddy_modem::sms::encode_submit(
                    None,
                    self.sms_to.trim(),
                    &self.sms_text,
                    &Default::default(),
                ) {
                    Ok(parts) => parts
                        .iter()
                        .map(|p| format!("AT+CMGS={}  {}", p.tpdu_len, p.hex))
                        .collect(),
                    Err(e) => vec![format!("not encoded: {e}")],
                };
            }
            if ui
                .add_enabled(
                    connected && !self.sms_to.trim().is_empty(),
                    egui::Button::new("Send SMS…"),
                )
                .on_hover_text("PDU mode (AT+CMGF=0), then AT+CMGS per part: asks first")
                .clicked()
            {
                match buddy_modem::sms::encode_submit(
                    None,
                    self.sms_to.trim(),
                    &self.sms_text,
                    &Default::default(),
                ) {
                    Ok(parts) => {
                        let mut lines = vec![("AT+CMGF=0".to_owned(), None)];
                        for p in parts {
                            lines.push((format!("AT+CMGS={}", p.tpdu_len), Some(p.hex.clone())));
                        }
                        self.submit_many(&lines, "SMS", twin, false);
                    }
                    Err(e) => {
                        self.notice = Some((format!("The message could not be encoded: {e}"), true))
                    }
                }
            }
        });
        for l in &self.sms_out {
            ui.label(RichText::new(l).monospace().small());
        }
        ui.horizontal(|ui| {
            let l = ui.label("Decode a PDU");
            ui.add(
                egui::TextEdit::singleline(&mut self.sms_hex)
                    .desired_width(360.0)
                    .hint_text("07917283010010F5040BC8…"),
            )
            .labelled_by(l.id);
        });
        if !self.sms_hex.trim().is_empty() {
            let t = match buddy_modem::sms::decode(self.sms_hex.trim()) {
                Ok(p) => p.summary(),
                Err(e) => format!("not a PDU: {e}"),
            };
            ui.label(RichText::new(t).monospace().small());
        }
        ui.horizontal(|ui| {
            let l = ui.label("USSD");
            ui.add(egui::TextEdit::singleline(&mut self.ussd).desired_width(120.0).hint_text("*100#"))
                .labelled_by(l.id);
            if ui
                .add_enabled(connected && !self.ussd.trim().is_empty(), egui::Button::new("Send USSD…"))
                .on_hover_text("A USSD code can change call forwarding or a subscription: it always asks first")
                .clicked()
            {
                match buddy_modem::ussd::command(self.ussd.trim(), buddy_modem::ussd::CusdMode::Text) {
                    Ok(c) => self.submit(&c, "USSD", twin, true),
                    Err(e) => self.notice = Some((format!("Not a USSD code: {e}"), true)),
                }
            }
        });
    }

    fn catalog_view(&mut self, ui: &mut Ui, twin: bool) {
        let pal = crate::theme::palette(ui.ctx());
        let Some(cat) = self.catalog.clone() else {
            match &self.catalog_error {
                Some(e) => error_label(ui, e),
                None => {
                    ui.label("Loading the catalog…");
                }
            }
            return;
        };
        ui.horizontal_wrapped(|ui| {
            let l = ui.label("Search:");
            ui.add(
                egui::TextEdit::singleline(&mut self.query.text)
                    .desired_width(180.0)
                    .hint_text("imei, CSQ, Antenne…"),
            )
            .labelled_by(l.id);
            egui::ComboBox::from_id_salt("modem-cat")
                .selected_text(if self.query.category.is_empty() {
                    "all categories"
                } else {
                    &self.query.category
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.query.category, String::new(), "all categories");
                    for (c, n) in cat.categories() {
                        ui.selectable_value(
                            &mut self.query.category,
                            c.clone(),
                            format!("{c} ({n})"),
                        );
                    }
                });
            egui::ComboBox::from_id_salt("modem-risk")
                .selected_text(self.query.risk.map_or("any risk", Risk::name))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.query.risk, None, "any risk");
                    for r in Risk::ALL {
                        ui.selectable_value(&mut self.query.risk, Some(r), r.name());
                    }
                });
            egui::ComboBox::from_id_salt("modem-ev")
                .selected_text(if self.query.evidence.is_empty() {
                    "any evidence"
                } else {
                    &self.query.evidence
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.query.evidence, String::new(), "any evidence");
                    for (l, t) in [
                        ("A", "A: full handler analysis"),
                        ("B", "B: standard + dispatch"),
                        ("C", "C: symbol/string-derived"),
                        ("D", "D: semantics open"),
                        ("T", "T: text only"),
                    ] {
                        ui.selectable_value(&mut self.query.evidence, l.to_owned(), t);
                    }
                });
            ui.checkbox(&mut self.query.runnable, "with an invocation");
        });
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!(
                    "{} of {} commands",
                    self.hits.len(),
                    cat.entries.len()
                ))
                .weak(),
            );
            if !self.query.category.is_empty() && self.side == Side::Phone {
                // (worked out once per category, not per frame)
                if self.category_inv.0 != self.query.category {
                    self.category_inv = (
                        self.query.category.clone(),
                        cat.category_invocations(&self.query.category),
                    );
                }
                let inv = self.category_inv.1.clone();
                if ui
                    .add_enabled(
                        matches!(self.link, Link::Ready(_)) && !inv.is_empty(),
                        egui::Button::new(format!("Run the category ({})", inv.len())).small(),
                    )
                    .clicked()
                {
                    let lines: Vec<(String, Option<String>)> =
                        inv.into_iter().map(|c| (c, None)).collect();
                    let src = format!("category {}", self.query.category);
                    self.submit_many(&lines, &src, twin, false);
                    self.view = View::Terminal;
                }
            }
            ui.separator();
            let l = ui.label("Your catalog file:");
            ui.add(
                egui::TextEdit::singleline(&mut self.user_file)
                    .desired_width(220.0)
                    .hint_text("/path/extra-commands.tsv"),
            )
            .labelled_by(l.id);
            if ui
                .small_button("Load")
                .on_hover_text(
                    "The research tool's TSV (5 to 14 fields): adds or overrides entries",
                )
                .clicked()
                && !self.user_file.trim().is_empty()
            {
                self.catalog_loading = true;
                // (the key: the pane's own; a phone pane's events come by it)
                self.pending_user_file = Some(self.user_file.trim().into());
            }
        });
        let row_h = ui.spacing().interact_size.y;
        ui.columns(2, |cols| {
            egui::ScrollArea::vertical()
                .id_salt("modem-hits")
                .auto_shrink([false, false])
                .show_rows(&mut cols[0], row_h, self.hits.len(), |ui, range| {
                    for i in range {
                        let idx = self.hits[i];
                        let e = &cat.entries[idx];
                        ui.horizontal(|ui| {
                            ui.label(risk_tag(&pal, e.risk));
                            let label =
                                format!("{}  [{}]  {}", e.name, e.evidence_level, e.description);
                            if ui
                                .add(
                                    egui::Button::selectable(self.selected == Some(idx), label)
                                        .truncate(),
                                )
                                .clicked()
                            {
                                self.selected = Some(idx);
                            }
                        });
                    }
                });
            let ui = &mut cols[1];
            egui::ScrollArea::vertical()
                .id_salt("modem-detail")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let Some(e) = self.selected.and_then(|i| cat.entries.get(i)) else {
                        ui.label(RichText::new("Choose a command for its details.").weak());
                        return;
                    };
                    crate::ui::kit::section(ui, &e.name);
                    ui.horizontal_wrapped(|ui| {
                        ui.colored_label(risk_color(&pal, e.risk), e.risk.name());
                        ui.label(format!("evidence {}", e.evidence_level));
                        ui.label(&e.category);
                        if e.user {
                            ui.label(RichText::new("from your file").weak());
                        }
                    });
                    if let Some(why) = e.not_offered {
                        gate_banner(ui, &format!("Not offered: {why}"));
                    }
                    let inv = e.invocation.clone();
                    let refused = e.refused();
                    let template = if inv.is_empty() { e.template() } else { None };
                    let connected = matches!(self.link, Link::Ready(_));
                    ui.horizontal(|ui| {
                        let into = ui.add_enabled(
                            refused.is_none() && (!inv.is_empty() || template.is_some()),
                            egui::Button::new(if inv.is_empty() {
                                "Template into the terminal"
                            } else {
                                "Into the terminal"
                            }),
                        );
                        let into = match (refused, inv.is_empty() && template.is_none()) {
                            (Some(why), _) => into.on_disabled_hover_text(format!("Never offered (hard limit): {why}")),
                            (None, true) => into.on_disabled_hover_text("No form of this command is known."),
                            _ => into.on_hover_text(if inv.is_empty() {
                                "Puts an editable line with <placeholders> into the input: fill them in, then Send"
                            } else {
                                "Puts the command into the input line"
                            }),
                        };
                        if into.clicked() {
                            self.input = if inv.is_empty() { template.clone().unwrap_or_default() } else { inv.clone() };
                            self.view = View::Terminal;
                        }
                        let can = refused.is_none() && !inv.is_empty() && connected;
                        let run = ui.add_enabled(can, egui::Button::new("Run"));
                        let run = if can {
                            run.on_hover_text("Runs it through the gate; the command and its answer go into the terminal, as if typed")
                        } else if let Some(why) = refused {
                            run.on_disabled_hover_text(format!("Never offered (hard limit): {why}"))
                        } else if inv.is_empty() {
                            run.on_disabled_hover_text("It needs parameters (or is a read/test form only): put the template into the terminal, fill in the <placeholders>, then Send")
                        } else {
                            run.on_disabled_hover_text("Connect the AT channel first (it needs root)")
                        };
                        if run.clicked() {
                            self.submit(&inv, "catalog", twin, false);
                            self.view = View::Terminal;
                        }
                    });
                    let mut field = |k: &str, v: &str, mono: bool| {
                        if v.is_empty() {
                            return;
                        }
                        ui.label(RichText::new(k).strong());
                        let rt = RichText::new(v);
                        ui.add(egui::Label::new(if mono { rt.monospace() } else { rt }).wrap());
                    };
                    field("Invocation", &e.invocation, true);
                    field("Arguments", &e.arguments, false);
                    field("Firmware syntax", &e.firmware_syntax, true);
                    field("Description", &e.description, false);
                    field("Long description", &e.long_description, false);
                    field("Evidence", &e.evidence, false);
                    field("Handlers", &e.handlers, true);
                    let builds: Vec<&str> = catalog::BUILDS
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| e.build_mask & (1 << i) != 0)
                        .map(|(_, b)| *b)
                        .collect();
                    field("Builds", &builds.join(", "), true);
                    egui::CollapsingHeader::new("Code and dispatch references")
                        .id_salt("modem-coderef")
                        .show(ui, |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&e.code_reference).monospace().small(),
                                )
                                .wrap(),
                            );
                        });
                });
        });
    }

    fn devinfo_view(
        &mut self,
        ui: &mut Ui,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        local: &Path,
    ) {
        ui.label("The devinfo partition (IMEIs, MAC addresses, serials, board data), read as root and only read. Writing it and switching boot modes are not offered.");
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    !self.devinfo_loading,
                    egui::Button::new("Read devinfo (root)"),
                )
                .clicked()
            {
                self.devinfo_loading = true;
                modem::devinfo(jobs, key.clone(), dev.clone());
            }
            if let Some(Ok(r)) = &self.devinfo {
                if ui
                    .button("Export TXT…")
                    .on_hover_text("Unmasked: it holds the phone's identifiers")
                    .clicked()
                {
                    modem::export(
                        jobs,
                        Some(key.clone()),
                        local.to_path_buf(),
                        format!("devinfo-{}.txt", stamp()),
                        buddy_modem::devinfo::to_txt(r),
                    );
                }
                if ui
                    .button("Export JSON…")
                    .on_hover_text("Unmasked: it holds the phone's identifiers")
                    .clicked()
                {
                    modem::export(
                        jobs,
                        Some(key.clone()),
                        local.to_path_buf(),
                        format!("devinfo-{}.json", stamp()),
                        buddy_modem::devinfo::to_json(r),
                    );
                }
            }
        });
        match &self.devinfo {
            None if self.devinfo_loading => {
                ui.label("Reading…");
            }
            None => {}
            Some(Err(e)) => error_label(ui, e),
            Some(Ok(r)) => {
                let shown = if self.research && !self.privacy {
                    r.clone()
                } else {
                    buddy_modem::devinfo::masked(r)
                };
                let text = buddy_modem::devinfo::to_txt(&shown);
                egui::ScrollArea::both()
                    .id_salt("modem-devinfo")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.add(egui::Label::new(RichText::new(text).monospace()).extend());
                    });
            }
        }
    }

    fn ask_dialog(
        &mut self,
        ctx: &egui::Context,
        jobs: &Jobs,
        phone: Option<(&DeviceKey, &Device, u64)>,
    ) {
        let cmdf = self.command_masker();
        let Some(a) = &mut self.ask else { return };
        // (what must be typed, and the phone's identity read once)
        if a.expect.is_empty() {
            match phone {
                Some((key, dev, generation)) => {
                    a.expect = key.serial.clone();
                    a.generation = generation;
                    modem::read_identity(jobs, key.clone(), dev.clone(), a.seq);
                }
                None => {
                    a.expect = match &self.link {
                        Link::Ready(w) => w.split(" at ").next().unwrap_or(w).to_owned(),
                        _ => String::new(),
                    }
                }
            }
        }
        if let Some((_, _, g)) = phone
            && a.generation != g
        {
            self.ask = None;
            self.notice = Some((
                "The phone changed while asking: nothing was sent.".into(),
                true,
            ));
            return;
        }
        let pal = crate::theme::palette(ctx);
        let mut answer = None;
        let research = self.research;
        let side = self.side;
        let modal = egui::Modal::new(egui::Id::unique("modem-ask")).show(ctx, |ui| {
            ui.set_max_width(520.0);
            crate::ui::kit::section(ui, &a.title);
            ui.label(match side {
                Side::Phone => format!("Phone: {}", a.expect),
                Side::Pc => format!("Port: {}", a.expect),
            });
            ui.add_space(4.0);
            for p in a.items.iter().take(12) {
                ui.horizontal(|ui| {
                    ui.colored_label(risk_color(&pal, p.risk), p.risk.name());
                    ui.label(RichText::new(cmdf(&p.command)).monospace());
                });
            }
            if a.items.len() > 12 {
                ui.label(format!("… and {} more", a.items.len() - 12));
            }
            ui.label(match a.worst {
                Risk::Destructive => "DESTRUCTIVE: it may erase or permanently rewrite modem, SIM or NV data. It asks in Research Mode too.",
                Risk::Dangerous => "Dangerous: RF test, calibration, NV, GPIO or power commands can leave the modem unusable until a reflash.",
                Risk::Active => "Active: it changes state - a network, a call, a message, a setting.",
                _ => "Unknown: what it does is not established (evidence C/D/T at best). It may change modem, SIM, NV, RF, power or network state.",
            });
            if research && a.worst != Risk::Destructive {
                ui.label(RichText::new("(Research Mode is on, but this one asks: a USSD code always asks.)").weak());
            }
            ui.label(RichText::new("It is written to the journal of modem changes.").weak().small());
            ui.add_space(6.0);
            let l = gate_label(ui, match side {
                Side::Phone => "Type the phone's serial to go ahead:",
                Side::Pc => "Type the port's name to go ahead:",
            });
            let r = ui
                .add(egui::TextEdit::singleline(&mut a.typed).hint_text(&a.expect))
                .labelled_by(l.id);
            if ui.memory(|m| m.focused().is_none()) {
                r.request_focus();
            }
            let checked = side == Side::Pc || a.identity.is_some();
            if !checked {
                ui.label(RichText::new("Checking the phone…").weak());
            }
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    answer = Some(false);
                }
                let ok = checked && !a.expect.is_empty() && a.typed == a.expect;
                if ui.add_enabled(ok, egui::Button::new(RichText::new("Send").color(pal.bad))).clicked() {
                    answer = Some(true);
                }
            });
        });
        if modal.should_close() && answer.is_none() {
            answer = Some(false);
        }
        match answer {
            Some(true) => self.ask_yes(),
            Some(false) => self.ask = None,
            None => {}
        }
    }
}

/// Gate A's banner (as `gate_banner`), its label returned: the typed
/// serial's field is labelled by it.
fn gate_label(ui: &mut Ui, text: &str) -> egui::Response {
    let pal = crate::theme::palette(ui.ctx());
    egui::Frame::new()
        .fill(pal.bad_soft)
        .inner_margin(egui::Margin::symmetric(6, 3))
        .corner_radius(3.0)
        .show(ui, |ui| {
            ui.label(RichText::new(text).color(pal.ink).strong())
        })
        .inner
}

/// Why Connect is off on a phone without root.
pub const NO_ROOT: &str = "Why AT needs root: Android has no API for raw AT commands and the modem's device is protected by SELinux, so only su can open it. Without root the Radio view works: SIMs, operator, network type, signal and cells from Android (no root, no identifier). Root: Magisk.";
/// Buddy's docs on rooting.
pub const ROOT_DOCS: &str =
    "https://github.com/c0decave/axross-android-buddy/blob/main/docs/BOOT-AND-ROOT.md#magisk";

/// The phone's model, SoC, modem and AT transport, and the Pixel table.
fn model_panel(ui: &mut Ui, s: &Support) {
    egui::CollapsingHeader::new("Model and modem")
        .id_salt("modem-model")
        .show(ui, |ui| {
            let pixel = s.pixel.as_ref();
            egui::Grid::new("modem-model-grid")
                .num_columns(2)
                .show(ui, |ui| {
                    let mut row = |k: &str, v: String| {
                        let l = ui.label(RichText::new(k).weak());
                        ui.label(v).labelled_by(l.id);
                        ui.end_row();
                    };
                    row(
                        "Model",
                        format!(
                            "{} ({})",
                            if s.model.is_empty() { "?" } else { &s.model },
                            if s.device.is_empty() { "?" } else { &s.device }
                        ),
                    );
                    row(
                        "SoC",
                        if s.soc.is_empty() {
                            "?".into()
                        } else {
                            s.soc.clone()
                        },
                    );
                    row("Modem", s.modem.clone());
                    row(
                        "Baseband",
                        if s.baseband.is_empty() {
                            "? (gsm.version.baseband is empty)".into()
                        } else {
                            s.baseband.clone()
                        },
                    );
                    row(
                        "AT transport",
                        match s.transport {
                            Some(t) if s.verdict == Verdict::Supported => {
                                format!("{t} as root (su, or adbd running as root): a shell relay, nothing installed")
                            }
                            Some(t) => format!("{t} - unverified, only when you ask"),
                            None => "none".into(),
                        },
                    );
                    row(
                        "Why",
                        match (&s.verdict, pixel) {
                            (Verdict::Supported, Some(p)) => p.why.clone(),
                            (Verdict::Supported, None) => "in the table, with the channel".into(),
                            (Verdict::Unverified(w) | Verdict::Unsupported(w), _) => w.clone(),
                        },
                    );
                });
            if let Some(p) = pixel {
                for n in &p.notes {
                    ui.label(RichText::new(n).weak().small());
                }
            }
            egui::CollapsingHeader::new("Pixel models")
                .id_salt("modem-pixel-table")
                .show(ui, |ui| {
                    egui::ScrollArea::horizontal()
                        .id_salt("modem-pixel-scroll")
                        .show(ui, |ui| {
                            egui::Grid::new("modem-pixel-grid")
                                .striped(true)
                                .num_columns(4)
                                .show(ui, |ui| {
                                    for h in ["Model", "SoC", "Modem", "AT channel"] {
                                        ui.label(RichText::new(h).strong());
                                    }
                                    ui.end_row();
                                    for m in buddy_modem::pixel::MODELS {
                                        let (lvl, _) =
                                            buddy_modem::pixel::level(Some(m.soc), m.modem);
                                        ui.label(format!("{} ({})", m.name, m.codename));
                                        ui.label(m.soc.to_string());
                                        ui.label(m.modem.to_string());
                                        ui.label(match lvl {
                                            buddy_modem::pixel::Level::Confirmed => {
                                                "supported (root)"
                                            }
                                            buddy_modem::pixel::Level::Expected => {
                                                "unverified: when asked (root)"
                                            }
                                            buddy_modem::pixel::Level::NotSupported => {
                                                "not supported"
                                            }
                                        });
                                        ui.end_row();
                                    }
                                });
                        });
                });
        });
}

fn entry(job: u64, command: String, risk: Option<Risk>, source: &str) -> TermEntry {
    TermEntry {
        job,
        at_ms: now_ms(),
        command,
        risk,
        source: source.to_owned(),
        response: None,
        lines: Vec::new(),
        note: false,
        error: false,
        sensitive: false,
        revealed: false,
        parsed: false,
        maskable: false,
    }
}

fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// `HH:MM:SS.mmm` (UTC) of a time in milliseconds since the epoch.
pub fn clock(ms: u128) -> String {
    let day = (ms % 86_400_000) as u64;
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        day / 3_600_000,
        day / 60_000 % 60,
        day / 1000 % 60,
        day % 1000
    )
}

fn stamp() -> String {
    (now_ms() / 1000).to_string()
}

fn vendor_list() -> [buddy_modem::vendor::Vendor; 6] {
    use buddy_modem::vendor::Vendor;
    [
        Vendor::Standard,
        Vendor::Quectel,
        Vendor::Sierra,
        Vendor::Huawei,
        Vendor::MediaTek,
        Vendor::Google,
    ]
}

/// A risk class as a coloured tag.
fn risk_tag(pal: &Palette, r: Risk) -> RichText {
    RichText::new(r.name())
        .small()
        .monospace()
        .color(risk_color(pal, r))
}

/// A risk class's colour (the theme's tokens).
pub fn risk_color(pal: &Palette, r: Risk) -> crate::theme::Colour {
    match r {
        Risk::ReadOnly => pal.ok,
        Risk::Sensitive => pal.cool,
        Risk::Active => pal.warn,
        Risk::Dangerous => pal.bad,
        Risk::Destructive => pal.bad,
        Risk::Unknown => pal.muted,
    }
}

fn signal_text(s: &Signal) -> String {
    let mut v = Vec::new();
    let mut put = |k: &str, x: Option<i32>, u: &str| {
        if let Some(x) = x {
            v.push(format!("{k} {x} {u}"));
        }
    };
    put("RSRP", s.rsrp, "dBm");
    put("RSRQ", s.rsrq, "dB");
    put("SINR", s.sinr, "dB");
    put("RSSI", s.rssi, "dBm");
    put("RSCP", s.rscp, "dBm");
    put("Ec/No", s.ecno, "dB");
    put("SS-RSRP", s.nr_ss_rsrp, "dBm");
    put("SS-RSRQ", s.nr_ss_rsrq, "dB");
    put("SS-SINR", s.nr_ss_sinr, "dB");
    if let Some(l) = s.level {
        v.push(format!("level {l}/4"));
    }
    if v.is_empty() {
        "?".into()
    } else {
        v.join(", ")
    }
}

/// A plotted series: its name, colour, scale and value.
type Series = (
    &'static str,
    crate::theme::Colour,
    (f32, f32),
    fn(&Sample) -> Option<i32>,
);

/// The signal history: power (dBm) and quality (dB) over time, in the
/// theme's colours.
fn signal_plot(ui: &mut Ui, pal: &Palette, h: &VecDeque<Sample>) {
    let w = ui.available_width().clamp(200.0, 900.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, 160.0), egui::Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 3.0, pal.sunken);
    let grid = egui::Stroke::new(1.0, pal.raised);
    for i in 1..4 {
        let y = rect.top() + rect.height() * i as f32 / 4.0;
        p.line_segment(
            [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
            grid,
        );
    }
    if h.len() < 2 {
        p.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "collecting samples…",
            egui::FontId::proportional(12.0),
            pal.muted,
        );
        return;
    }
    let t0 = h.front().map(|s| s.at).unwrap_or_else(Instant::now);
    let span = h
        .back()
        .map(|s| s.at.duration_since(t0).as_secs_f32())
        .unwrap_or(1.0)
        .max(1.0);
    // (dBm on -140..-40, dB on -25..+35: each series on its own scale)
    let series: [Series; 4] = [
        // (what the phone reports: its colour and the inks - never the
        // accent, which is you, nor a status colour, which is a state)
        ("RSRP dBm", pal.cool, (-140.0, -40.0), |s| s.rsrp),
        ("RSSI dBm", pal.ink_2, (-120.0, -20.0), |s| s.rssi),
        ("RSRQ dB", pal.muted, (-25.0, 0.0), |s| s.rsrq),
        ("SINR dB", pal.rule_strong, (-10.0, 35.0), |s| s.sinr),
    ];
    let mut legend = Vec::new();
    for (name, color, (lo, hi), get) in series {
        let pts: Vec<egui::Pos2> = h
            .iter()
            .filter_map(|s| {
                let v = get(s)? as f32;
                let x = rect.left() + rect.width() * s.at.duration_since(t0).as_secs_f32() / span;
                let y = rect.bottom() - rect.height() * ((v - lo) / (hi - lo)).clamp(0.0, 1.0);
                Some(egui::pos2(x, y))
            })
            .collect();
        if pts.len() >= 2 {
            p.add(egui::Shape::line(pts, egui::Stroke::new(1.5, color)));
        }
        if let Some(v) = h.iter().rev().find_map(get) {
            legend.push((format!("{name} {v} ({lo:.0}..{hi:.0})"), color));
        }
    }
    ui.horizontal_wrapped(|ui| {
        for (t, c) in legend {
            ui.colored_label(c, t);
        }
        ui.label(RichText::new(format!("last {:.0} s", span)).weak());
    });
}
