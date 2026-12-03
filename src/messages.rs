//! The Messages tab's worker: one supervisor per phone (one reconnect loop,
//! axross review M1:H4). It owns the phone's outbox, connects to the
//! companion, follows its events (sms.* by client_ref; new messages), sends
//! through the outbox rules (buddy-messages) and asks the phone about open
//! sends every two seconds. The GUI sends commands and gets snapshots.
//!
//! The outbox is the phone's: its folder is keyed by the serial and the
//! phone's android_id (twins with one serial never share it; buddy review
//! 1, H3), and only one process serves it at a time (`owner.lock`; another
//! window gets a view only). What this worker holds in memory is only for
//! showing: every decision is taken on the copy on disk under the send's
//! lease (H2), and the view is read from disk again on each check. No
//! sending while the serial is a placeholder or another device has it.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use buddy_adb::Cancel;
use buddy_companion::setup::{self, SetupError, Trust};
use buddy_companion::{Session, Token};
use buddy_device::Device;
use buddy_messages::{
    Claim, Contact, Entry, Message, Outbox, Stored, Thread, apply_event_stored, cancel_queued,
    queue, resolve, send_again, send_leased,
};
use crossbeam_channel::{Receiver, Sender, bounded};
use serde_json::{Value, json};

use crate::jobs::{DeviceKey, Event, Jobs};

#[derive(Clone, Debug, PartialEq)]
pub enum MsgCmd {
    Threads,
    Messages(u64),
    Contacts,
    /// A new send (asked already: the GUI's one confirmation). Its
    /// client_ref was made when the question opened: the same yes sent
    /// twice is one send.
    Send {
        client_ref: String,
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
    /// The companion is missing or older than needed (why), or fine (None).
    Companion(Option<String>),
    Threads(Vec<Thread>),
    Messages(u64, Vec<Message>),
    Contacts(Vec<Contact>),
    Outbox {
        entries: Vec<Entry>,
        corrupt: Vec<String>,
    },
    /// The send is on disk: the compose box may be cleared.
    Queued {
        client_ref: String,
        recipients: Vec<String>,
        text: String,
    },
    /// A Send command is finished with (whatever came of it).
    SendEnded(String),
    /// Where this phone's outbox is (its folder: serial and android_id).
    OutboxAt(PathBuf),
    /// The installed companion is not a release: its SHA-256 (the user may
    /// accept it for this phone and run).
    Untrusted(String),
    /// The companion lacks a runtime permission (its short name, as
    /// `READ_SMS`), and its package: the pane says how to grant it, and
    /// offers to over ADB (the user's U2).
    Permission {
        package: String,
        permission: String,
    },
    Done(String, Result<String, String>),
}

/// The longest text the companion sends, in UTF-16 units (its
/// TextRules: Java's String length).
pub const MAX_TEXT_UNITS: usize = 5000;

/// The permissions the companion may be granted from here (the pane's
/// button): nothing else, whatever the companion names.
pub const GRANTABLE: &[&str] = &[
    "READ_SMS",
    "SEND_SMS",
    "RECEIVE_SMS",
    "READ_CONTACTS",
    "READ_PHONE_STATE",
    "POST_NOTIFICATIONS",
];

/// What a permission the companion lacks means, and how it is granted on
/// the phone (the user's U2: "permission_denied" said nothing).
pub fn permission_text(permission: &str) -> String {
    let (what, group) = match permission {
        "READ_SMS" => ("read the SMS", "SMS"),
        "SEND_SMS" => ("send SMS", "SMS"),
        "RECEIVE_SMS" => ("see new SMS", "SMS"),
        "READ_CONTACTS" => ("show contact names", "Contacts"),
        "READ_PHONE_STATE" => ("tell the SIMs apart", "Phone"),
        "POST_NOTIFICATIONS" => ("show its notification", "Notifications"),
        _ => ("do this", "the one named"),
    };
    let restricted = matches!(permission, "READ_SMS" | "SEND_SMS" | "RECEIVE_SMS");
    format!(
        "The companion may not {what}: Android's {permission} permission is not granted. On the phone: Settings → Apps → axross companion → Permissions → {group} → Allow{}. Or grant it from here over ADB (the button).",
        if restricted {
            " (on Android 13 and later, when the companion was installed from a browser or file manager: first App info → the three-dot menu → \"Allow restricted settings\")"
        } else {
            ""
        }
    )
}

pub struct MsgHandle {
    /// Its events carry this ([`crate::jobs::worker_id`]).
    pub id: u64,
    pub cmds: Sender<MsgCmd>,
    pub cancel: Cancel,
}

impl MsgHandle {
    /// False when the worker can't take it now (its queue is full, or it
    /// ended): the caller says so, never drops it silently.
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
        .unwrap_or_else(crate::settings::fallback_dir)
        .join("axross-android-buddy")
        .join("outbox")
}

pub fn start(jobs: &Jobs, key: DeviceKey, dev: Device, trust: Trust) -> MsgHandle {
    let (tx, rx) = bounded(256);
    let cancel = Cancel::new();
    let c2 = cancel.clone();
    let id = crate::jobs::worker_id();
    jobs.spawn("messages", move |jobs| {
        let mut w = Worker {
            id,
            jobs: jobs.clone(),
            key,
            dev,
            trust,
            cancel: c2,
            cmds: rx,
            session: None,
            outbox: None,
            claim: None,
            no_send: None,
            entries: Vec::new(),
            early: Vec::new(),
            open_thread: None,
            last_check: Instant::now(),
            changed_at: None,
            package: None,
        };
        w.run();
    });
    MsgHandle {
        id,
        cmds: tx,
        cancel,
    }
}

struct Worker {
    id: u64,
    jobs: Jobs,
    key: DeviceKey,
    dev: Device,
    trust: Trust,
    cancel: Cancel,
    cmds: Receiver<MsgCmd>,
    session: Option<Session>,
    outbox: Option<Outbox>,
    /// Held while this worker serves the outbox (None: a view only).
    claim: Option<Claim>,
    /// Why sending is off for this phone (placeholder or shared serial).
    no_send: Option<String>,
    /// As on disk when last read (for showing only).
    entries: Vec<Entry>,
    /// sms.* events for refs not known yet (kept a minute).
    early: Vec<(Instant, String, Value)>,
    open_thread: Option<u64>,
    last_check: Instant,
    changed_at: Option<Instant>,
    /// The companion's package as found (debug builds have another).
    package: Option<String>,
}

// gui-worker: the messages worker's own thread (start() spawns it)
impl Worker {
    fn emit(&self, ev: MsgEvent) {
        self.jobs.send(
            Event::Messages {
                key: self.key.clone(),
                worker: self.id,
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

    /// The outbox key: the phone's hardware serial and android_id (hashed
    /// into the folder's name by [`Outbox::open`]; never on disk as such),
    /// never the adb serial, which over Wi-Fi is an address (chaos BUG-13).
    /// Second, the older key (adb serial and android_id), to take an
    /// outbox kept under it over.
    fn outbox_key(&self) -> Result<(String, String), String> {
        let id = self
            .dev
            .text(
                &buddy_device::Cmd::new("settings")
                    .lit("get")
                    .lit("secure")
                    .lit("android_id"),
            )
            .map_err(|e| format!("the phone's identity can't be read: {e}"))?;
        let id = id.trim();
        if id.is_empty() || id == "null" || !id.bytes().all(|c| c.is_ascii_alphanumeric()) {
            return Err("the phone's identity (android_id) can't be read".into());
        }
        let serialno = self
            .dev
            .text(&buddy_device::Cmd::new("getprop").lit("ro.serialno"))
            .map_err(|e| format!("the phone's identity can't be read: {e}"))?;
        let serialno: String = serialno
            .trim()
            .chars()
            .filter(|c| c.is_ascii_graphic())
            .take(64)
            .collect();
        Ok((
            buddy_messages::outbox::phone_key(&serialno, id),
            format!("phone:{}:android_id:{id}", self.key.serial),
        ))
    }

    /// Why this phone must not send now, if it must not: a placeholder
    /// serial, or another device with the same one (a send could be
    /// mixed up with the other phone's).
    fn send_blocked(&self) -> Option<String> {
        if let Some(why) = &self.no_send {
            return Some(why.clone());
        }
        // (a list that can't be read blocks: review 2, N-L4)
        let list = match self
            .dev
            .adb
            .devices(&buddy_adb::Ctl::timeout(Duration::from_secs(5)))
        {
            Ok(l) => l,
            Err(e) => return Some(format!("the device list can't be read ({e})")),
        };
        let n = list.iter().filter(|e| e.serial == self.key.serial).count();
        (n > 1).then(|| {
            "another device has the same serial: sending is off while both are attached".into()
        })
    }

    fn open_outbox(&mut self) {
        if buddy_adb::devices::placeholder_serial(&self.key.serial) {
            self.no_send = Some(
                "this phone reports a placeholder serial: sending is off (it can't be told apart)"
                    .into(),
            );
        }
        let root = outbox_root();
        let ob = match self.outbox_key().and_then(|(k, legacy)| {
            let ob = Outbox::open(&root, &k).map_err(|e| e.to_string())?;
            // the outbox under the older key (this adb serial): taken over
            if let Some(old) = Outbox::existing(&root, &legacy)
                && let Ok(Some(_c)) = old.claim()
            {
                let _ = ob.adopt(&old, &|_| true);
            }
            Ok(ob)
        }) {
            Ok(ob) => ob,
            Err(e) => {
                self.emit(MsgEvent::State {
                    connected: false,
                    detail: format!("the outbox cannot be opened: {e}; nothing can be sent"),
                });
                return;
            }
        };
        self.emit(MsgEvent::OutboxAt(ob.dir.clone()));
        self.claim = ob.claim().ok().flatten();
        if let Some(c) = &self.claim {
            let _ = ob.tidy(c);
        }
        self.outbox = Some(ob);
        self.reload();
    }

    /// The view, read from disk again.
    fn reload(&mut self) {
        if let Some(ob) = &self.outbox
            && let Ok((entries, corrupt)) = ob.load()
        {
            let changed = entries != self.entries || !corrupt.is_empty();
            self.entries = entries;
            if changed {
                self.snapshot(corrupt);
            }
        }
    }

    /// Why this worker must not change the outbox, if it must not.
    fn view_only(&self) -> Option<&'static str> {
        if self.outbox.is_none() {
            Some("the outbox is not open: nothing can be sent")
        } else if self.claim.is_none() {
            Some("another window of this program serves this phone's messages: sending is off here")
        } else {
            None
        }
    }

    fn run(&mut self) {
        self.open_outbox();
        // (reset only after a healthy stretch: chaos BUG-09)
        let mut backoff = crate::backoff::Backoff::new();
        while !self.cancel.is_cancelled() {
            match self.connect() {
                Ok(s) => {
                    log::info!("messages: connected to the companion");
                    backoff.up();
                    let _ = s.call(
                        "subscribe",
                        json!({"events": ["message.received", "messages.changed"]}),
                        Duration::from_secs(10),
                    );
                    self.session = Some(s);
                    self.emit(MsgEvent::State {
                        connected: true,
                        detail: self
                            .view_only()
                            .map(str::to_owned)
                            .or_else(|| self.no_send.clone())
                            .unwrap_or_default(),
                    });
                    self.load_threads();
                    self.adopt_by_store();
                    self.recheck_not_sent();
                    self.serve();
                    let why = self.session.take().map(|s| s.reason()).unwrap_or_default();
                    if self.cancel.is_cancelled() {
                        return;
                    }
                    log::info!("messages: the companion session closed: {why}");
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
                Err(SetupError::NotTrusted { sha256 }) => {
                    self.emit(MsgEvent::Untrusted(sha256));
                    self.emit(MsgEvent::State {
                        connected: false,
                        detail: "the companion on the phone is not a known release".into(),
                    });
                    // (nothing changes on its own: wait for the user)
                    return;
                }
                Err(e) => {
                    log::info!("messages: no companion session: {e}");
                    if e == SetupError::NotInstalled {
                        self.emit(MsgEvent::Companion(Some(
                            "The companion app is not installed".into(),
                        )));
                    }
                    self.emit(MsgEvent::State {
                        connected: false,
                        detail: e.to_string(),
                    })
                }
            }
            let pause = backoff.down();
            log::debug!("messages: connecting again in {pause:.1?}");
            let until = Instant::now() + pause;
            while Instant::now() < until && !self.cancel.is_cancelled() {
                self.offline_cmds();
            }
        }
    }

    fn connect(&mut self) -> Result<Session, SetupError> {
        let inst = setup::find(&self.dev, self.trust)?;
        self.package = Some(inst.package.clone());
        self.emit(MsgEvent::Companion(crate::link::older(&inst)));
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
                MsgCmd::Send { client_ref, .. } => {
                    self.emit(MsgEvent::Done(
                        "Send".into(),
                        Err("not connected to the companion: nothing was sent".into()),
                    ));
                    self.emit(MsgEvent::SendEnded(client_ref));
                }
                MsgCmd::SendAgain(_) => self.emit(MsgEvent::Done(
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
                self.check_open();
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
        let r = self.session.as_ref().ok_or("not connected")?.call(
            method,
            params,
            Duration::from_secs(30),
        );
        match r {
            Ok(v) => Ok(v),
            // a permission the companion lacks: which, and how to grant it
            // (the user's U2: "the companion answered permission_denied")
            Err(buddy_companion::Error::Remote { code, data, .. })
                if code == "permission_denied" =>
            {
                let permission = data
                    .get("permission")
                    .and_then(Value::as_str)
                    .map(|p| p.trim_start_matches("android.permission."))
                    .filter(|p| {
                        p.len() <= 64 && p.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')
                    })
                    .unwrap_or("")
                    .to_owned();
                if let Some(package) = self.package.clone()
                    && GRANTABLE.contains(&permission.as_str())
                {
                    self.emit(MsgEvent::Permission {
                        package,
                        permission: permission.clone(),
                    });
                }
                Err(if permission.is_empty() {
                    "the companion lacks a permission it needs (it did not say which)".into()
                } else {
                    permission_text(&permission)
                })
            }
            Err(e) => Err(e.to_string()),
        }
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
            MsgCmd::Send {
                client_ref,
                recipients,
                text,
            } => {
                self.send_new(&client_ref, recipients, text);
                self.emit(MsgEvent::SendEnded(client_ref));
            }
            MsgCmd::SendAgain(r) => self.send_again(&r),
            MsgCmd::Check(r) => self.resolve_ref(&r),
            MsgCmd::Forget(r) => self.forget(&r),
        }
    }

    /// Refuses a send for the reason, if there is one.
    fn refuse_send(&self, what: &str) -> bool {
        let why = self
            .view_only()
            .map(str::to_owned)
            .or_else(|| self.send_blocked());
        match why {
            Some(w) => {
                self.emit(MsgEvent::Done(what.into(), Err(format!("not sent: {w}"))));
                true
            }
            None => false,
        }
    }

    fn send_new(&mut self, client_ref: &str, recipients: Vec<String>, text: String) {
        if self.refuse_send("Send") {
            return;
        }
        let (Some(ob), Some(s)) = (&self.outbox, &self.session) else {
            return;
        };
        let (store, floor) = s
            .hello
            .sends
            .as_ref()
            .map(|x| (x.store.clone(), x.next_id))
            .unwrap_or_default();
        if !buddy_messages::outbox::valid_ref(client_ref) {
            return;
        }
        let mut e = Entry::with_ref(
            client_ref.to_owned(),
            recipients.clone(),
            text.clone(),
            -1,
            store,
            floor,
        );
        // on disk (and leased) before the compose box is cleared; the same
        // client_ref twice (the same yes again) is refused here
        let lease = match queue(ob, &e) {
            Ok(l) => l,
            Err(err) => {
                self.emit(MsgEvent::Done(
                    "Send".into(),
                    Err(format!("not sent now: {err}")),
                ));
                return;
            }
        };
        self.emit(MsgEvent::Queued {
            client_ref: client_ref.to_owned(),
            recipients,
            text,
        });
        if self.cancel.is_cancelled() {
            // (the tab closes between the question and the hand-over)
            cancel_queued(ob, &mut e, lease, "stopped before sending it");
            self.reload();
            return;
        }
        let r = send_leased(s, ob, &mut e, lease);
        self.reload();
        self.report(r);
        // events that came before the answer
        self.events();
    }

    fn send_again(&mut self, r: &str) {
        if self.refuse_send("Send again") {
            return;
        }
        let (Some(ob), Some(s)) = (&self.outbox, &self.session) else {
            return;
        };
        // (decided on the copy on disk, under the send's lease)
        let (res, _) = send_again(s, ob, r);
        self.reload();
        self.report(res);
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
            R::Refused(why) => Err(format!("not sent now: {why}")),
        };
        self.emit(MsgEvent::Done("Send".into(), text));
    }

    /// Forgets a send: only by the outbox's owner, under the send's lease
    /// (review 2, N-L3); refused (and said) otherwise.
    fn forget(&mut self, r: &str) {
        if let Some(why) = self.view_only() {
            self.emit(MsgEvent::Done(
                "Forget".into(),
                Err(format!("not forgotten: {why}")),
            ));
            return;
        }
        let Some(ob) = &self.outbox else { return };
        match ob.forget(r) {
            Ok(()) => {
                self.entries.retain(|e| e.client_ref != r);
                self.snapshot(Vec::new());
            }
            Err(e) => self.emit(MsgEvent::Done(
                "Forget".into(),
                Err(format!("not forgotten: {e}")),
            )),
        }
    }

    fn resolve_ref(&mut self, r: &str) {
        if self.view_only().is_some() {
            return;
        }
        let (Some(ob), Some(s)) = (&self.outbox, &self.session) else {
            return;
        };
        let Some(mut e) = self.entries.iter().find(|e| e.client_ref == r).cloned() else {
            return;
        };
        if resolve(s, ob, &mut e)
            && let Some(x) = self.entries.iter_mut().find(|x| x.client_ref == r)
        {
            *x = e;
            self.snapshot(Vec::new());
        }
    }

    /// Sends of this phone's companion send store kept in another outbox
    /// (made under an earlier adb serial before the key was the phone's
    /// own: chaos BUG-13) are taken over - from outboxes no other worker
    /// serves.
    fn adopt_by_store(&mut self) {
        let (Some(ob), Some(s), Some(_)) = (&self.outbox, &self.session, &self.claim) else {
            return;
        };
        let Some(store) = s.hello.sends.as_ref().map(|x| x.store.clone()) else {
            return;
        };
        let mut moved = 0;
        for other in Outbox::all(&outbox_root()) {
            if other.dir == ob.dir {
                continue;
            }
            if let Ok(Some(_c)) = other.claim() {
                moved += ob.adopt(&other, &|e| e.store == store).unwrap_or(0);
            }
        }
        if moved > 0 {
            self.reload();
        }
    }

    /// Sends proven never accepted, asked about once more on a new
    /// connection (chaos BUG-08): the outbox converges to what the phone
    /// says.
    fn recheck_not_sent(&mut self) {
        if self.view_only().is_some() {
            return;
        }
        self.reload();
        let refs: Vec<String> = self
            .entries
            .iter()
            .filter(|e| e.note == buddy_messages::send::NEVER_ACCEPTED)
            .map(|e| e.client_ref.clone())
            .collect();
        for r in refs {
            if self.cancel.is_cancelled() {
                return;
            }
            let (Some(ob), Some(s)) = (&self.outbox, &self.session) else {
                return;
            };
            let Some(mut e) = self.entries.iter().find(|e| e.client_ref == r).cloned() else {
                continue;
            };
            if buddy_messages::recheck_not_sent(s, ob, &mut e)
                && let Some(x) = self.entries.iter_mut().find(|x| x.client_ref == r)
            {
                *x = e;
                self.snapshot(Vec::new());
            }
        }
    }

    /// Reads the outbox again and asks the phone about every open send of
    /// this phone; commands that came meanwhile are served between them.
    fn check_open(&mut self) {
        // the outbox's owner gone (another window closed, a predecessor's
        // call ended): this worker serves it from now on (review 2, N-L4)
        if self.claim.is_none()
            && let Some(ob) = &self.outbox
            && let Ok(Some(c)) = ob.claim()
        {
            self.claim = Some(c);
            self.emit(MsgEvent::State {
                connected: self.session.as_ref().is_some_and(Session::is_open),
                detail: self.no_send.clone().unwrap_or_default(),
            });
        }
        self.reload();
        let open: Vec<String> = self
            .entries
            .iter()
            .filter(|e| !e.is_final())
            .filter(|e| {
                self.session
                    .as_ref()
                    .is_some_and(|s| buddy_messages::same_phone(s, e))
            })
            .map(|e| e.client_ref.clone())
            .collect();
        for r in open {
            if self.cancel.is_cancelled() {
                return;
            }
            self.resolve_ref(&r);
            while let Ok(c) = self.cmds.try_recv() {
                self.cmd(c);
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
        let writable = self.view_only().is_none();
        for (t, name, data) in early {
            let Some(r) = data
                .get("client_ref")
                .and_then(Value::as_str)
                .map(str::to_owned)
            else {
                continue;
            };
            // written under the send's lease, on the copy on disk
            let res = match (&self.outbox, writable) {
                (Some(ob), true) => apply_event_stored(ob, &r, &name, &data),
                _ => Stored::Nothing,
            };
            let young = t.elapsed() < Duration::from_secs(60);
            match res {
                Stored::Changed(e) => {
                    changed = true;
                    match self.entries.iter_mut().find(|x| x.client_ref == r) {
                        Some(x) => *x = *e,
                        None => self.entries.push(*e),
                    }
                }
                // busy elsewhere: kept a minute
                Stored::Busy if young => self.early.push((t, name, data)),
                // not known yet (another window queued it): kept a minute
                Stored::Nothing if young && !self.entries.iter().any(|x| x.client_ref == r) => {
                    self.early.push((t, name, data))
                }
                _ => {}
            }
        }
        if changed {
            self.snapshot(Vec::new());
        }
    }
}
