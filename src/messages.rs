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
use buddy_messages::bugle::Bugle;
use buddy_messages::chats::ChatMessage;
use buddy_messages::stats::PhoneStats;
use buddy_messages::{
    Claim, Contact, Entry, Message, Outbox, Stored, Thread, apply_event_stored, cancel_queued,
    queue, resolve, send_again, send_leased,
};
use crossbeam_channel::{Receiver, Sender, bounded};
use serde_json::{Value, json};
use std::sync::Arc;

use crate::jobs::{DeviceKey, Event, Jobs};

mod cached;
pub use cached::CacheView;

#[derive(Clone, Debug, PartialEq)]
pub enum MsgCmd {
    /// The conversations, read again (page by page).
    Threads,
    /// A conversation opened: its newest messages.
    Messages(u64),
    /// Older messages of the open conversation, before the oldest shown.
    Older {
        thread: u64,
        before: Before,
    },
    /// No conversation open any more: nothing to read again for it.
    Close,
    /// The contacts, read again (page by page).
    Contacts,
    /// Everything again - the conversations, the contacts, the open
    /// conversation; while not connected: connect now (the tab's Reload,
    /// and after a permission was granted: buddy review "messages", MR-M1).
    Reload,
    /// A new send (asked already: the GUI's one confirmation). Its
    /// client_ref was made when the question opened: the same yes sent
    /// twice is one send.
    Send {
        client_ref: String,
        recipients: Vec<String>,
        text: String,
        /// The SIM it goes from (its subscription id; -1: the phone's
        /// default) - the compose bar's SIM picker.
        sub_id: i64,
    },
    /// A send proven not sent, again with its client_ref (asked already).
    SendAgain(String),
    Check(String),
    Forget(String),
    /// What the phone has and what can't be read, and why (revision 5's
    /// `messages.stats`: counts only).
    Stats,
    /// The companion's chat copy (revision 5, switch `chat_copy`).
    Chats,
    /// Google Messages' own database through root (asked already: the
    /// tab's question) - src/rcs.rs.
    ReadRcs,
    /// The companion's screen at one of its switches, for the user to tap.
    ShowSwitch(&'static str),
    /// The phone's SIMs (`telephony.info`: their subscription ids and
    /// operators - the compose bar's SIM picker).
    Sims,
    /// An MMS picture as a thumbnail (`mms.thumbnail`, companion 0.3.1);
    /// `full`: by `mms.part_data` when the companion has no thumbnails
    /// (asked by a click: the whole part is fetched).
    Thumb {
        part_id: u64,
        full: bool,
    },
    /// The whole phone searched (`messages.search`, the companion's store).
    SearchPhone(String),
    /// The conversation opened on the phone's screen (`thread.open`,
    /// companion 0.3.1; else over ADB with `am start`).
    OpenThread(u64),
    /// The local cache may be used (None), or not and why (the setting,
    /// privacy mode): docs/CACHE.md.
    CacheMode(Option<String>),
    /// Everything read again from the phone and the cache's copy replaced
    /// (Settings → Local cache → Full re-check).
    FullCheck,
}

/// The largest thumbnail side asked for (points; the bubble's picture).
pub const THUMB_SIDE: u32 = 320;
/// The most results of a whole-phone search.
pub const SEARCH_CAP: usize = 200;

/// A picture decoded on the worker (RGBA), for a texture on the GUI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// A SIM a message can go from (the compose bar's picker).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SimChoice {
    /// The subscription id `sms.send` takes.
    pub sub_id: i64,
    /// The slot (0: SIM 1).
    pub slot: u32,
    /// The operator's name, as the phone says it.
    pub operator: Option<String>,
}

impl SimChoice {
    /// "SIM 1 Northwind".
    pub fn label(&self) -> String {
        match &self.operator {
            Some(o) => format!("SIM {} {o}", self.slot + 1),
            None => format!("SIM {}", self.slot + 1),
        }
    }
}

/// The SIMs of a `telephony.info` answer (at most 4; a sub id and a slot
/// each, the operator's name cleaned).
pub fn sims_of(v: &Value) -> Vec<SimChoice> {
    let Some(list) = v.get("subscriptions").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out: Vec<SimChoice> = Vec::new();
    for s in list.iter().take(8) {
        let (Some(sub_id), Some(slot)) = (
            s.get("sub_id")
                .and_then(Value::as_i64)
                .filter(|x| (0..=i32::MAX as i64).contains(x)),
            s.get("slot_index")
                .and_then(Value::as_i64)
                .filter(|x| (0..16).contains(x)),
        ) else {
            continue;
        };
        let operator = s
            .get("operator_name")
            .and_then(Value::as_str)
            .map(|o| buddy_adb::text::clean_line(o, 32))
            .filter(|o| !o.trim().is_empty());
        if !out.iter().any(|x| x.sub_id == sub_id) {
            out.push(SimChoice {
                sub_id,
                slot: slot as u32,
                operator,
            });
        }
        if out.len() >= 4 {
            break;
        }
    }
    out.sort_by_key(|s| s.slot);
    out
}

#[derive(Clone, Debug)]
pub enum MsgEvent {
    State {
        connected: bool,
        detail: String,
    },
    /// The companion is missing or older than needed (why), or fine (None).
    Companion(Option<String>),
    /// The worker began to read this (the tab says "Loading…").
    Loading(Load),
    /// The conversations read so far (all of them once `done`); `more`:
    /// the phone has more than [`THREADS_CAP`] and the oldest are left out.
    Threads {
        list: Vec<Thread>,
        done: bool,
        more: bool,
    },
    /// A page of a conversation (oldest first); `older`: where the page
    /// before it starts, if there is one.
    Messages {
        thread: u64,
        page: Vec<Message>,
        part: Part,
        older: Option<Before>,
    },
    /// The contacts read so far (all of them once `done`), and how many
    /// the phone has.
    Contacts {
        list: Vec<Contact>,
        done: bool,
        total: Option<u64>,
    },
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
    /// `messages.stats` (Err: why it can't be had - an older companion).
    Stats(Result<Box<PhoneStats>, String>),
    /// The chat copy, newest first (Err: why not - the switch off, an
    /// older companion).
    Chats(Result<Vec<ChatMessage>, String>),
    /// Google Messages' database as read through root.
    Rcs(Result<Arc<Bugle>, String>),
    /// The phone's SIMs (none: one SIM, or the companion can't say).
    Sims(Vec<SimChoice>),
    /// What the companion offers of the 0.3.1 additions (its capabilities).
    Caps {
        thumbnails: bool,
        part_data: bool,
        search: bool,
        open: bool,
    },
    /// A thumbnail decoded (or why not).
    Thumb {
        part_id: u64,
        result: Result<Picture, String>,
    },
    /// A whole-phone search's results (newest first), or why not.
    Found {
        query: String,
        result: Result<Vec<Message>, String>,
    },
    /// The local cache: on or off and why, whether what is shown came
    /// from it, when it was synced, a sync's progress.
    Cache(CacheView),
}

/// What the worker reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Load {
    Threads,
    Contacts,
    Messages(u64),
    Stats,
    Chats,
    Rcs,
}

/// Which page of a conversation [`MsgEvent::Messages`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// Opened: the newest page, instead of what was shown.
    Open,
    /// Read again (new messages): the newest page, merged with the older
    /// pages already shown.
    Refresh,
    /// The page before the oldest shown.
    Older,
}

/// The companion's cursor into a conversation: the messages before this
/// one (its `next`, given back as `before`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Before {
    pub date: u64,
    pub kind: String,
    pub id: u64,
}

impl Before {
    fn parse(v: &Value) -> Option<Before> {
        let kind = v.get("kind").and_then(Value::as_str)?;
        if kind != "sms" && kind != "mms" {
            return None;
        }
        Some(Before {
            date: v.get("date").and_then(Value::as_u64)?,
            kind: kind.to_owned(),
            id: v.get("id").and_then(Value::as_u64)?,
        })
    }

    /// Where a message is in a conversation (for the merge of pages).
    pub fn of(m: &Message) -> Before {
        Before {
            date: m.date,
            kind: m.kind.clone(),
            id: m.id,
        }
    }

    /// The order the companion pages in (MessageOrder): by date, at the
    /// same millisecond an MMS before an SMS, then by id.
    pub fn key(&self) -> (u64, u8, u64) {
        (self.date, u8::from(self.kind == "sms"), self.id)
    }
}

/// Pages: each one call, so a click is served between two (MR-L6), and a
/// cap on what is kept, so memory stays bounded (MR-M2). Past a cap the
/// tab says so.
pub const THREADS_PAGE: u64 = 250;
pub const THREADS_CAP: usize = 5000;
pub const CONTACTS_PAGE: u64 = 500;
pub const CONTACTS_CAP: usize = 10_000;
pub const MESSAGES_PAGE: u64 = 500;
/// The most messages of one conversation the tab keeps ("Load older"
/// stops there).
pub const MESSAGES_CAP: usize = 5000;
/// The chat copy's page and the most read of it (the companion keeps 5000).
pub const CHATS_PAGE: u64 = 1000;
pub const CHATS_CAP: usize = 5000;

/// New messages: read again at most this often (one SMS gives the
/// companion's watcher up to three `messages.changed`: MR-L6).
const RELOAD_EVERY: Duration = Duration::from_secs(3);

/// Said to a request while there is no companion session (never dropped
/// silently: MR-M3).
pub const NOT_YET: &str = "not connected to the companion yet: it is read once connected";

/// The permissions the Messages tab needs: those hello says are missing
/// are named at connect (MR-L2).
const TAB_PERMISSIONS: &[&str] = &["READ_SMS", "SEND_SMS", "RECEIVE_SMS", "READ_CONTACTS"];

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
    /// This worker's own companion session proved the phone's key and is
    /// sealed (review net-2 R4.3: the window's word for the Messages tab is
    /// this session's, not any other session's on the same transport).
    pub sealed: Arc<std::sync::atomic::AtomicBool>,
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

/// `cache`: the program's local cache; `not_now`: why it is not to be
/// used for now (None: use it).
pub fn start(
    jobs: &Jobs,
    key: DeviceKey,
    dev: Device,
    trust: Trust,
    cache: buddy_cache::Cache,
    not_now: Option<String>,
) -> MsgHandle {
    let (tx, rx) = bounded(256);
    let cancel = Cancel::new();
    let c2 = cancel.clone();
    let id = crate::jobs::worker_id();
    let sealed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let sealed_w = sealed.clone();
    jobs.spawn("messages", move |jobs| {
        let mut w = Worker {
            sealed: sealed_w,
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
            reloaded_at: None,
            package: None,
            threads_job: None,
            contacts_job: None,
            threads_shown: 0,
            contacts_shown: 0,
            reconnect_now: false,
            stats_due: false,
            rcs_busy: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            c: cached::CacheSide::new(cache, not_now),
        };
        w.run();
    });
    MsgHandle {
        sealed,
        id,
        cmds: tx,
        cancel,
    }
}

struct Worker {
    sealed: Arc<std::sync::atomic::AtomicBool>,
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
    /// When new messages were last read again (at most every 3 s).
    reloaded_at: Option<Instant>,
    /// The companion's package as found (debug builds have another).
    package: Option<String>,
    /// The conversations and the contacts being read, page by page.
    threads_job: Option<Paging<Thread>>,
    contacts_job: Option<Paging<Contact>>,
    /// How many the tab was last given: a reload shows its pages only
    /// once it has more (no list that shrinks and grows again).
    threads_shown: usize,
    contacts_shown: usize,
    /// The user asked to connect now (Reload while not connected).
    reconnect_now: bool,
    /// `messages.stats` to be asked once the lists are read (it scans the
    /// whole store on the phone: after the pages, not before them).
    stats_due: bool,
    /// Google Messages' database is being read (one read at a time).
    rcs_busy: Arc<std::sync::atomic::AtomicBool>,
    /// The local cache (src/messages/cached.rs).
    c: cached::CacheSide,
}

/// A list being read page by page.
struct Paging<T> {
    offset: u64,
    acc: Vec<T>,
    total: Option<u64>,
}

impl<T> Paging<T> {
    fn new() -> Paging<T> {
        Paging {
            offset: 0,
            acc: Vec::new(),
            total: None,
        }
    }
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
        let (serialno, id) = crate::cache::phone_ids(&self.dev)?;
        Ok((
            buddy_messages::outbox::phone_key(&serialno, &id),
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
        // (the kept lists at once, before the companion is reached)
        self.cache_open();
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
                    self.sealed.store(
                        s.authenticated().is_some(),
                        std::sync::atomic::Ordering::SeqCst,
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
                    self.name_missing();
                    self.cache_again(false);
                    // (the conversations and the contacts, and a
                    // conversation asked for while not connected: MR-M1)
                    self.start_threads();
                    self.start_contacts();
                    self.stats_due = true;
                    if let Some(t) = self.open_thread {
                        self.load_messages(t, Part::Open, None);
                    }
                    self.adopt_by_store();
                    self.recheck_not_sent();
                    self.serve();
                    self.sealed
                        .store(false, std::sync::atomic::Ordering::SeqCst);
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
            self.reconnect_now = false;
            while Instant::now() < until && !self.cancel.is_cancelled() && !self.reconnect_now {
                self.offline_cmds();
            }
        }
    }

    fn connect(&mut self) -> Result<Session, SetupError> {
        let inst = setup::find_with(&self.dev, self.trust, &self.cancel)?;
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

    /// Commands while not connected: the outbox's own; a request for the
    /// phone is answered (read once connected), never dropped silently
    /// (MR-M3); Reload connects now.
    fn offline_cmds(&mut self) {
        if let Ok(c) = self.cmds.recv_timeout(Duration::from_millis(100)) {
            match c {
                MsgCmd::Forget(r) => self.forget(&r),
                MsgCmd::Reload => {
                    self.c.keyring_failed = false;
                    self.reconnect_now = true
                }
                MsgCmd::Threads => self.emit(MsgEvent::Done("Threads".into(), Err(NOT_YET.into()))),
                MsgCmd::Contacts => {
                    self.emit(MsgEvent::Done("Contacts".into(), Err(NOT_YET.into())))
                }
                MsgCmd::Messages(t) => {
                    self.open_thread = Some(t);
                    // (kept: shown while the companion is reached)
                    self.cache_open_thread(t);
                    self.emit(MsgEvent::Done("Messages".into(), Err(NOT_YET.into())))
                }
                MsgCmd::Older { .. } => self.emit(MsgEvent::Done(
                    "Messages".into(),
                    Err("not connected to the companion: older messages can't be read now".into()),
                )),
                MsgCmd::Close => self.open_thread = None,
                MsgCmd::Check(_) => self.emit(MsgEvent::Done(
                    "Ask the phone".into(),
                    Err("not connected to the companion: the phone can't be asked now".into()),
                )),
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
                MsgCmd::Stats => self.emit(MsgEvent::Stats(Err(NOT_YET.into()))),
                MsgCmd::Chats => self.emit(MsgEvent::Chats(Err(NOT_YET.into()))),
                // (root and ADB only: no companion needed)
                MsgCmd::ReadRcs => self.read_rcs(),
                MsgCmd::ShowSwitch(s) => self.show_switch(s),
                MsgCmd::Sims => self.emit(MsgEvent::Sims(Vec::new())),
                MsgCmd::Thumb { part_id, .. } => self.emit(MsgEvent::Thumb {
                    part_id,
                    result: Err(NOT_YET.into()),
                }),
                MsgCmd::SearchPhone(query) => self.emit(MsgEvent::Found {
                    query,
                    result: Err(NOT_YET.into()),
                }),
                // (ADB alone: no companion needed)
                MsgCmd::OpenThread(t) => self.open_thread_on_phone(t),
                MsgCmd::CacheMode(m) => self.cache_mode(m),
                MsgCmd::FullCheck => {
                    self.c.full = true;
                    self.c.full_contacts = true;
                    self.reconnect_now = true;
                }
            }
        }
    }

    fn serve(&mut self) {
        while !self.cancel.is_cancelled() {
            if !self.session.as_ref().is_some_and(Session::is_open) {
                return;
            }
            // (while pages are read: no wait - a click is served between
            // two pages)
            let paging =
                self.threads_job.is_some() || self.contacts_job.is_some() || !self.c.due.is_empty();
            let c = if paging {
                self.cmds.try_recv().ok()
            } else {
                self.cmds.recv_timeout(Duration::from_millis(100)).ok()
            };
            if let Some(c) = c {
                self.cmd(c);
            }
            self.events();
            if self.last_check.elapsed() > Duration::from_secs(2) {
                self.last_check = Instant::now();
                self.check_open();
            }
            if let Some(t) = self.changed_at
                && t.elapsed() > Duration::from_millis(800)
                && self.reloaded_at.is_none_or(|r| r.elapsed() > RELOAD_EVERY)
            {
                // (bursts of new messages: one reload every 3 s at most)
                self.changed_at = None;
                self.reloaded_at = Some(Instant::now());
                self.start_threads();
                if let Some(t) = self.open_thread {
                    self.load_messages(t, Part::Refresh, None);
                }
            }
            self.page();
            // (the cache's sync: one conversation between two commands,
            // once the lists are read)
            if self.threads_job.is_none() && self.contacts_job.is_none() {
                self.cache_retry();
                self.cache_step();
            }
            if self.stats_due && self.threads_job.is_none() && self.contacts_job.is_none() {
                self.stats_due = false;
                self.stats();
                self.sims();
                if let Some(s) = &self.session {
                    let ev = MsgEvent::Caps {
                        thumbnails: s.hello.has("mms.thumbnail"),
                        part_data: s.hello.has("mms.part_data"),
                        search: s.hello.has("messages.search"),
                        open: s.hello.has("thread.open"),
                    };
                    self.emit(ev);
                }
            }
        }
    }

    /// The permissions hello says the companion lacks, that this tab
    /// needs: named at once, each with its card (MR-L2).
    fn name_missing(&self) {
        let (Some(s), Some(package)) = (&self.session, &self.package) else {
            return;
        };
        for p in &s.hello.denied {
            if TAB_PERMISSIONS.contains(&p.as_str()) {
                self.emit(MsgEvent::Permission {
                    package: package.clone(),
                    permission: p.clone(),
                });
            }
        }
    }

    fn start_threads(&mut self) {
        self.threads_job = Some(Paging::new());
        self.emit(MsgEvent::Loading(Load::Threads));
    }

    fn start_contacts(&mut self) {
        self.contacts_job = Some(Paging::new());
        self.emit(MsgEvent::Loading(Load::Contacts));
    }

    /// One page of what is being read (the conversations first).
    fn page(&mut self) {
        if let Some(j) = self.threads_job.take() {
            self.threads_job = self.threads_page(j);
        } else if let Some(j) = self.contacts_job.take() {
            self.contacts_job = self.contacts_page(j);
        }
    }

    fn threads_page(&mut self, mut j: Paging<Thread>) -> Option<Paging<Thread>> {
        let v = match self.call(
            "threads.list",
            json!({"offset": j.offset, "limit": THREADS_PAGE}),
        ) {
            Ok(v) => v,
            Err(e) => {
                self.emit(MsgEvent::Done("Threads".into(), Err(e)));
                return None;
            }
        };
        let page: Vec<Thread> = v
            .get("threads")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Thread::parse).collect())
            .unwrap_or_default();
        self.cache_counts(&v);
        let got = page.len();
        for t in page {
            // (a conversation that moved up while the pages were read is
            // kept once)
            if j.acc.len() < THREADS_CAP && !j.acc.iter().any(|x| x.id == t.id) {
                j.acc.push(t);
            }
        }
        let next = v
            .get("next_offset")
            .and_then(Value::as_u64)
            .filter(|n| *n > j.offset && got > 0);
        let capped = j.acc.len() >= THREADS_CAP;
        match next {
            Some(n) if !capped => {
                if j.acc.len() > self.threads_shown {
                    self.threads_shown = j.acc.len();
                    self.emit(MsgEvent::Threads {
                        list: j.acc.clone(),
                        done: false,
                        more: false,
                    });
                }
                j.offset = n;
                Some(j)
            }
            _ => {
                self.threads_shown = j.acc.len();
                self.cache_threads(&j.acc, !(capped && next.is_some()));
                self.emit(MsgEvent::Threads {
                    list: j.acc,
                    done: true,
                    more: capped && next.is_some(),
                });
                None
            }
        }
    }

    fn contacts_page(&mut self, mut j: Paging<Contact>) -> Option<Paging<Contact>> {
        let v = match self.call(
            "contacts.list",
            json!({"offset": j.offset, "limit": CONTACTS_PAGE}),
        ) {
            Ok(v) => v,
            Err(e) => {
                // (a re-check's read that failed: the next read is the
                // program's own again - review cache-030, D11)
                self.c.full_contacts = false;
                self.emit(MsgEvent::Done("Contacts".into(), Err(e)));
                return None;
            }
        };
        let page: Vec<Contact> = v
            .get("contacts")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Contact::parse).collect())
            .unwrap_or_default();
        let got = page.len();
        for c in page {
            if j.acc.len() < CONTACTS_CAP && !j.acc.iter().any(|x| x.id == c.id) {
                j.acc.push(c);
            }
        }
        if let Some(t) = v.get("total").and_then(Value::as_u64) {
            j.total = Some(t);
        }
        let next = v
            .get("next_offset")
            .and_then(Value::as_u64)
            .filter(|n| *n > j.offset && got > 0);
        let capped = j.acc.len() >= CONTACTS_CAP;
        match next {
            Some(n) if !capped => {
                if j.acc.len() > self.contacts_shown {
                    self.contacts_shown = j.acc.len();
                    self.emit(MsgEvent::Contacts {
                        list: j.acc.clone(),
                        done: false,
                        total: j.total,
                    });
                }
                j.offset = n;
                Some(j)
            }
            _ => {
                // (more than said: the phone's count was a lower bound)
                let mut total = j.total.map(|t| t.max(j.acc.len() as u64));
                // (a read far shorter than kept and held back: the kept
                // contacts shown, not the read)
                let list = match self.cache_contacts(&j.acc, !capped) {
                    Some(kept) => {
                        total = Some(kept.len() as u64);
                        kept
                    }
                    None => j.acc,
                };
                self.contacts_shown = list.len();
                self.emit(MsgEvent::Contacts {
                    list,
                    done: true,
                    total,
                });
                None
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

    /// A page of a conversation: the newest (`before` None) or the one
    /// before a message.
    fn load_messages(&mut self, thread: u64, part: Part, before: Option<Before>) {
        self.open_thread = Some(thread);
        // (the cache: shown from it, read from the phone only when due -
        // the conversation list's sync brings it up to date)
        if self.c.dev.is_some() {
            match part {
                Part::Open if self.cache_open_thread(thread) => return,
                // (the listing that follows reads its newest page again:
                // cache_threads' window)
                Part::Refresh => {
                    self.c.window = true;
                    return;
                }
                _ => {}
            }
        }
        if part != Part::Refresh {
            self.emit(MsgEvent::Loading(Load::Messages(thread)));
        }
        let mut p = json!({"thread_id": thread, "limit": MESSAGES_PAGE});
        if let Some(b) = &before {
            p["before"] = json!({"date": b.date, "kind": b.kind, "id": b.id});
        }
        match self.call("messages.list", p) {
            Ok(v) => {
                let mut m: Vec<Message> = v
                    .get("messages")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Message::parse).collect())
                    .unwrap_or_default();
                // (oldest first, as a conversation reads)
                m.reverse();
                let older = v.get("next").and_then(Before::parse);
                self.emit(MsgEvent::Messages {
                    thread,
                    page: m,
                    part,
                    older,
                });
            }
            Err(e) => self.emit(MsgEvent::Done("Messages".into(), Err(e))),
        }
    }

    fn cmd(&mut self, c: MsgCmd) {
        match c {
            MsgCmd::Threads => self.start_threads(),
            MsgCmd::Messages(t) => self.load_messages(t, Part::Open, None),
            MsgCmd::Older { thread, before } => {
                self.load_messages(thread, Part::Older, Some(before))
            }
            MsgCmd::Close => self.open_thread = None,
            MsgCmd::Contacts => self.start_contacts(),
            MsgCmd::Reload => {
                self.cache_again(true);
                self.reloaded_at = Some(Instant::now());
                self.start_threads();
                self.start_contacts();
                self.stats_due = true;
                if let Some(t) = self.open_thread {
                    self.load_messages(t, Part::Refresh, None);
                }
            }
            MsgCmd::Send {
                client_ref,
                recipients,
                text,
                sub_id,
            } => {
                self.send_new(&client_ref, recipients, text, sub_id);
                self.emit(MsgEvent::SendEnded(client_ref));
            }
            MsgCmd::SendAgain(r) => self.send_again(&r),
            MsgCmd::Check(r) => self.resolve_ref(&r),
            MsgCmd::Forget(r) => self.forget(&r),
            MsgCmd::Stats => self.stats(),
            MsgCmd::Sims => self.sims(),
            MsgCmd::Thumb { part_id, full } => self.thumb(part_id, full),
            MsgCmd::SearchPhone(q) => self.search_phone(q),
            MsgCmd::OpenThread(t) => self.open_thread_on_phone(t),
            MsgCmd::Chats => self.chats(),
            MsgCmd::ReadRcs => self.read_rcs(),
            MsgCmd::ShowSwitch(s) => self.show_switch(s),
            MsgCmd::CacheMode(m) => self.cache_mode(m),
            MsgCmd::FullCheck => {
                self.c.full = true;
                self.c.full_contacts = true;
                self.cache_again(true);
                self.reloaded_at = Some(Instant::now());
                self.start_threads();
                self.start_contacts();
            }
        }
    }

    /// `messages.stats` (revision 5): what the phone has, what can't be
    /// read and why - counts only.
    /// The phone's SIMs, when the companion can say (`telephony.info`):
    /// the compose bar's picker. Nothing said when it can't: the send goes
    /// from the phone's default SIM.
    fn sims(&mut self) {
        let has = self
            .session
            .as_ref()
            .is_some_and(|s| s.hello.has("telephony.info"));
        if !has {
            self.emit(MsgEvent::Sims(Vec::new()));
            return;
        }
        let list = self
            .call("telephony.info", json!({}))
            .map(|v| sims_of(&v))
            .unwrap_or_default();
        self.emit(MsgEvent::Sims(list));
    }

    /// An MMS picture made small (companion 0.3.1: `mms.thumbnail`; else,
    /// asked by a click, the whole part by `mms.part_data`), decoded here -
    /// never on the GUI thread - and fitted to [`THUMB_SIDE`].
    fn thumb(&mut self, part_id: u64, full: bool) {
        let (thumbs, parts) = self.session.as_ref().map_or((false, false), |s| {
            (s.hello.has("mms.thumbnail"), s.hello.has("mms.part_data"))
        });
        let r = (|| -> Result<Picture, String> {
            let (method, params) = if thumbs {
                (
                    "mms.thumbnail",
                    json!({"part_id": part_id, "max_side": THUMB_SIDE}),
                )
            } else if parts && full {
                ("mms.part_data", json!({"part_id": part_id}))
            } else {
                return Err("this companion makes no thumbnails (0.3.1 does): click to load the whole picture".into());
            };
            let v = self.call(method, params)?;
            let blob = v
                .get("data")
                .and_then(|d| d.get("blob"))
                .and_then(Value::as_u64)
                .ok_or("no picture in the answer")?;
            let bytes = self
                .session
                .as_ref()
                .and_then(|s| s.take_blob(blob))
                .ok_or("the picture did not arrive whole")?;
            let mime = v
                .get("data")
                .and_then(|d| d.get("mime"))
                .and_then(Value::as_str)
                .unwrap_or("image/jpeg");
            // (by the bytes' own signature, not the MIME type alone: a
            // GIF, WebP or HEIC part is said, never misread as JPEG -
            // confirmation review I4)
            let format = mms_picture_format(&bytes, mime)?;
            let pic = buddy_media::decode_fit(&bytes, format, THUMB_SIDE)?;
            Ok(Picture {
                width: pic.width,
                height: pic.height,
                rgba: pic.pixels,
            })
        })();
        self.emit(MsgEvent::Thumb { part_id, result: r });
    }

    /// The whole phone searched: the companion's `messages.search` over its
    /// store (every conversation), the newest [`SEARCH_CAP`] hits.
    fn search_phone(&mut self, query: String) {
        let has = self
            .session
            .as_ref()
            .is_some_and(|s| s.hello.has("messages.search"));
        let r = if !has {
            Err("this companion can't search the phone".into())
        } else {
            self.call(
                "messages.search",
                json!({"query": query, "limit": SEARCH_CAP}),
            )
            .map(|v| {
                v.get("messages")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .take(SEARCH_CAP)
                            .filter_map(Message::parse)
                            .collect()
                    })
                    .unwrap_or_default()
            })
        };
        self.emit(MsgEvent::Found { query, result: r });
    }

    /// The conversation opened on the phone's screen: the companion's
    /// `thread.open` (0.3.1), else Android's own `am start` over ADB.
    fn open_thread_on_phone(&mut self, thread: u64) {
        let has = self
            .session
            .as_ref()
            .is_some_and(|s| s.hello.has("thread.open"));
        let by_companion = has.then(|| self.call("thread.open", json!({"thread_id": thread})));
        let r = match by_companion {
            Some(Ok(_)) => Ok("the conversation is open on the phone".to_owned()),
            // (the companion can't - its accessibility service off: ADB)
            Some(Err(_)) | None if !crate::linkgate::private_adb_ok(&self.dev.t.serial) => {
                Err(crate::linkgate::REFUSED.to_owned())
            }
            Some(Err(_)) | None => {
                let uri = format!("content://mms-sms/conversations/{thread}");
                buddy_device::Cmd::new("am")
                    .lit("start")
                    .lit("-a")
                    .lit("android.intent.action.VIEW")
                    .lit("-d")
                    .arg(&uri)
                    .map_err(|e| e.to_string())
                    .and_then(|c| {
                        self.dev
                            .run(&c, &buddy_adb::Ctl::timeout(Duration::from_secs(10)))
                            .map_err(|e| e.to_string())
                    })
                    .and_then(|out| {
                        let text = out.stdout_text() + &String::from_utf8_lossy(&out.stderr);
                        if out.status != 0 || text.contains("Error") {
                            Err(format!(
                                "the phone did not open it ({})",
                                buddy_adb::text::clean_line(text.trim(), 120)
                            ))
                        } else {
                            Ok("the conversation is open on the phone".to_owned())
                        }
                    })
            }
        };
        self.emit(MsgEvent::Done("Open on the phone".into(), r));
    }

    fn stats(&mut self) {
        let has = self
            .session
            .as_ref()
            .is_some_and(|s| s.hello.has("messages.stats"));
        if !has {
            self.emit(MsgEvent::Stats(Err(
                "This companion can't count what the phone has: update it (0.3.0 or later) to see what is missing and why.".into(),
            )));
            return;
        }
        self.emit(MsgEvent::Loading(Load::Stats));
        let r = self.call("messages.stats", json!({})).and_then(|v| {
            PhoneStats::parse(&v)
                .map(Box::new)
                .ok_or_else(|| "the companion's counts can't be read".to_owned())
        });
        self.emit(MsgEvent::Stats(r));
    }

    /// The chat copy, page by page (newest first, at most [`CHATS_CAP`]).
    fn chats(&mut self) {
        let has = self.session.as_ref().is_some_and(|s| s.hello.has("chats"));
        if !has {
            self.emit(MsgEvent::Chats(Err(
                "this companion keeps no chat copy: update it (0.3.0 or later)".into(),
            )));
            return;
        }
        self.emit(MsgEvent::Loading(Load::Chats));
        if let Some(r) = self.cache_chats() {
            self.emit(MsgEvent::Chats(r));
            return;
        }
        let mut all: Vec<ChatMessage> = Vec::new();
        let mut before = 0u64;
        loop {
            let r = self
                .session
                .as_ref()
                .ok_or("not connected")
                .map_err(str::to_owned)
                .and_then(|s| {
                    s.call(
                        "chats.list",
                        json!({"limit": CHATS_PAGE, "before": before}),
                        Duration::from_secs(30),
                    )
                    .map_err(cached::chats_error)
                });
            match r {
                Ok(v) => {
                    let (page, next) = buddy_messages::chats::parse_page(&v);
                    all.extend(page);
                    match next {
                        Some(n) if n < before || before == 0 => {
                            if all.len() >= CHATS_CAP {
                                break;
                            }
                            before = n;
                        }
                        _ => break,
                    }
                }
                Err(e) => {
                    self.emit(MsgEvent::Chats(Err(e)));
                    return;
                }
            }
        }
        all.truncate(CHATS_CAP);
        self.emit(MsgEvent::Chats(Ok(all)));
    }

    /// Google Messages' database through root, on a job of its own (a
    /// copy of a large database takes a while: this worker keeps serving).
    fn read_rcs(&mut self) {
        use std::sync::atomic::Ordering;
        if self.rcs_busy.swap(true, Ordering::SeqCst) {
            self.emit(MsgEvent::Done(
                "Google Messages".into(),
                Err("it is being read already".into()),
            ));
            return;
        }
        if !crate::linkgate::private_adb_ok(&self.dev.t.serial) {
            self.rcs_busy.store(false, Ordering::SeqCst);
            self.emit(MsgEvent::Done(
                "Google Messages".into(),
                Err(crate::linkgate::REFUSED.into()),
            ));
            return;
        }
        self.emit(MsgEvent::Loading(Load::Rcs));
        let (key, worker, dev, cancel, busy) = (
            self.key.clone(),
            self.id,
            self.dev.clone(),
            self.cancel.child(),
            self.rcs_busy.clone(),
        );
        let (aborted_key, aborted_busy) = (key.clone(), busy.clone());
        let kept = self.c.dev.clone();
        self.jobs.spawn_or(
            "rcs",
            move |jobs| {
                let r = crate::rcs::read_google_messages(&dev, &cancel).map(Arc::new);
                // (kept in the cache, sealed - unless it is off for now)
                // (blocked meanwhile - privacy mode turned on: the cache
                // refuses the write itself)
                // (this read is the user's own click - Read Google
                // Messages, after a question: taken as it is, even far
                // shorter than the kept one - review cache-030, D1)
                if let (Ok(b), Some(c)) = (&r, kept)
                    && let Err(e) = c.put_bugle(b, true)
                {
                    log::info!("messages: Google Messages' read not kept: {e}");
                }
                busy.store(false, Ordering::SeqCst);
                jobs.send(
                    Event::Messages {
                        key,
                        worker,
                        ev: MsgEvent::Rcs(r),
                    },
                    Some(&cancel),
                );
            },
            move |jobs| {
                // (a read that panicked or never ran: "being read already"
                // never for the rest of the run - review 020-robustness I4)
                aborted_busy.store(false, Ordering::SeqCst);
                jobs.post(Event::Messages {
                    key: aborted_key,
                    worker,
                    ev: MsgEvent::Rcs(Err("the read ended by an internal error".into())),
                });
            },
        );
    }

    /// The companion's screen at a switch (its capability `optins.show`).
    fn show_switch(&mut self, switch: &'static str) {
        let r = setup::find_with(&self.dev, self.trust, &self.cancel)
            .map_err(|e| e.to_string())
            .and_then(|inst| {
                setup::show_optin(&self.dev, &inst, switch).map_err(|e| e.to_string())
            });
        self.emit(MsgEvent::Done(
            "On the phone".into(),
            r.map(|_| "the companion app shows the switch: turn it on there".into()),
        ));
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

    fn send_new(&mut self, client_ref: &str, recipients: Vec<String>, text: String, sub_id: i64) {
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
        // (a SIM the picker named, else the phone's default: -1)
        let sub_id = if sub_id >= 0 { sub_id } else { -1 };
        let mut e = Entry::with_ref(
            client_ref.to_owned(),
            recipients.clone(),
            text.clone(),
            sub_id,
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

/// The format an MMS picture is decoded as: by its bytes' signature (JPEG,
/// PNG, BMP - what this program decodes); another format is said with its
/// MIME type.
pub fn mms_picture_format(bytes: &[u8], mime: &str) -> Result<image::ImageFormat, String> {
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Ok(image::ImageFormat::Jpeg)
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Ok(image::ImageFormat::Png)
    } else if bytes.starts_with(b"BM") {
        Ok(image::ImageFormat::Bmp)
    } else {
        let mime: String = mime
            .chars()
            .filter(|c| c.is_ascii_graphic())
            .take(40)
            .collect();
        Err(format!(
            "a picture this program does not show ({mime}): open it on the phone"
        ))
    }
}
