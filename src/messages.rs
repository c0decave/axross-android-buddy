//! The Messages tab's worker: one supervisor per phone (one reconnect loop,
//! axross review M1:H4). It owns the phone's outbox, connects to the
//! companion, follows its events (sms.* by client_ref; new messages), sends
//! through the outbox rules (buddy-messages) and asks the phone about open
//! sends every two seconds. The GUI sends commands and gets snapshots.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use buddy_adb::Cancel;
use buddy_companion::setup::{self, SetupError, Trust};
use buddy_companion::{Session, Token};
use buddy_device::Device;
use buddy_messages::send::NOT_FOUND_GAP_MS;
use buddy_messages::{
    Contact, Entry, Lease, Message, Outbox, Phase, State, Thread, apply_event, queue, resolve,
    send_leased,
};
use crossbeam_channel::{Receiver, Sender, bounded};
use serde_json::{Value, json};

use crate::jobs::{DeviceKey, Event, Jobs};

#[derive(Clone, Debug, PartialEq)]
pub enum MsgCmd {
    Threads,
    Messages(u64),
    Contacts,
    /// A new send (asked already: the GUI's one confirmation).
    Send {
        recipients: Vec<String>,
        text: String,
    },
    /// A send proven not sent, again with its client_ref (asked already).
    SendAgain(String),
    Check(String),
    Forget(String),
}

#[derive(Clone, Debug)]
pub enum MsgEvent {
    State {
        connected: bool,
        detail: String,
    },
    Threads(Vec<Thread>),
    Messages(u64, Vec<Message>),
    Contacts(Vec<Contact>),
    Outbox {
        entries: Vec<Entry>,
        corrupt: Vec<String>,
    },
    /// The send is on disk: the compose box may be cleared.
    Queued {
        recipients: Vec<String>,
        text: String,
    },
    Done(String, Result<String, String>),
}

pub struct MsgHandle {
    pub cmds: Sender<MsgCmd>,
    pub cancel: Cancel,
}

impl MsgHandle {
    pub fn send(&self, c: MsgCmd) -> bool {
        self.cmds.try_send(c).is_ok()
    }
}

impl Drop for MsgHandle {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// Where outboxes live: `BUDDY_STATE_DIR`, else the user's data folder.
pub fn outbox_root() -> PathBuf {
    std::env::var_os("BUDDY_STATE_DIR")
        .map(PathBuf::from)
        .or_else(dirs::data_local_dir)
        .unwrap_or_else(std::env::temp_dir)
        .join("axross-android-buddy")
        .join("outbox")
}

pub fn start(jobs: &Jobs, key: DeviceKey, dev: Device, trust: Trust) -> MsgHandle {
    let (tx, rx) = bounded(256);
    let cancel = Cancel::new();
    let c2 = cancel.clone();
    jobs.spawn("messages", move |jobs| {
        let mut w = Worker {
            jobs: jobs.clone(),
            key,
            dev,
            trust,
            cancel: c2,
            cmds: rx,
            session: None,
            outbox: None,
            entries: Vec::new(),
            leases: Vec::new(),
            early: Vec::new(),
            open_thread: None,
            last_check: Instant::now(),
            changed_at: None,
        };
        w.run();
    });
    MsgHandle { cmds: tx, cancel }
}

struct Worker {
    jobs: Jobs,
    key: DeviceKey,
    dev: Device,
    trust: Trust,
    cancel: Cancel,
    cmds: Receiver<MsgCmd>,
    session: Option<Session>,
    outbox: Option<Outbox>,
    entries: Vec<Entry>,
    /// Leases of sends queued here and not handed over yet.
    #[allow(dead_code)]
    leases: Vec<(String, Lease)>,
    /// sms.* events for refs not known yet (kept a minute).
    early: Vec<(Instant, String, Value)>,
    open_thread: Option<u64>,
    last_check: Instant,
    changed_at: Option<Instant>,
}

impl Worker {
    fn emit(&self, ev: MsgEvent) {
        self.jobs.send(
            Event::Messages {
                key: self.key.clone(),
                ev,
            },
            Some(&self.cancel),
        );
    }

    fn snapshot(&self, corrupt: Vec<String>) {
        self.emit(MsgEvent::Outbox {
            entries: self.entries.clone(),
            corrupt,
        });
    }

    fn run(&mut self) {
        match Outbox::open(&outbox_root(), &format!("phone:{}", self.key.serial)) {
            Ok(ob) => {
                let (entries, corrupt) = ob.load().unwrap_or_default();
                self.entries = entries;
                self.outbox = Some(ob);
                self.snapshot(corrupt);
            }
            Err(e) => self.emit(MsgEvent::State {
                connected: false,
                detail: format!("the outbox cannot be opened: {e}"),
            }),
        }
        let mut backoff = Duration::from_millis(500);
        while !self.cancel.is_cancelled() {
            match self.connect() {
                Ok(s) => {
                    backoff = Duration::from_millis(500);
                    let _ = s.call(
                        "subscribe",
                        json!({"events": ["message.received", "messages.changed"]}),
                        Duration::from_secs(10),
                    );
                    self.session = Some(s);
                    self.emit(MsgEvent::State {
                        connected: true,
                        detail: String::new(),
                    });
                    self.load_threads();
                    self.serve();
                    let why = self.session.take().map(|s| s.reason()).unwrap_or_default();
                    if self.cancel.is_cancelled() {
                        return;
                    }
                    self.emit(MsgEvent::State {
                        connected: false,
                        detail: format!("connecting again ({why})"),
                    });
                }
                Err(SetupError::Companion(buddy_companion::Error::Impostor)) => {
                    self.emit(MsgEvent::State {
                        connected: false,
                        detail: buddy_companion::Error::Impostor.to_string(),
                    });
                    return;
                }
                Err(e) => self.emit(MsgEvent::State {
                    connected: false,
                    detail: e.to_string(),
                }),
            }
            let until = Instant::now() + backoff;
            while Instant::now() < until && !self.cancel.is_cancelled() {
                self.offline_cmds();
            }
            backoff = (backoff * 2).min(Duration::from_secs(15));
        }
    }

    fn connect(&self) -> Result<Session, SetupError> {
        let inst = setup::find(&self.dev, self.trust)?;
        let token = Token::generate();
        setup::start(&self.dev, &inst, &token)?;
        setup::connect(
            &self.dev,
            &inst,
            &token,
            env!("CARGO_PKG_VERSION"),
            Duration::from_secs(8),
        )
    }

    /// Commands while not connected: only the outbox's own.
    fn offline_cmds(&mut self) {
        if let Ok(c) = self.cmds.recv_timeout(Duration::from_millis(100)) {
            match c {
                MsgCmd::Forget(r) => self.forget(&r),
                MsgCmd::Send { .. } | MsgCmd::SendAgain(_) => self.emit(MsgEvent::Done(
                    "Send".into(),
                    Err("not connected to the companion: nothing was sent".into()),
                )),
                _ => {}
            }
        }
    }

    fn serve(&mut self) {
        while !self.cancel.is_cancelled() {
            if !self.session.as_ref().is_some_and(Session::is_open) {
                return;
            }
            if let Ok(c) = self.cmds.recv_timeout(Duration::from_millis(100)) {
                self.cmd(c);
            }
            self.events();
            if self.last_check.elapsed() > Duration::from_secs(2) {
                self.last_check = Instant::now();
                self.check_open(NOT_FOUND_GAP_MS);
            }
            if let Some(t) = self.changed_at
                && t.elapsed() > Duration::from_millis(800)
            {
                // (bursts of new messages: one reload a second at most)
                self.changed_at = None;
                self.load_threads();
                if let Some(t) = self.open_thread {
                    self.load_messages(t);
                }
            }
        }
    }

    fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        self.session
            .as_ref()
            .ok_or("not connected")?
            .call(method, params, Duration::from_secs(30))
            .map_err(|e| e.to_string())
    }

    fn load_threads(&mut self) {
        match self.call("threads.list", json!({"limit": 500})) {
            Ok(v) => {
                let t = v
                    .get("threads")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Thread::parse).collect())
                    .unwrap_or_default();
                self.emit(MsgEvent::Threads(t));
            }
            Err(e) => self.emit(MsgEvent::Done("Threads".into(), Err(e))),
        }
    }

    fn load_messages(&mut self, thread: u64) {
        self.open_thread = Some(thread);
        match self.call("messages.list", json!({"thread_id": thread, "limit": 500})) {
            Ok(v) => {
                let mut m: Vec<Message> = v
                    .get("messages")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Message::parse).collect())
                    .unwrap_or_default();
                // (oldest first, as a conversation reads)
                m.reverse();
                self.emit(MsgEvent::Messages(thread, m));
            }
            Err(e) => self.emit(MsgEvent::Done("Messages".into(), Err(e))),
        }
    }

    fn cmd(&mut self, c: MsgCmd) {
        match c {
            MsgCmd::Threads => self.load_threads(),
            MsgCmd::Messages(t) => self.load_messages(t),
            MsgCmd::Contacts => match self.call("contacts.list", json!({"limit": 1000})) {
                Ok(v) => {
                    let c = v
                        .get("contacts")
                        .and_then(Value::as_array)
                        .map(|a| a.iter().filter_map(Contact::parse).collect())
                        .unwrap_or_default();
                    self.emit(MsgEvent::Contacts(c));
                }
                Err(e) => self.emit(MsgEvent::Done("Contacts".into(), Err(e))),
            },
            MsgCmd::Send { recipients, text } => self.send_new(recipients, text),
            MsgCmd::SendAgain(r) => self.send_again(&r),
            MsgCmd::Check(r) => {
                if let Some(i) = self.entries.iter().position(|e| e.client_ref == r) {
                    self.resolve_at(i, NOT_FOUND_GAP_MS);
                }
            }
            MsgCmd::Forget(r) => self.forget(&r),
        }
    }

    fn send_new(&mut self, recipients: Vec<String>, text: String) {
        let (Some(ob), Some(s)) = (&self.outbox, &self.session) else {
            return;
        };
        let (store, floor) = s
            .hello
            .sends
            .as_ref()
            .map(|x| (x.store.clone(), x.next_id))
            .unwrap_or_default();
        let mut e = Entry::new(recipients.clone(), text.clone(), -1, store, floor);
        // on disk (and leased) before the compose box is cleared
        let lease = match queue(ob, &e) {
            Ok(l) => l,
            Err(err) => {
                self.emit(MsgEvent::Done(
                    "Send".into(),
                    Err(format!("not written to disk, nothing was sent: {err}")),
                ));
                return;
            }
        };
        self.entries.push(e.clone());
        self.snapshot(Vec::new());
        self.emit(MsgEvent::Queued { recipients, text });
        let r = send_leased(s, ob, &mut e, lease);
        self.store(e);
        self.report(r);
        // events that came before the answer
        self.events();
    }

    fn send_again(&mut self, r: &str) {
        let Some(i) = self.entries.iter().position(|e| e.client_ref == r) else {
            return;
        };
        if self.entries[i].summary() != buddy_messages::Summary::NotSent {
            // (only a send proven not sent is sent again; "?" never)
            self.emit(MsgEvent::Done(
                "Send again".into(),
                Err("it may have been sent: it is not sent again".into()),
            ));
            return;
        }
        let (Some(ob), Some(s)) = (&self.outbox, &self.session) else {
            return;
        };
        let mut e = self.entries[i].clone();
        e.phase = Phase::Queued;
        e.set_all(State::Queued);
        e.note.clear();
        let lease = match queue(ob, &e) {
            Ok(l) => l,
            Err(err) => {
                self.emit(MsgEvent::Done("Send again".into(), Err(err.to_string())));
                return;
            }
        };
        let r = send_leased(s, ob, &mut e, lease);
        self.store(e);
        self.report(r);
    }

    fn report(&self, r: buddy_messages::SendResult) {
        use buddy_messages::SendResult as R;
        let text = match r {
            R::Sent {
                duplicate: true, ..
            } => Ok("it had been sent before (not sent twice)".into()),
            R::Sent { .. } => Ok("accepted by the phone".into()),
            R::NotSent(why) => Err(format!("not sent: {why}")),
            R::NotWritten(why) => Err(format!("not sent (not written to disk): {why}")),
            R::Uncertain(why) => Err(format!("? may have been sent - the phone is asked ({why})")),
            R::Busy => Err("another window sends it".into()),
        };
        self.emit(MsgEvent::Done("Send".into(), text));
    }

    fn store(&mut self, e: Entry) {
        match self
            .entries
            .iter_mut()
            .find(|x| x.client_ref == e.client_ref)
        {
            Some(x) => *x = e,
            None => self.entries.push(e),
        }
        self.snapshot(Vec::new());
    }

    fn forget(&mut self, r: &str) {
        if let Some(ob) = &self.outbox {
            let _ = ob.forget(r);
        }
        self.entries.retain(|e| e.client_ref != r);
        self.leases.retain(|(x, _)| x != r);
        self.snapshot(Vec::new());
    }

    fn resolve_at(&mut self, i: usize, gap: u64) {
        let (Some(ob), Some(s)) = (&self.outbox, &self.session) else {
            return;
        };
        let mut e = self.entries[i].clone();
        if resolve(s, ob, &mut e, gap) {
            self.entries[i] = e;
            self.snapshot(Vec::new());
        }
    }

    fn check_open(&mut self, gap: u64) {
        for i in 0..self.entries.len() {
            if !self.entries[i].is_final() {
                self.resolve_at(i, gap);
            }
        }
    }

    /// The session's events: sms.* by client_ref (early ones kept a minute),
    /// new messages coalesced.
    fn events(&mut self) {
        let Some(s) = &self.session else { return };
        let evs: Vec<_> = s.events().try_iter().collect();
        let mut changed = false;
        for ev in evs {
            match ev.name.as_str() {
                "sms.sent" | "sms.failed" | "sms.delivered" => {
                    self.early.push((Instant::now(), ev.name, ev.data))
                }
                "message.received" | "messages.changed" => {
                    self.changed_at = self.changed_at.or(Some(Instant::now()))
                }
                _ => {}
            }
        }
        let early = std::mem::take(&mut self.early);
        for (t, name, data) in early {
            let mut used = false;
            for e in &mut self.entries {
                if apply_event(e, &name, &data) {
                    used = true;
                    changed = true;
                    if let Some(ob) = &self.outbox {
                        let _ = ob.put(e);
                    }
                }
            }
            if !used && t.elapsed() < Duration::from_secs(60) {
                self.early.push((t, name, data));
            }
        }
        if changed {
            self.snapshot(Vec::new());
        }
    }
}
