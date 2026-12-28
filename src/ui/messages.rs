//! Messages and contacts (through the companion). Every send - new, reply,
//! again - goes through one question ([`MessagesPane::ask_send`]); the
//! compose box is cleared only once the send is on disk; a send that may
//! have gone shows "?" with its text kept until the phone says or the user
//! forgets it; "Send again" only for a send proven not sent, and it asks.
//! Privacy mode hides numbers, names and texts everywhere in this tab: the
//! lists, the conversation, the To: field (shown masked, the real numbers
//! kept for the send), the text typed, the contacts, the outbox and the
//! notices (review 8, N8-L1) - and says so in a strip at the top, with
//! the switch to turn it off (buddy review "messages", MR-M4).
//!
//! The lists load when the tab connects and again on Reload and after a
//! permission is granted (MR-M1), page by page on the worker, each list
//! capped and the cap said (MR-M2); every list and conversation says when
//! it is loading or empty, and why a conversation can be empty (RCS:
//! MR-M3). An error stays until the same request works or the user hides
//! it.

use buddy_device::Device;
use buddy_messages::model::{masked_number, masked_numbers_in, same_number};
use buddy_messages::{Contact, Entry, Message, Summary, Thread};
use egui::{RichText, Ui};

use super::error_label;
use super::kit::{self, Banner, Chip, Icon};
use crate::jobs::{DeviceKey, Jobs};
use crate::messages::{self, Before, Load, MsgCmd, MsgEvent, MsgHandle, Part, SimChoice};

/// Said in an opened conversation with no SMS or MMS (MR-M3: on a phone
/// with RCS, the chats live in Google Messages, not in Android's store).
pub const NO_SMS: &str = "No SMS or MMS in this conversation. Chats over RCS (Google Messages' \"Chat\" messages) are kept by the Messages app itself: Android's SMS store, which the companion reads, does not have them.";

/// The strip privacy mode shows where it hides things (MR-M4).
pub const PRIVACY_ON: &str = "Privacy mode is on: names, numbers and texts are hidden.";

/// While privacy mode is on: a strip saying so, and the switch to turn it
/// off right there (the Messages tab and the Screen tab's notifications).
pub fn privacy_banner(ui: &mut Ui, privacy: &mut bool) {
    if !*privacy {
        return;
    }
    if kit::banner(ui, Banner::Warn, PRIVACY_ON, &["Show them"], false).is_some() {
        *privacy = false;
    }
    ui.add_space(4.0);
}

/// What the list shows: the conversations ("Chats"), the contacts, the
/// outbox (when it holds something).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Threads,
    Contacts,
    Outbox,
}

/// What the page header's tools asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderOut {
    New,
    Connect,
    Reload,
    Sources,
}

/// A conversation row's height (DESIGN.md 2.4).
pub const CONV_ROW_H: f32 = 64.0;
/// A bubble's corners, and its tail's.
const BUBBLE_R: u8 = kit::BUBBLE_RADIUS;
const BUBBLE_T: u8 = kit::BUBBLE_TAIL;

/// Where the conversations shown come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// Android's SMS/MMS store, through the companion.
    Phone,
    /// The companion's chat copy: what the SMS app's notifications showed
    /// (RCS among it), kept from when its switch went on.
    ChatCopy,
    /// Google Messages' own database, read through root (RCS, SMS, MMS).
    Root,
}

/// Said in the chat copy's view, above its conversations.
pub const CHAT_COPY_NOTE: &str = "The chat copy: messages as Google Messages' (or Samsung Messages') notifications showed them, kept by the companion from the moment its switch \"Keep a copy of new chat messages\" went on - RCS chats among them, SMS too. Older messages, and messages read on the phone before they were notified, are not in it.";

/// Said in the root view, above its conversations.
pub const ROOT_NOTE: &str = "Google Messages' own database, read through root: RCS chats, SMS and MMS together, read-only. The copy was deleted on the phone and here; what is shown stays in memory until the program ends.";

/// The one question before a send.
#[derive(Clone, Debug, PartialEq)]
pub struct Confirm {
    pub recipients: Vec<String>,
    pub text: String,
    /// Some(client_ref): again (a send proven not sent).
    pub again: Option<String>,
    /// A new send's client_ref, made when the question opened.
    pub client_ref: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Forget {
    Ask(String),
}

pub struct MessagesPane {
    pub handle: Option<MsgHandle>,
    pub connected: bool,
    pub detail: String,
    pub threads: Vec<Thread>,
    pub selected: Option<u64>,
    pub messages: Vec<Message>,
    pub contacts: Vec<Contact>,
    pub outbox: Vec<Entry>,
    pub corrupt: Vec<String>,
    pub to: String,
    pub text: String,
    pub confirm: Option<Confirm>,
    /// A new send said yes to and not finished with yet (its client_ref):
    /// Send stays off meanwhile (review 1, M9).
    pub pending: Option<String>,
    /// The phone's outbox folder (from the worker).
    pub outbox_dir: Option<std::path::PathBuf>,
    forget: Option<Forget>,
    pub privacy: bool,
    /// The program's local cache (App sets it), and why it is not to be
    /// used now (the setting, privacy mode); what the worker was told.
    pub cache: Option<buddy_cache::Cache>,
    pub cache_not_now: Option<String>,
    cache_told: Option<Option<String>>,
    /// The worker's word on the cache (docs/CACHE.md).
    pub cache_view: Option<crate::messages::CacheView>,
    /// The tests' fakes only (BUDDY_COMPANION_UNPINNED): any build.
    pub allow_unpinned: bool,
    /// The link's question is answered (a cable, or the user's answer):
    /// what this tab does over adb - Google Messages' database - may run.
    /// The window says it each frame (review net-9 R9-3).
    pub adb_open: bool,
    /// This phone is on a network connection: the adb part carries the
    /// mark.
    pub over_adb: bool,
    /// A development build the user accepted for this phone (this run).
    pub accept: Option<[u8; 32]>,
    /// The installed companion's SHA-256 when it is not a release.
    pub untrusted: Option<String>,
    /// The permissions the companion lacks (its package, the permission's
    /// short name): each said with how to grant it, and a button (the
    /// user's U2; all of them, not the last one: MR-L2).
    pub missing: Vec<(String, String)>,
    /// Grants asked for and not answered yet (the permissions).
    pub granting: Vec<String>,
    /// A grant's answer, shown in the card (MR-L2).
    pub grant_note: Option<(String, bool)>,
    /// A grant worked while others were still asked: the lists are read
    /// again once the last one answers.
    granted_some: bool,
    pub view: View,
    /// The last notice.
    pub notice: Option<(String, bool)>,
    /// Errors of requests (what, text): shown until the same request works
    /// or the user hides them - not replaced by the next notice (MR-M3).
    pub errors: Vec<(String, String)>,
    /// The companion is missing or older than needed (why).
    pub companion: Option<String>,
    /// The worker reads these now (the tab says "Loading…").
    pub loading_threads: bool,
    pub loading_contacts: bool,
    pub loading_messages: bool,
    /// The phone has more conversations than are kept.
    pub threads_more: bool,
    /// How many contacts the phone has (when it said).
    pub contacts_total: Option<u64>,
    /// Where the page before the oldest message shown starts.
    pub older: Option<Before>,
    /// Where the conversations shown come from (Android's store, the chat
    /// copy, Google Messages' database).
    pub source: Source,
    /// The conversations of the chat copy or of Google Messages' database
    /// (the source chosen), as the list shows them.
    pub src_threads: Vec<Thread>,
    /// `messages.stats`: what the phone has and why some can't be read.
    pub stats: Option<buddy_messages::stats::PhoneStats>,
    pub stats_error: Option<String>,
    pub loading_stats: bool,
    /// "Why are messages missing?" opened.
    pub show_why: bool,
    /// The chat copy as read.
    pub chats: Vec<buddy_messages::chats::ChatMessage>,
    pub chats_error: Option<String>,
    pub loading_chats: bool,
    /// Google Messages' database as read through root (memory only).
    pub rcs: Option<std::sync::Arc<buddy_messages::bugle::Bugle>>,
    pub rcs_error: Option<String>,
    pub loading_rcs: bool,
    /// The question before the root read is open.
    pub rcs_ask: bool,
    // --- 0.2.0: the reworked page ---
    /// The send check for every send (the setting): off, a reply in a
    /// known one-to-one conversation goes without it.
    pub send_check_known: bool,
    /// Enter sends (else Ctrl+Enter).
    pub enter_sends: bool,
    /// The phone, as the settings key its choices (a hash of its serial).
    pub phone_hash: String,
    /// The search's text (Ctrl+F), and its focus asked for.
    pub search: String,
    pub focus_search: bool,
    /// A new message is being written (the To field with chips).
    pub composing: bool,
    pub to_input: String,
    focus_to: bool,
    /// The phone's SIMs (`telephony.info`), the phone's default for new
    /// messages and this conversation's choice (from the settings).
    pub sims: Vec<SimChoice>,
    pub sim_default: Option<i64>,
    pub sim_for: Option<i64>,
    sim_picked: Option<(Option<u64>, Option<i64>)>,
    /// The Sources dialog is open.
    pub show_sources: bool,
    /// The pinned conversations (thread ids, from the settings).
    pub pinned: Vec<u64>,
    pinned_changed: bool,
    pick: Option<Thread>,
    want_older: bool,
    /// Load older: the first message shown, kept in place.
    anchor: Option<u64>,
    scroll_set: Option<f32>,
    scroll_to_msg: Option<u64>,
    hit: Option<u64>,
    compose_h: f32,
    /// The outbox entry picked (its client_ref).
    pub outbox_pick: Option<String>,
    /// An RCS chat answered by SMS.
    pub reply_by_sms: bool,
    /// The check strip's Send now takes the focus (once).
    check_focus: bool,
    /// What the companion offers: thumbnails (0.3.1), whole parts, a
    /// search of its store, opening a conversation on the phone (0.3.1).
    pub caps: Caps,
    /// MMS pictures by part id: asked, ready, or why not (an LRU of
    /// [`THUMBS_KEPT`] textures).
    thumbs: std::collections::HashMap<u64, ThumbState>,
    thumb_order: std::collections::VecDeque<u64>,
    /// Thumbnails asked for by the bubbles this frame: (part, whole).
    thumb_wants: std::cell::RefCell<Vec<(u64, bool)>>,
    /// The details pane (the thread header's i).
    pub details_open: bool,
    /// The whole phone searched: the query and its results.
    pub phone_found: Option<(String, Result<Vec<Message>, String>)>,
    pub phone_searching: bool,
    /// The open SMS conversation with the RCS messages of its number
    /// merged in (Google Messages' database or the chat copy), by date;
    /// empty when there are none.
    merged: Vec<Message>,
    /// The search over what was read, on a thread of its own.
    search_job: SearchJob,
    /// Bumped by every event that may change the lists (the search's copy
    /// of them made again).
    lists_gen: u64,
    /// The conversation list's row of the keyboard (its one stop of Tab),
    /// and the list's last scroll offset and height.
    conv_cursor: Option<u64>,
    conv_view: (f32, f32),
    /// The page too narrow for the list and the conversation side by side
    /// (this frame's).
    narrow: bool,
}

/// The conversation's least width beside the list; below it one column
/// at a time.
const THREAD_MIN_W: f32 = 360.0;

/// What the search looks through: a copy of the lists made once per
/// change of them (not per keystroke), shared with the search's thread.
struct SearchSrc {
    threads: Vec<Thread>,
    messages: Vec<(u64, String, u64)>,
    contacts: Vec<Contact>,
    /// The one-to-one conversations' numbers (made on the search's thread,
    /// once per copy).
    numbers: std::sync::OnceLock<buddy_messages::model::NumberSet>,
}

/// What a search found (each group capped).
#[derive(Clone, Default)]
struct SearchHits {
    threads: Vec<Thread>,
    msgs: Vec<(u64, String, u64)>,
    contacts: Vec<(String, String)>,
}

/// The lists' identity: a change of any of them makes a new copy.
type ListsFp = [usize; 7];

/// The search's thread and its answer (review 0.2.0 UI H1: never on the
/// GUI thread - with thousands of contacts and conversations a search
/// takes longer than a frame).
#[derive(Default)]
struct SearchJob {
    src: Option<(ListsFp, std::sync::Arc<SearchSrc>)>,
    /// The query (lower case) and lists last asked about.
    asked: Option<(String, ListsFp)>,
    rx: Option<crossbeam_channel::Receiver<(String, ListsFp, SearchHits)>>,
    /// The newest search's number: an older one still running stops.
    latest: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// The answer shown: its query, its lists, what it found.
    hits: Option<(String, ListsFp, SearchHits)>,
    /// When the newest search started (the spinner only after a moment).
    started: Option<std::time::Instant>,
}

/// The search proper (on its thread): the conversations by name, number
/// and last line, the open conversation's messages, the contacts without
/// a conversation - None when a newer search took over.
fn search_over(
    src: &SearchSrc,
    q: &str,
    latest: &std::sync::atomic::AtomicU64,
    n: u64,
) -> Option<SearchHits> {
    use std::sync::atomic::Ordering;
    let stale = || latest.load(Ordering::Relaxed) != n;
    let hit = |t: &str| t.to_lowercase().contains(q);
    let mut out = SearchHits::default();
    for (i, t) in src.threads.iter().enumerate() {
        if i % 512 == 0 && stale() {
            return None;
        }
        if hit(&t.title) || t.addresses.iter().any(|a| hit(a)) || hit(&t.snippet) {
            out.threads.push(t.clone());
            if out.threads.len() == 200 {
                break;
            }
        }
    }
    for (i, (id, body, date)) in src.messages.iter().enumerate() {
        if i % 512 == 0 && stale() {
            return None;
        }
        if hit(body) {
            out.msgs.push((*id, body.clone(), *date));
            if out.msgs.len() == 200 {
                break;
            }
        }
    }
    let numbers = src.numbers.get_or_init(|| {
        buddy_messages::model::NumberSet::new(
            src.threads
                .iter()
                .filter(|t| t.addresses.len() == 1)
                .map(|t| t.addresses[0].as_str()),
        )
    });
    let pick = |n: &String, norm: &String| {
        if norm.is_empty() {
            n.clone()
        } else {
            norm.clone()
        }
    };
    for (i, c) in src.contacts.iter().enumerate() {
        if i % 512 == 0 && stale() {
            return None;
        }
        if !(hit(&c.name) || c.numbers.iter().any(|(n, _, _)| hit(n))) {
            continue;
        }
        if c.numbers
            .iter()
            .any(|(n, norm, _)| numbers.contains(&pick(n, norm)))
        {
            continue;
        }
        if let Some((n, norm, _)) = c.numbers.first() {
            out.contacts.push((c.name.clone(), pick(n, norm)));
            if out.contacts.len() == 50 {
                break;
            }
        }
    }
    Some(out)
}

/// What the companion offers beside revision 5's basics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Caps {
    pub thumbnails: bool,
    pub part_data: bool,
    pub search: bool,
    pub open: bool,
}

/// An MMS picture's state.
pub enum ThumbState {
    Asked,
    Ready(egui::TextureHandle),
    /// Decoded, its texture made on the next frame.
    Decoded(crate::messages::Picture),
    Failed(String),
}

/// The MMS pictures kept as textures (per phone).
pub const THUMBS_KEPT: usize = 64;

impl Default for MessagesPane {
    fn default() -> Self {
        MessagesPane {
            handle: None,
            connected: false,
            detail: String::new(),
            threads: Vec::new(),
            selected: None,
            messages: Vec::new(),
            contacts: Vec::new(),
            outbox: Vec::new(),
            corrupt: Vec::new(),
            to: String::new(),
            text: String::new(),
            confirm: None,
            pending: None,
            outbox_dir: None,
            forget: None,
            privacy: false,
            cache: None,
            cache_not_now: None,
            cache_told: None,
            cache_view: None,
            allow_unpinned: buddy_companion::setup::test_unpinned(),
            adb_open: true,
            over_adb: false,
            accept: None,
            untrusted: None,
            missing: Vec::new(),
            granting: Vec::new(),
            grant_note: None,
            granted_some: false,
            view: View::Threads,
            notice: None,
            errors: Vec::new(),
            companion: None,
            loading_threads: false,
            loading_contacts: false,
            loading_messages: false,
            threads_more: false,
            contacts_total: None,
            older: None,
            source: Source::Phone,
            src_threads: Vec::new(),
            stats: None,
            stats_error: None,
            loading_stats: false,
            show_why: false,
            chats: Vec::new(),
            chats_error: None,
            loading_chats: false,
            rcs: None,
            rcs_error: None,
            loading_rcs: false,
            rcs_ask: false,
            send_check_known: true,
            enter_sends: true,
            phone_hash: String::new(),
            search: String::new(),
            focus_search: false,
            composing: false,
            to_input: String::new(),
            focus_to: false,
            sims: Vec::new(),
            sim_default: None,
            sim_for: None,
            sim_picked: None,
            show_sources: false,
            pinned: Vec::new(),
            pinned_changed: false,
            pick: None,
            want_older: false,
            anchor: None,
            scroll_set: None,
            scroll_to_msg: None,
            hit: None,
            compose_h: 96.0,
            outbox_pick: None,
            reply_by_sms: false,
            check_focus: false,
            caps: Caps::default(),
            thumbs: std::collections::HashMap::new(),
            thumb_order: std::collections::VecDeque::new(),
            thumb_wants: std::cell::RefCell::new(Vec::new()),
            details_open: false,
            phone_found: None,
            phone_searching: false,
            merged: Vec::new(),
            search_job: SearchJob::default(),
            lists_gen: 0,
            conv_cursor: None,
            conv_view: (0.0, 0.0),
            narrow: false,
        }
    }
}

impl MessagesPane {
    pub fn start(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        if self.handle.is_none() {
            let trust = buddy_companion::setup::Trust {
                allow_unpinned: self.allow_unpinned,
                allow_debug: false,
                accept: self.accept,
            };
            let (cache, not_now) = match &self.cache {
                Some(c) => (c.clone(), self.cache_not_now.clone()),
                None => (
                    buddy_cache::Cache::disabled(
                        std::path::PathBuf::new(),
                        "no cache in this window",
                    ),
                    Some("no cache in this window".to_owned()),
                ),
            };
            self.cache_told = Some(not_now.clone());
            self.handle = Some(messages::start(
                jobs,
                key.clone(),
                dev.clone(),
                trust,
                cache,
                not_now,
            ));
        }
    }

    pub fn stop(&mut self) {
        self.handle = None;
        self.connected = false;
        self.pending = None;
        self.loading_threads = false;
        self.loading_contacts = false;
        self.loading_messages = false;
    }

    /// Everything read again (Reload, a permission granted); a worker
    /// that ended (an untrusted or impostor companion) is started again;
    /// while not connected the worker connects now (MR-M1).
    pub fn reload(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        let ended = match &self.handle {
            None => return self.start(jobs, key, dev),
            Some(h) => matches!(
                h.cmds.try_send(MsgCmd::Reload),
                Err(crossbeam_channel::TrySendError::Disconnected(_))
            ),
        };
        if ended {
            self.stop();
            self.start(jobs, key, dev);
        }
    }

    /// The permission's grant answered (`what`: "Grant READ_SMS"): on
    /// success its card goes, its errors with it, and once no grant is
    /// open the lists are read again - no "connect again" (MR-M1). A
    /// refusal is said in the card.
    pub fn granted(
        &mut self,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: Option<&Device>,
        what: &str,
        result: &Result<String, String>,
    ) {
        let perm = what.strip_prefix("Grant ").unwrap_or(what).to_owned();
        self.granting.retain(|p| *p != perm);
        match result {
            Ok(t) => {
                self.missing.retain(|(_, p)| *p != perm);
                self.errors.retain(|(_, e)| !e.contains(&perm));
                if self
                    .notice
                    .as_ref()
                    .is_some_and(|(n, err)| *err && n.contains(&perm))
                {
                    self.notice = None;
                }
                self.granted_some = true;
                // (said in the card while others are missing; else the
                // tab's notice says it)
                self.grant_note =
                    (!self.missing.is_empty()).then(|| (format!("{what}: {t}"), false));
            }
            Err(e) => self.grant_note = Some((format!("{what}: {e}"), true)),
        }
        if self.granting.is_empty()
            && std::mem::take(&mut self.granted_some)
            && let Some(dev) = dev
            && self.handle.is_some()
        {
            self.reload(jobs, key, dev);
            self.notice = Some(("Granted: the conversations are read again".into(), false));
        }
    }

    /// A request worked: its old error goes (MR-L2).
    fn worked(&mut self, what: &str) {
        self.errors.retain(|(w, _)| w != what);
        let prefix = format!("{what}: ");
        if self
            .notice
            .as_ref()
            .is_some_and(|(n, err)| *err && n.starts_with(&prefix))
        {
            self.notice = None;
        }
    }

    /// A conversation opened: its newest messages asked for (the chat
    /// copy's and Google Messages' are here already).
    fn open_thread(&mut self, t: &Thread) {
        self.drop_check();
        self.selected = Some(t.id);
        self.composing = false;
        self.reply_by_sms = false;
        self.hit = None;
        self.merged.clear();
        self.messages.clear();
        self.older = None;
        self.to = t.addresses.join(", ");
        match self.source {
            Source::Phone => {
                if self.cmd(MsgCmd::Messages(t.id)) {
                    self.loading_messages = true;
                }
            }
            Source::ChatCopy => {
                self.loading_messages = false;
                self.messages = buddy_messages::chats::messages(&self.chats, t.id);
            }
            Source::Root => {
                self.loading_messages = false;
                if let Some(b) = &self.rcs {
                    self.messages = b.messages(t.id);
                }
            }
        }
    }

    /// Another source picked: its conversations shown, nothing opened; the
    /// chat copy read when it is picked (each time: it grows).
    pub fn set_source(&mut self, s: Source) {
        if self.source == s && s != Source::ChatCopy {
            return;
        }
        if self.source != s {
            self.drop_check();
            self.selected = None;
            self.messages.clear();
            self.older = None;
            self.loading_messages = false;
            if let Some(h) = &self.handle {
                let _ = h.send(MsgCmd::Close);
            }
        }
        self.source = s;
        self.refresh_src_threads();
        if s == Source::ChatCopy && self.connected && !self.loading_chats && self.cmd(MsgCmd::Chats)
        {
            self.loading_chats = true;
        }
    }

    fn refresh_src_threads(&mut self) {
        self.src_threads = match self.source {
            Source::Phone => Vec::new(),
            Source::ChatCopy => buddy_messages::chats::threads(&self.chats),
            Source::Root => self
                .rcs
                .as_ref()
                .map(|b| {
                    b.threads
                        .iter()
                        .map(|t| {
                            let mut th = t.thread.clone();
                            // (what the conversation holds, in its row)
                            if th.snippet.is_empty() {
                                th.snippet =
                                    format!("{} SMS, {} MMS, {} chat", t.sms, t.mms, t.rcs);
                            }
                            th
                        })
                        .collect()
                })
                .unwrap_or_default(),
        };
    }

    /// A number picked (a contact's): its conversation opened when there
    /// is one (the same number, as Android compares them), else a new
    /// message to it (MR-L1).
    pub fn open_number(&mut self, n: &str) {
        self.view = View::Threads;
        let t = self
            .threads
            .iter()
            .find(|t| t.addresses.len() == 1 && same_number(&t.addresses[0], n))
            .cloned();
        match t {
            Some(t) => self.open_thread(&t),
            None => {
                self.selected = None;
                self.messages.clear();
                self.older = None;
                self.loading_messages = false;
                self.to = n.to_owned();
                // (nothing to read again for a conversation not open; a
                // full queue only costs a reload)
                if let Some(h) = &self.handle {
                    let _ = h.send(MsgCmd::Close);
                }
            }
        }
    }

    /// A page of a conversation into what is shown (oldest first).
    fn page(&mut self, page: Vec<Message>, part: Part, older: Option<Before>) {
        match part {
            Part::Open => {
                self.messages = page;
                self.older = older;
            }
            Part::Older => {
                // (the page before the oldest shown; one already shown is
                // not shown twice)
                let first = self.messages.first().map(Before::of);
                let mut p: Vec<Message> = page
                    .into_iter()
                    .filter(|m| first.as_ref().is_none_or(|f| Before::of(m).key() < f.key()))
                    .collect();
                p.append(&mut self.messages);
                self.messages = p;
                self.older = older;
            }
            Part::Refresh => {
                // the newest page again: the older pages shown are kept
                // when they meet it, else it stands alone
                let Some(first) = page.first().map(Before::of) else {
                    self.messages = page;
                    self.older = older;
                    return;
                };
                let meets = self
                    .messages
                    .last()
                    .is_some_and(|m| Before::of(m).key() >= first.key());
                if meets && self.messages.len() > page.len() {
                    let mut kept: Vec<Message> = self
                        .messages
                        .drain(..)
                        .filter(|m| Before::of(m).key() < first.key())
                        .collect();
                    kept.extend(page);
                    self.messages = kept;
                } else {
                    self.messages = page;
                    self.older = older;
                }
            }
        }
        if self.messages.len() > messages::MESSAGES_CAP {
            let cut = self.messages.len() - messages::MESSAGES_CAP;
            self.messages.drain(..cut);
            self.older = None;
        }
    }

    /// To the worker; false (and said) when it can't take it now.
    fn cmd(&mut self, c: MsgCmd) -> bool {
        let ok = self.handle.as_ref().is_some_and(|h| h.send(c));
        if !ok {
            self.notice = Some((
                "The messages worker is busy or stopped: nothing was done, try again".into(),
                true,
            ));
        }
        ok
    }

    pub fn event(&mut self, ev: MsgEvent) {
        // (a picture, a loading mark or the phone's search changes no
        // list the search looks through)
        if !matches!(
            ev,
            MsgEvent::Thumb { .. } | MsgEvent::Loading(_) | MsgEvent::Found { .. }
        ) {
            self.lists_gen += 1;
        }
        self.event_inner(ev);
        self.remerge();
    }

    fn lists_fp(&self) -> ListsFp {
        [
            self.lists_gen as usize,
            self.threads.as_ptr() as usize,
            self.threads.len(),
            self.messages.as_ptr() as usize,
            self.messages.len(),
            self.contacts.as_ptr() as usize,
            self.contacts.len(),
        ]
    }

    /// The search's answer for `q` (lower case), asked of its thread when
    /// the query or the lists changed; meanwhile the last answer (for an
    /// older query) and since when a newer one is on its way.
    fn search_hits(
        &mut self,
        ctx: &egui::Context,
        q: &str,
    ) -> (Option<SearchHits>, Option<std::time::Instant>) {
        use std::sync::atomic::Ordering;
        let fp = self.lists_fp();
        let job = &mut self.search_job;
        if let Some(rx) = &job.rx {
            while let Ok((aq, afp, hits)) = rx.try_recv() {
                job.hits = Some((aq, afp, hits));
            }
        }
        let fresh = job
            .asked
            .as_ref()
            .is_some_and(|(aq, afp)| aq == q && *afp == fp);
        if !fresh {
            if job.src.as_ref().is_none_or(|(sfp, _)| *sfp != fp) {
                let src = SearchSrc {
                    threads: self.threads.clone(),
                    messages: self
                        .messages
                        .iter()
                        .map(|m| (m.id, m.body.clone(), m.date))
                        .collect(),
                    contacts: self.contacts.clone(),
                    numbers: std::sync::OnceLock::new(),
                };
                job.src = Some((fp, std::sync::Arc::new(src)));
            }
            let src = job.src.as_ref().map(|(_, s)| s.clone()).unwrap_or_else(|| {
                std::sync::Arc::new(SearchSrc {
                    threads: Vec::new(),
                    messages: Vec::new(),
                    contacts: Vec::new(),
                    numbers: std::sync::OnceLock::new(),
                })
            });
            let n = job.latest.fetch_add(1, Ordering::Relaxed) + 1;
            let latest = job.latest.clone();
            let (tx, rx) = crossbeam_channel::bounded(1);
            let (query, ctx) = (q.to_owned(), ctx.clone());
            let spawned = std::thread::Builder::new()
                .name("msg-search".into())
                .spawn(move || {
                    if let Some(hits) = search_over(&src, &query, &latest, n) {
                        let _ = tx.send((query, fp, hits));
                        ctx.request_repaint();
                    }
                });
            job.asked = Some((q.to_owned(), fp));
            job.rx = spawned.is_ok().then_some(rx);
            job.started = Some(std::time::Instant::now());
        }
        let done = job
            .hits
            .as_ref()
            .is_some_and(|(hq, hfp, _)| hq == q && *hfp == fp);
        let since = if done { None } else { job.started };
        (job.hits.as_ref().map(|(_, _, h)| h.clone()), since)
    }

    /// Whether the search shown is the answer to the query typed (for the
    /// tests: the search runs on a thread of its own).
    #[doc(hidden)]
    pub fn search_settled(&self) -> bool {
        let q = self.search.trim().to_lowercase();
        self.search_job
            .hits
            .as_ref()
            .is_some_and(|(hq, hfp, _)| *hq == q && *hfp == self.lists_fp())
    }

    /// The open SMS conversation and the RCS messages of its number (the
    /// root read or the chat copy, when one was turned on), merged by date:
    /// a person's conversation reads as one, whichever way it went.
    fn remerge(&mut self) {
        self.merged.clear();
        if self.source != Source::Phone {
            return;
        }
        let Some(t) = self.open_thread_ref().cloned() else {
            return;
        };
        if t.addresses.len() != 1 {
            return;
        }
        let number = &t.addresses[0];
        let mut extra: Vec<Message> = Vec::new();
        if let Some(b) = &self.rcs {
            for th in &b.threads {
                if th.thread.addresses.len() == 1 && same_number(&th.thread.addresses[0], number) {
                    extra.extend(
                        b.messages(th.thread.id)
                            .into_iter()
                            .filter(|m| m.kind == "rcs"),
                    );
                }
            }
        }
        // (the chat copy knows a conversation by the name its notification
        // showed: the same name as the SMS conversation's)
        for th in buddy_messages::chats::threads(&self.chats) {
            let same = if th.addresses.is_empty() {
                !t.title.is_empty() && th.title == t.title
            } else {
                th.addresses.len() == 1 && same_number(&th.addresses[0], number)
            };
            if same {
                extra.extend(buddy_messages::chats::messages(&self.chats, th.id));
            }
        }
        if extra.is_empty() {
            return;
        }
        let mut all = self.messages.clone();
        all.extend(extra);
        all.sort_by_key(|m| m.date);
        self.merged = all;
    }

    /// The messages the thread shows: the conversation's, with its RCS
    /// messages merged in when there are some.
    fn view_msgs(&self) -> &[Message] {
        if self.merged.is_empty() {
            &self.messages
        } else {
            &self.merged
        }
    }

    fn event_inner(&mut self, ev: MsgEvent) {
        match ev {
            MsgEvent::State { connected, detail } => {
                self.connected = connected;
                self.detail = detail;
                if !connected {
                    self.loading_threads = false;
                    self.loading_contacts = false;
                    self.loading_messages = false;
                }
            }
            MsgEvent::Loading(l) => match l {
                Load::Threads => self.loading_threads = true,
                Load::Contacts => self.loading_contacts = true,
                Load::Stats => self.loading_stats = true,
                Load::Chats => self.loading_chats = true,
                Load::Rcs => self.loading_rcs = true,
                Load::Messages(t) => {
                    if Some(t) == self.selected {
                        self.loading_messages = true;
                    }
                }
            },
            MsgEvent::Threads { list, done, more } => {
                self.threads = list;
                self.loading_threads = !done;
                self.threads_more = more;
                self.worked("Threads");
            }
            MsgEvent::Messages {
                thread,
                page,
                part,
                older,
            } => {
                if Some(thread) == self.selected {
                    self.page(page, part, older);
                    self.loading_messages = false;
                    self.worked("Messages");
                }
            }
            MsgEvent::Contacts { list, done, total } => {
                self.contacts = list;
                self.loading_contacts = !done;
                self.contacts_total = total;
                self.worked("Contacts");
            }
            MsgEvent::Outbox { entries, corrupt } => {
                self.outbox = entries;
                if !corrupt.is_empty() {
                    self.corrupt = corrupt;
                }
            }
            MsgEvent::Queued {
                client_ref,
                recipients,
                text,
            } => {
                // the send is on disk: now the compose box may go
                if self.pending.as_deref() == Some(client_ref.as_str())
                    && text == self.text
                    && recipients == parse_recipients(&self.to)
                {
                    self.text.clear();
                }
            }
            MsgEvent::OutboxAt(d) => self.outbox_dir = Some(d),
            MsgEvent::Companion(c) => self.companion = c,
            MsgEvent::Untrusted(d) => self.untrusted = Some(d),
            MsgEvent::Permission {
                package,
                permission,
            } => {
                if !self.missing.iter().any(|(_, p)| *p == permission) {
                    self.missing.push((package, permission));
                }
            }
            MsgEvent::Stats(r) => {
                self.loading_stats = false;
                match r {
                    Ok(s) => {
                        // (RCS likely: said at once, not behind a click)
                        if s.rcs_likely() && self.stats.is_none() {
                            self.show_why = true;
                        }
                        self.stats = Some(*s);
                        self.stats_error = None;
                    }
                    Err(e) => self.stats_error = Some(e),
                }
            }
            MsgEvent::Chats(r) => {
                self.loading_chats = false;
                match r {
                    Ok(c) => {
                        self.chats = c;
                        self.chats_error = None;
                    }
                    Err(e) => self.chats_error = Some(e),
                }
                if self.source == Source::ChatCopy {
                    self.refresh_src_threads();
                    if let Some(t) = self.selected {
                        self.messages = buddy_messages::chats::messages(&self.chats, t);
                    }
                }
            }
            MsgEvent::Rcs(r) => {
                self.loading_rcs = false;
                match r {
                    Ok(b) => {
                        self.rcs = Some(b);
                        self.rcs_error = None;
                        self.set_source(Source::Root);
                    }
                    Err(e) => self.rcs_error = Some(e),
                }
            }
            MsgEvent::Sims(list) => self.sims = list,
            MsgEvent::Cache(v) => self.cache_view = Some(v),
            MsgEvent::Caps {
                thumbnails,
                part_data,
                search,
                open,
            } => {
                self.caps = Caps {
                    thumbnails,
                    part_data,
                    search,
                    open,
                }
            }
            MsgEvent::Thumb { part_id, result } => {
                let st = match result {
                    Ok(pic) => ThumbState::Decoded(pic),
                    Err(e) => ThumbState::Failed(e),
                };
                self.thumbs.insert(part_id, st);
                self.thumb_order.retain(|x| *x != part_id);
                self.thumb_order.push_back(part_id);
                while self.thumb_order.len() > THUMBS_KEPT {
                    if let Some(old) = self.thumb_order.pop_front() {
                        self.thumbs.remove(&old);
                    }
                }
            }
            MsgEvent::Found { query, result } => {
                self.phone_searching = false;
                self.phone_found = Some((query, result));
            }
            MsgEvent::SendEnded(client_ref) => {
                if self.pending.as_deref() == Some(client_ref.as_str()) {
                    self.pending = None;
                }
            }
            MsgEvent::Done(what, r) => match r {
                Ok(t) => self.notice = Some((format!("{what}: {t}"), false)),
                Err(e) => {
                    match what.as_str() {
                        "Threads" => self.loading_threads = false,
                        "Contacts" => self.loading_contacts = false,
                        "Messages" => self.loading_messages = false,
                        _ => {}
                    }
                    let text = format!("{what}: {e}");
                    // (one error a request, the newest; a few at most)
                    self.errors.retain(|(w, _)| *w != what);
                    self.errors.push((what, text.clone()));
                    if self.errors.len() > 4 {
                        self.errors.remove(0);
                    }
                    self.notice = Some((text, true));
                }
            },
        }
    }

    /// The one way a send starts: a question first.
    pub fn ask_send(&mut self, recipients: Vec<String>, text: String, again: Option<String>) {
        if recipients.is_empty() || text.trim().is_empty() {
            self.notice = Some(("Who to, and what?".into(), true));
            return;
        }
        if again.is_none() && self.pending.is_some() {
            self.notice = Some((
                "The last send is still being written: wait for it".into(),
                true,
            ));
            return;
        }
        self.confirm = Some(Confirm {
            recipients,
            text,
            again,
            client_ref: buddy_companion::auth::client_ref(),
        });
        self.check_focus = true;
    }

    /// The send check put away unanswered (another conversation, a new
    /// message, another source or list): the question belongs to the
    /// conversation it was asked in, never to the next one (review 0.2.0
    /// UI M1). The text stays in the box.
    fn drop_check(&mut self) {
        self.confirm = None;
        self.check_focus = false;
    }

    #[doc(hidden)]
    pub fn forget_for_tests(&mut self, client_ref: &str) {
        self.cmd(MsgCmd::Forget(client_ref.to_owned()));
    }

    /// The question answered yes. A new send stays pending (Send off)
    /// until the worker is done with it; a second yes meanwhile does
    /// nothing, and the worker refuses the same client_ref twice anyway.
    pub fn confirm_yes(&mut self) {
        let Some(c) = self.confirm.take() else { return };
        match c.again {
            Some(r) => {
                self.cmd(MsgCmd::SendAgain(r));
            }
            None => {
                if self.pending.is_some() {
                    return;
                }
                let r = c.client_ref.clone();
                let sub_id = self.sub_id();
                if self.cmd(MsgCmd::Send {
                    client_ref: c.client_ref,
                    recipients: c.recipients,
                    text: c.text,
                    sub_id,
                }) {
                    self.pending = Some(r);
                }
            }
        }
    }

    fn num(&self, n: &str) -> String {
        if self.privacy {
            masked_number(n)
        } else {
            n.to_owned()
        }
    }

    fn body(&self, t: &str) -> String {
        if self.privacy {
            "•••".into()
        } else {
            t.to_owned()
        }
    }

    /// A contact's name: hidden in privacy mode.
    fn name(&self, n: &str) -> String {
        self.body(n)
    }

    /// A free text that may name a number (a notice, a note, a reason).
    fn said(&self, t: &str) -> String {
        if self.privacy {
            masked_numbers_in(t)
        } else {
            t.to_owned()
        }
    }

    /// A picture's state (the tests): "asked", "decoded", "ready",
    /// "failed: why", or None when never asked.
    #[doc(hidden)]
    pub fn thumb_state(&self, part: u64) -> Option<String> {
        self.thumbs.get(&part).map(|s| match s {
            ThumbState::Asked => "asked".into(),
            ThumbState::Decoded(_) => "decoded".into(),
            ThumbState::Ready(_) => "ready".into(),
            ThumbState::Failed(e) => format!("failed: {e}"),
        })
    }

    /// New message (Ctrl+N): the right side becomes a new conversation
    /// with a To field of chips.
    pub fn new_message(&mut self) {
        self.drop_check();
        self.view = View::Threads;
        self.selected = None;
        self.messages.clear();
        self.older = None;
        self.loading_messages = false;
        self.to.clear();
        self.to_input.clear();
        self.composing = true;
        self.focus_to = true;
        if let Some(h) = &self.handle {
            let _ = h.send(MsgCmd::Close);
        }
    }

    /// The conversation open now (the source's list).
    fn open_thread_ref(&self) -> Option<&Thread> {
        let id = self.selected?;
        let list = if self.source == Source::Phone {
            &self.threads
        } else {
            &self.src_threads
        };
        list.iter().find(|t| t.id == id)
    }

    /// Whether the send check may be left out for this send: only when the
    /// setting says so, for a reply (not "Send again") to the one number of
    /// a known one-to-one conversation of Android's store. Groups and new
    /// numbers always ask (0.2.0, the user's decision).
    pub fn may_skip_check(&self, c: &Confirm) -> bool {
        if self.send_check_known || c.again.is_some() || c.recipients.len() != 1 {
            return false;
        }
        if self.source != Source::Phone {
            return false;
        }
        self.open_thread_ref().is_some_and(|t| {
            t.addresses.len() == 1 && same_number(&t.addresses[0], &c.recipients[0])
        })
    }

    /// The compose box's send (Enter or the Send button): the one question
    /// (the check strip) - or, for a known one-to-one conversation with the
    /// check switched off, the same path answered yes at once.
    pub fn send_from_compose(&mut self) {
        self.ask_send(parse_recipients(&self.to), self.text.clone(), None);
        if let Some(c) = &self.confirm
            && self.may_skip_check(c)
        {
            self.confirm_yes();
        }
    }

    /// The page header's tools (right to left: the primary last): New
    /// message, Reload, Sources, the privacy switch.
    pub fn header_tools(&mut self, ui: &mut Ui) -> Option<HeaderOut> {
        let mut out = None;
        // (what fits, from the right; the rest in the … menu, the phone's
        // name keeping some room - review 0.2.0 UI M2)
        let room = ui.available_width() - 140.0;
        let level = if room >= 440.0 {
            3
        } else if room >= 330.0 {
            2
        } else if room >= 220.0 {
            1
        } else {
            0
        };
        let new = if level >= 1 {
            kit::primary_icon_button(ui, true, Icon::Plus, "New message")
        } else {
            kit::icon_button(ui, Icon::Plus, "New message")
        };
        if new.on_hover_text("Write to anyone (Ctrl+N)").clicked() {
            out = Some(HeaderOut::New);
        }
        let (icon_name, what) = if self.handle.is_none() {
            ("Connect to the companion", HeaderOut::Connect)
        } else if self.connected {
            (
                "Reload: the conversations, the contacts and the open conversation",
                HeaderOut::Reload,
            )
        } else {
            ("Connect now", HeaderOut::Reload)
        };
        let sources_tip = "Where the messages come from: SMS and MMS, and RCS (opt in)";
        if level == 3 {
            if kit::icon_button(ui, Icon::Refresh, icon_name).clicked() {
                out = Some(what);
            }
            if ui
                .button(kit::medium("Sources"))
                .on_hover_text(sources_tip)
                .clicked()
            {
                out = Some(HeaderOut::Sources);
            }
        } else {
            let more = kit::icon_button(ui, Icon::More, "More of Messages");
            egui::Popup::menu(&more)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| {
                    ui.set_min_width(220.0);
                    if kit::icon_text_button(ui, Icon::Refresh, "Reload")
                        .on_hover_text(icon_name)
                        .clicked()
                    {
                        out = Some(what);
                        ui.close();
                    }
                    if ui.button("Sources…").on_hover_text(sources_tip).clicked() {
                        out = Some(HeaderOut::Sources);
                        ui.close();
                    }
                    if level == 0 {
                        kit::switch(ui, &mut self.privacy, "Privacy mode")
                            .on_hover_text("Hides numbers, names and texts in Messages");
                    }
                });
        }
        if level >= 1 {
            kit::switch(ui, &mut self.privacy, "Privacy mode")
                .on_hover_text("Hides numbers, names and texts in Messages");
        } else if self.privacy {
            // (the switch in the menu: its state still in sight)
            let p = kit::pal(ui);
            let r = kit::icon(ui, Icon::EyeOff, p.ink_2);
            r.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Image, true, "Privacy mode is on")
            });
            r.on_hover_text("Privacy mode is on (the … menu turns it off)");
        }
        // (privacy mode switched on here: the cache blocked in this very
        // frame, not the next - review cache-030, C1)
        self.block_cache_now();
        out
    }

    /// What the header's tools asked for.
    pub fn header_action(&mut self, o: HeaderOut, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        match o {
            HeaderOut::New => self.new_message(),
            HeaderOut::Connect => self.start(jobs, key, dev),
            HeaderOut::Reload => self.reload(jobs, key, dev),
            HeaderOut::Sources => self.show_sources = true,
        }
    }

    pub fn ui(
        &mut self,
        ui: &mut Ui,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        st: &mut crate::settings::Settings,
    ) {
        // (the phone's pinned conversations and SIM choices, from the
        // settings: ids only)
        self.pinned = st.pinned.get(&self.phone_hash).cloned().unwrap_or_default();
        self.sim_default = st.sims.get(&format!("{}:", self.phone_hash)).copied();
        self.sim_for = self
            .selected
            .and_then(|t| st.sims.get(&format!("{}:{t}", self.phone_hash)).copied());
        if let Some(d) = self.untrusted.clone()
            && self.accept != buddy_companion::setup::digest_bytes(&d)
        {
            // (review 1, M3: one build, one phone, this run - never saved)
            if kit::banner(
                ui,
                Banner::Warn,
                &format!(
                    "The companion on this phone is not a released build. SHA-256: {d}. \
                     Accept it only if you built it yourself or know who did: whoever made it \
                     reads and sends this phone's messages."
                ),
                &["Accept this build for this phone until the program ends"],
                false,
            )
            .is_some()
            {
                self.accept = buddy_companion::setup::digest_bytes(&d);
                self.stop();
                self.start(jobs, key, dev);
            }
        }
        privacy_banner(ui, &mut self.privacy);
        self.cache_strip(ui);
        self.notice_line(ui);
        self.missing_card(ui, jobs, key, dev);
        if !self.corrupt.is_empty() {
            kit::banner(
                ui,
                Banner::Bad,
                &format!(
                    "{} outbox file(s) could not be read and were set aside (.corrupt).",
                    self.corrupt.len()
                ),
                &[],
                false,
            );
        }
        if self.handle.is_none() && self.threads.is_empty() {
            if kit::empty_state(
                ui,
                Icon::Companion,
                "The companion is not connected",
                "Messages are read through the companion app on the phone. Connect to the companion to see the conversations.",
                Some("Connect to the companion"),
            ) {
                self.start(jobs, key, dev);
            }
            self.dialogs(ui.ctx());
            return;
        }
        self.source_note(ui);
        self.panes(ui);
        self.apply_pick();
        // (the choices kept: pinned conversations, SIMs)
        if self.pinned_changed {
            self.pinned_changed = false;
            if self.pinned.is_empty() {
                st.pinned.remove(&self.phone_hash);
            } else {
                st.pinned
                    .insert(self.phone_hash.clone(), self.pinned.clone());
            }
        }
        if let Some((thread, sub)) = self.sim_picked.take() {
            let k = match thread {
                Some(t) => format!("{}:{t}", self.phone_hash),
                None => format!("{}:", self.phone_hash),
            };
            match sub {
                Some(s) => {
                    st.sims.insert(k, s);
                }
                None => {
                    st.sims.remove(&k);
                }
            }
        }
        self.dialogs(ui.ctx());
    }

    /// The two panes: the list (Chats, Contacts, Outbox; the search; the
    /// diagnostics) and the conversation (or a new message, or an outbox
    /// entry explained).
    fn panes(&mut self, ui: &mut Ui) {
        // (a little short of the page: no scroll bar of the page's own, which
        // would narrow the panes under their right edge)
        let h = (ui.available_height() - 12.0).max(320.0);
        let w = ui.available_width();
        let list_w = if w < 900.0 { 280.0 } else { 336.0 };
        let p = kit::pal(ui);
        // (too narrow for both - a small window, a large scale: the list
        // or the conversation, with a way back - review 0.2.0 UI M2)
        self.narrow = w < list_w + 17.0 + THREAD_MIN_W;
        if self.narrow {
            let thread_side = self.selected.is_some()
                || self.composing
                || (self.view == View::Outbox && self.outbox_pick.is_some());
            ui.allocate_ui_with_layout(
                egui::vec2(w, h),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_min_size(egui::vec2(w, h));
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if !thread_side {
                        self.list_column(ui, h);
                    } else if self.view == View::Outbox && self.outbox_pick.is_some() {
                        self.back_row(ui);
                        self.outbox_detail(ui);
                    } else {
                        self.thread_column(ui, h);
                    }
                },
            );
            return;
        }
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.allocate_ui_with_layout(
                egui::vec2(list_w, h),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_min_size(egui::vec2(list_w, h));
                    ui.spacing_mut().item_spacing.x = 8.0;
                    self.list_column(ui, h);
                },
            );
            let (sep, _) = ui.allocate_exact_size(egui::vec2(1.0, h), egui::Sense::hover());
            ui.painter().vline(
                sep.center().x,
                sep.y_range(),
                egui::Stroke::new(1.0, p.rule),
            );
            let rw = ui.available_width();
            ui.allocate_ui_with_layout(
                egui::vec2(rw, h),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_min_size(egui::vec2(rw, h));
                    ui.spacing_mut().item_spacing.x = 8.0;
                    egui::Frame::new()
                        .inner_margin(egui::Margin {
                            left: 16,
                            right: 0,
                            top: 0,
                            bottom: 0,
                        })
                        .show(ui, |ui| {
                            if self.view == View::Outbox && self.outbox_pick.is_some() {
                                self.outbox_detail(ui);
                            } else {
                                self.thread_column(ui, h);
                            }
                        });
                },
            );
        });
    }

    /// "Back to the list" (a narrow window shows one column at a time).
    fn back_row(&mut self, ui: &mut Ui) {
        if kit::icon_text_button(ui, Icon::Left, "Back to the list").clicked() {
            self.back_to_list();
        }
    }

    /// The list again (a narrow window): the conversation, the new message
    /// or the outbox entry put away.
    fn back_to_list(&mut self) {
        self.drop_check();
        self.outbox_pick = None;
        if self.selected.is_some() || self.composing {
            self.selected = None;
            self.composing = false;
            self.messages.clear();
            self.merged.clear();
            self.older = None;
            self.loading_messages = false;
            if let Some(h) = &self.handle {
                let _ = h.send(MsgCmd::Close);
            }
        }
    }

    /// The conversations and the thread in one view (the tests' entry and
    /// the page's body).
    pub fn threads_view(&mut self, ui: &mut Ui) {
        self.panes(ui);
        self.apply_pick();
    }

    fn apply_pick(&mut self) {
        if let Some(t) = self.pick.take() {
            self.composing = false;
            self.open_thread(&t);
        }
        if std::mem::take(&mut self.want_older)
            && let (Some(thread), Some(before)) = (self.selected, self.older.clone())
            && self.cmd(MsgCmd::Older { thread, before })
        {
            self.loading_messages = true;
            // (the place is kept: the first message shown stays where it
            // is once the page arrives)
            self.anchor = self.messages.first().map(|m| m.id);
        }
    }

    /// The left column: the segmented view, the search, the list, the
    /// diagnostics line.
    fn list_column(&mut self, ui: &mut Ui, h: f32) {
        let open: usize = self.open_outbox().len();
        let mut v = self.view;
        let outbox_label = format!("Outbox {open}");
        let mut choices: Vec<(View, &str)> =
            vec![(View::Threads, "Chats"), (View::Contacts, "Contacts")];
        if open > 0 || self.view == View::Outbox {
            choices.push((View::Outbox, outbox_label.as_str()));
        }
        ui.add_space(2.0);
        if kit::segmented(ui, "msg-view", &mut v, &choices) {
            if v != self.view {
                self.drop_check();
            }
            self.view = v;
            if v == View::Contacts
                && self.contacts.is_empty()
                && !self.loading_contacts
                && self.connected
                && self.cmd(MsgCmd::Contacts)
            {
                self.loading_contacts = true;
            }
        }
        ui.add_space(kit::SPACE[2]);
        self.search_field(ui);
        ui.add_space(kit::SPACE[1]);
        let diag_h = 96.0;
        let list_h = (h - 120.0 - diag_h).max(120.0);
        ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width(), list_h),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_min_height(list_h);
                match self.view {
                    View::Threads if !self.search.trim().is_empty() && !self.privacy => {
                        self.search_results(ui)
                    }
                    View::Threads => self.conversation_list(ui),
                    View::Contacts => self.contacts_view(ui),
                    View::Outbox => self.outbox_list(ui),
                }
            },
        );
        kit::hairline(ui);
        self.diagnostics(ui);
    }

    /// The search field (Ctrl+F): names, numbers and texts of what was
    /// read; off in privacy mode (results would show texts).
    fn search_field(&mut self, ui: &mut Ui) {
        let p = kit::pal(ui);
        ui.horizontal(|ui| {
            kit::icon(ui, Icon::Search, p.muted);
            let hint = if self.privacy {
                "Search is off in privacy mode"
            } else {
                "Search names, numbers, texts"
            };
            // (privacy mode: the field is off and empty - what was typed is
            // kept for later, never shown)
            let mut off = String::new();
            let text = if self.privacy {
                &mut off
            } else {
                &mut self.search
            };
            let r = ui.add_enabled(
                !self.privacy,
                egui::TextEdit::singleline(text)
                    .hint_text(hint)
                    .desired_width(ui.available_width() - 4.0),
            );
            let r = r.on_hover_text("Search (Ctrl+F); Esc clears it");
            if std::mem::take(&mut self.focus_search) {
                r.request_focus();
            }
            if r.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.search.clear();
            }
        });
    }

    /// The search over what was read (the conversations' names, numbers
    /// and last lines, the open conversation's messages, the contacts):
    /// on a thread of its own, the last answer shown until the new one is
    /// there - nothing read from the phone.
    fn search_results(&mut self, ui: &mut Ui) {
        let p = kit::pal(ui);
        let q = self.search.trim().to_lowercase();
        let (hits, searching) = self.search_hits(ui.ctx(), &q);
        let SearchHits {
            threads,
            msgs,
            contacts,
        } = hits.unwrap_or_default();
        ui.label(kit::meta(
            ui,
            format!(
                "Searched {} conversations and {} loaded messages.{}",
                self.threads.len(),
                self.messages.len(),
                if self.caps.search {
                    ""
                } else {
                    " Older messages on the phone are not searched."
                }
            ),
        ));
        let typed = self.search.trim().to_owned();
        if self.caps.search && self.connected {
            let label = if self.phone_searching {
                "Searching the phone…"
            } else {
                "Search the whole phone"
            };
            if ui
                .add_enabled(!self.phone_searching, egui::Button::new(label))
                .on_hover_text(
                    "The companion searches every SMS and MMS of the phone's store (not RCS)",
                )
                .clicked()
                && self.cmd(MsgCmd::SearchPhone(typed.clone()))
            {
                self.phone_searching = true;
            }
        }
        let on_phone: Option<Result<Vec<Message>, String>> = self
            .phone_found
            .as_ref()
            .filter(|(q, _)| q.trim() == typed)
            .map(|(_, r)| r.clone());
        egui::ScrollArea::vertical()
            .id_salt("msg-search")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if let Some(since) = searching {
                    kit::spinner(ui, Some(since), "Searching…");
                } else if threads.is_empty()
                    && msgs.is_empty()
                    && contacts.is_empty()
                    && on_phone.is_none()
                {
                    ui.label(kit::secondary(ui, "Nothing matches."));
                }
                match &on_phone {
                    Some(Ok(found)) => {
                        kit::group_label(ui, &format!("On the phone: {}", found.len()));
                        for m in found {
                            let (rect, r) = kit::list_row(ui, 48.0, false, &m.body);
                            let painter = ui.painter_at(rect);
                            let line = one_line(&m.body, 120);
                            let job = highlight(&line, &q, &p, ui.style());
                            let g = ui.painter().layout_job(job);
                            painter.galley(rect.left_top() + egui::vec2(12.0, 6.0), g, p.ink);
                            let who = self
                                .threads
                                .iter()
                                .find(|t| t.id == m.thread_id)
                                .map(|t| t.title.clone())
                                .unwrap_or_else(|| m.address.clone());
                            painter.text(
                                rect.left_bottom() + egui::vec2(12.0, -6.0),
                                egui::Align2::LEFT_BOTTOM,
                                format!("{who}  ·  {}", when_long(m.date)),
                                egui::FontId::proportional(11.0),
                                p.muted,
                            );
                            if r.clicked()
                                && let Some(t) =
                                    self.threads.iter().find(|t| t.id == m.thread_id).cloned()
                            {
                                self.pick = Some(t);
                                self.scroll_to_msg = Some(m.id);
                            }
                        }
                    }
                    Some(Err(e)) => {
                        ui.label(
                            egui::RichText::new(format!("The phone's search: {e}")).color(p.bad),
                        );
                    }
                    None => {}
                }
                if !threads.is_empty() {
                    kit::group_label(ui, "Conversations");
                    for t in &threads {
                        if self.conv_row(ui, t).clicked() {
                            self.pick = Some(t.clone());
                        }
                    }
                }
                if !msgs.is_empty() {
                    kit::group_label(ui, "Messages in this conversation");
                    for (id, body, date) in &msgs {
                        let (rect, r) = kit::list_row(ui, 48.0, false, body);
                        let painter = ui.painter_at(rect);
                        let line = one_line(body, 120);
                        let job = highlight(&line, &q, &p, ui.style());
                        let g = ui.painter().layout_job(job);
                        painter.galley(rect.left_top() + egui::vec2(12.0, 6.0), g, p.ink);
                        painter.text(
                            rect.left_bottom() + egui::vec2(12.0, -6.0),
                            egui::Align2::LEFT_BOTTOM,
                            when_long(*date),
                            egui::FontId::monospace(11.0),
                            p.muted,
                        );
                        if r.clicked() {
                            self.scroll_to_msg = Some(*id);
                        }
                    }
                }
                if !contacts.is_empty() {
                    kit::group_label(ui, "Contacts");
                    for (name, number) in &contacts {
                        let (rect, r) = kit::list_row(ui, 40.0, false, name);
                        ui.painter().text(
                            rect.left_center() + egui::vec2(12.0, 0.0),
                            egui::Align2::LEFT_CENTER,
                            format!("{name}  ·  No conversation yet"),
                            egui::FontId::proportional(14.0),
                            p.ink,
                        );
                        if r.clicked() {
                            self.open_number(number);
                            self.search.clear();
                        }
                    }
                }
            });
    }

    /// The conversation list: pinned on top, then recent; each row 64 pt
    /// with its avatar, name, time, last line, chips and unread count -
    /// only the rows in view are laid out.
    fn conversation_list(&mut self, ui: &mut Ui) {
        if let Some(t) = self.threads_state() {
            if self.loading_threads && self.threads.is_empty() && self.source == Source::Phone {
                ui.label(kit::secondary(ui, t));
                kit::skeleton_rows(ui, 6, CONV_ROW_H, true);
                return;
            }
            ui.add(egui::Label::new(kit::meta(ui, t)).wrap());
        }
        let list: Vec<Thread> = {
            let src = if self.source == Source::Phone {
                &self.threads
            } else {
                &self.src_threads
            };
            let mut pinned: Vec<Thread> = src
                .iter()
                .filter(|t| self.pinned.contains(&t.id))
                .cloned()
                .collect();
            let rest = src.iter().filter(|t| !self.pinned.contains(&t.id)).cloned();
            pinned.extend(rest);
            pinned
        };
        let n_pinned = list.iter().filter(|t| self.pinned.contains(&t.id)).count();
        // the keyboard (MESSAGES-UX 1.3, review 0.2.0 UI M4): the list is
        // one stop of Tab - its row under the cursor (else the open one,
        // else the first) - and the arrows, Page Up/Down, Home and End walk
        // it, scrolled along; Enter opens
        let at = |id: Option<u64>| id.and_then(|id| list.iter().position(|t| t.id == id));
        let mut cursor = at(self.conv_cursor).or(at(self.selected)).unwrap_or(0);
        let rh = CONV_ROW_H + ui.spacing().item_spacing.y;
        let focused = list
            .get(cursor)
            .map(|t| self.conv_row_id(t.id))
            .filter(|id| ui.memory(|m| m.has_focus(*id)));
        let page = (self.conv_view.1 / rh).floor().max(1.0) as usize;
        let mut sa = egui::ScrollArea::vertical()
            .id_salt("threads")
            .auto_shrink([false, false]);
        let mut focus_to = None;
        if let Some(to) = kit::list_keys(ui, focused, cursor, list.len(), page) {
            cursor = to;
            self.conv_cursor = Some(list[to].id);
            focus_to = Some(list[to].id);
            let (off, h) = self.conv_view;
            let (top, bottom) = (to as f32 * rh, to as f32 * rh + CONV_ROW_H);
            if top < off {
                sa = sa.vertical_scroll_offset(top);
            } else if bottom > off + h {
                sa = sa.vertical_scroll_offset((bottom - h).max(0.0));
            }
        }
        let out = sa.show_rows(ui, CONV_ROW_H, list.len(), |ui, range| {
            for (k, t) in list[range.clone()].iter().enumerate() {
                let i = range.start + k;
                let r = self.conv_row_in(ui, t, Some(i == cursor));
                if focus_to == Some(t.id) {
                    r.request_focus();
                }
                let r = if self.privacy {
                    r.on_hover_text("Hidden by privacy mode")
                } else if i < n_pinned {
                    r.on_hover_text("Pinned: right-click to unpin")
                } else {
                    r
                };
                if r.clicked() {
                    self.pick = Some(t.clone());
                    // (the keyboard goes on from the row clicked: it
                    // is the list's stop of Tab now)
                    self.conv_cursor = Some(t.id);
                }
                r.context_menu(|ui| {
                    let pinned = self.pinned.contains(&t.id);
                    if ui
                        .button(if pinned { "Unpin" } else { "Pin to the top" })
                        .clicked()
                    {
                        if pinned {
                            self.pinned.retain(|x| *x != t.id);
                        } else {
                            self.pinned.push(t.id);
                        }
                        self.pinned_changed = true;
                        ui.close();
                    }
                });
            }
        });
        self.conv_view = (out.state.clamped_offset().y, out.inner_rect.height());
    }

    /// A conversation row (64 pt): avatar (initials in a stable hue; two
    /// overlapped for a group; a neutral person in privacy mode), the name
    /// and time, the last line, the chips (Group, RCS, MMS) and the unread
    /// count. Named for a screen reader as "name, N new: line".
    fn conv_row(&self, ui: &mut Ui, t: &Thread) -> egui::Response {
        self.conv_row_in(ui, t, None)
    }

    /// The row id of a conversation in the list (its focus kept while the
    /// list scrolls).
    fn conv_row_id(&self, t: u64) -> egui::Id {
        egui::Id::unique(("msg-conv-row", &self.phone_hash, t))
    }

    /// A conversation row; `focus`: in the list (Some: whether it is the
    /// list's one stop of Tab), else in the search's results.
    fn conv_row_in(&self, ui: &mut Ui, t: &Thread, focus: Option<bool>) -> egui::Response {
        let p = kit::pal(ui);
        let group = t.addresses.len() > 1;
        let title = if self.privacy && t.addresses.is_empty() && !t.title.is_empty() {
            // (the chat copy knows names only: hidden too)
            "•••".to_owned()
        } else if self.privacy {
            t.addresses
                .iter()
                .map(|a| masked_number(a))
                .collect::<Vec<_>>()
                .join(", ")
        } else {
            t.title.clone()
        };
        // (the companion could not read who it is with: said, never an
        // empty row - MR-M4)
        let title = if title.is_empty() {
            "(no number)".to_owned()
        } else {
            title
        };
        let snippet = one_line(&t.snippet, 200);
        let sel = self.selected == Some(t.id);
        let name = match t.unread {
            0 if self.privacy => format!("{title}: hidden by privacy mode"),
            0 => format!("{title}: {snippet}"),
            n if self.privacy => format!("{title}, {n} new: hidden by privacy mode"),
            n => format!("{title}, {n} new: {snippet}"),
        };
        let (rect, r) = match focus {
            Some(f) => kit::list_row_in(ui, self.conv_row_id(t.id), CONV_ROW_H, sel, f, &name),
            None => kit::list_row(ui, CONV_ROW_H, sel, &name),
        };
        if !ui.is_rect_visible(rect) {
            return r;
        }
        let painter = ui.painter_at(rect);
        // the avatar
        let c = egui::pos2(rect.left() + 12.0 + 18.0, rect.center().y);
        let key = t.addresses.first().map(String::as_str).unwrap_or(&t.title);
        let letters = kit::initials(&t.title);
        if group && !self.privacy {
            let second = t.addresses.get(1).map(String::as_str).unwrap_or("");
            kit::paint_avatar(
                &painter,
                &p,
                c + egui::vec2(5.0, 5.0),
                13.0,
                None,
                kit::avatar_hue(second),
                false,
            );
            painter.circle_stroke(
                c + egui::vec2(-4.0, -4.0),
                14.0,
                egui::Stroke::new(2.0, p.bg),
            );
            kit::paint_avatar(
                &painter,
                &p,
                c + egui::vec2(-4.0, -4.0),
                13.0,
                letters.as_deref(),
                kit::avatar_hue(key),
                false,
            );
        } else {
            kit::paint_avatar(
                &painter,
                &p,
                c,
                18.0,
                letters.as_deref(),
                kit::avatar_hue(key),
                self.privacy,
            );
        }
        let x = rect.left() + 12.0 + 36.0 + 12.0;
        let right = rect.right() - 12.0;
        // the time (mono), top right
        let time = when_short(t.date);
        let tg = painter.layout_no_wrap(time, egui::FontId::monospace(11.0), p.muted);
        let tw = tg.size().x;
        painter.galley(egui::pos2(right - tw, rect.top() + 12.0), tg, p.muted);
        // the name (500 when unread)
        let name_text = if t.unread > 0 {
            kit::medium(&title).color(p.ink)
        } else {
            egui::RichText::new(&title).color(p.ink)
        };
        let ng = egui::WidgetText::from(name_text).into_galley(
            ui,
            Some(egui::TextWrapMode::Truncate),
            (right - tw - 8.0 - x).max(10.0),
            egui::TextStyle::Body,
        );
        painter.galley(egui::pos2(x, rect.top() + 10.0), ng, p.ink);
        // the line below: the last message (or a fixed hatch), chips and
        // the count at the right
        let mut chips_w = 0.0;
        let mut chip_x = right;
        let line_y = rect.bottom() - 12.0 - 16.0;
        if t.unread > 0 {
            let cr = kit::paint_count(ui, &painter, egui::pos2(chip_x, line_y + 8.0), t.unread);
            chip_x = cr.left() - 6.0;
            chips_w += cr.width() + 6.0;
        }
        let kinds: Vec<&str> = {
            let mut k = Vec::new();
            if group {
                k.push("Group");
            }
            if self.source == Source::Root || self.source == Source::ChatCopy {
                k.push("RCS");
            }
            k
        };
        for kind in kinds.iter().rev() {
            let g = painter.layout_no_wrap(
                (*kind).to_owned(),
                egui::FontId::proportional(11.0),
                p.ink_2,
            );
            let cw = g.size().x + 12.0;
            let cr =
                egui::Rect::from_min_size(egui::pos2(chip_x - cw, line_y), egui::vec2(cw, 18.0));
            painter.rect(
                cr,
                egui::CornerRadius::same(kit::chip_radius(ui)),
                p.bg,
                egui::Stroke::new(1.0, p.rule),
                egui::StrokeKind::Inside,
            );
            painter.galley(cr.center() - g.size() / 2.0, g, p.ink_2);
            chip_x = cr.left() - 6.0;
            chips_w += cw + 6.0;
        }
        let line_w = (right - x - chips_w).max(10.0);
        if self.privacy {
            kit::paint_hatch(
                &painter,
                &p,
                egui::Rect::from_min_size(
                    egui::pos2(x, line_y + 3.0),
                    egui::vec2(120.0_f32.min(line_w), 12.0),
                ),
            );
        } else {
            let sg = egui::WidgetText::from(egui::RichText::new(&snippet).color(p.ink_2))
                .into_galley(
                    ui,
                    Some(egui::TextWrapMode::Truncate),
                    line_w,
                    egui::TextStyle::Body,
                );
            painter.galley(egui::pos2(x, line_y - 1.0), sg, p.ink_2);
        }
        r
    }

    /// The outbox as a list (sends not done, and those proven not sent).
    fn outbox_list(&mut self, ui: &mut Ui) {
        let open = self.open_outbox();
        if open.is_empty() {
            kit::empty_state(
                ui,
                Icon::Check,
                "The outbox is empty",
                "Every send was answered by the phone.",
                None,
            );
            return;
        }
        egui::ScrollArea::vertical()
            .id_salt("outbox")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for e in &open {
                    let to: Vec<String> = e.recipients.iter().map(|r| self.num(r)).collect();
                    let picked = self.outbox_pick.as_deref() == Some(e.client_ref.as_str());
                    let (word, _) = delivery_word(e.summary());
                    let (rect, r) =
                        kit::list_row(ui, 52.0, picked, &format!("{}: {word}", to.join(", ")));
                    let p = kit::pal(ui);
                    let painter = ui.painter_at(rect);
                    painter.text(
                        rect.left_top() + egui::vec2(12.0, 8.0),
                        egui::Align2::LEFT_TOP,
                        to.join(", "),
                        egui::FontId::proportional(14.0),
                        p.ink,
                    );
                    let (w, colour) = delivery_word(e.summary());
                    let wc = match colour {
                        Tone::Warn => p.warn,
                        Tone::Bad => p.bad,
                        Tone::Cool => p.cool,
                        Tone::Muted => p.muted,
                    };
                    painter.text(
                        rect.left_bottom() + egui::vec2(12.0, -8.0),
                        egui::Align2::LEFT_BOTTOM,
                        w,
                        egui::FontId::proportional(12.0),
                        wc,
                    );
                    if r.clicked() {
                        self.outbox_pick = Some(e.client_ref.clone());
                    }
                }
            });
        // (the older strip, as it was: every open send with its actions)
        ui.add_space(4.0);
    }

    /// An outbox entry explained, with its actions.
    fn outbox_detail(&mut self, ui: &mut Ui) {
        let Some(r) = self.outbox_pick.clone() else {
            return;
        };
        let Some(e) = self.outbox.iter().find(|e| e.client_ref == r).cloned() else {
            self.outbox_pick = None;
            return;
        };
        let to: Vec<String> = e.recipients.iter().map(|r| self.num(r)).collect();
        ui.label(kit::title(format!("To {}", to.join(", "))));
        ui.add_space(kit::SPACE[2]);
        let why = match e.summary() {
            Summary::Uncertain => format!(
                "Handed to the phone at {}, and the phone has not said whether it went. It is never sent twice: ask the phone, or forget it.",
                when_short(e.created_ms)
            ),
            Summary::NotSent => "The phone's send store shows it was never accepted: it was not sent. Send again… asks first and keeps its first name, so it is never sent twice.".to_owned(),
            Summary::Failed => "The phone says it failed.".to_owned(),
            Summary::Queued => "On disk, waiting to be handed to the phone.".to_owned(),
            _ => "With the phone now.".to_owned(),
        };
        ui.add(egui::Label::new(why).wrap());
        if !e.note.is_empty() {
            ui.label(kit::meta(ui, self.said(&e.note)));
        }
        ui.add_space(kit::SPACE[2]);
        if self.privacy {
            kit::hatch(ui, 220.0);
        } else {
            ui.add(egui::Label::new(egui::RichText::new(&e.text).font(bubble_style())).wrap());
        }
        ui.add_space(kit::SPACE[3]);
        ui.horizontal(|ui| self.outbox_actions(ui, &e));
    }

    /// The actions of an open send: Ask the phone (a send that may have
    /// gone), Send again… (only one proven not sent), Forget….
    fn outbox_actions(&mut self, ui: &mut Ui, e: &Entry) {
        match e.summary() {
            Summary::Uncertain | Summary::Sending => {
                if ui.button("Ask the phone").clicked() {
                    self.cmd(MsgCmd::Check(e.client_ref.clone()));
                }
            }
            // (only a send proven not sent is offered again)
            Summary::NotSent if ui.button("Send again…").clicked() => {
                self.ask_send(
                    e.recipients.clone(),
                    e.text.clone(),
                    Some(e.client_ref.clone()),
                );
            }
            _ => {}
        }
        if ui.button("Forget…").clicked() {
            self.forget = Some(Forget::Ask(e.client_ref.clone()));
        }
    }

    /// The sends that are not done (and those not sent).
    fn open_outbox(&self) -> Vec<Entry> {
        self.outbox
            .iter()
            .filter(|e| !matches!(e.summary(), Summary::Sent | Summary::Delivered))
            .cloned()
            .collect()
    }

    /// The diagnostics line under the list: what the phone has, what is
    /// shown, what is not readable - and the way to the sources.
    fn diagnostics(&mut self, ui: &mut Ui) {
        let p = kit::pal(ui);
        egui::Frame::new()
            .fill(p.chrome)
            .corner_radius(kit::radius(ui))
            .inner_margin(egui::Margin::symmetric(10, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let line = match (&self.stats, &self.stats_error) {
                    (Some(s), _) => {
                        let e = s.explain(self.threads.len());
                        format!("{} {}", e.summary, e.shown)
                    }
                    (None, Some(e)) => e.clone(),
                    (None, None) if self.connected => "Counting what the phone has…".into(),
                    (None, None) => "Not connected: the counts come with the companion.".into(),
                };
                ui.add(egui::Label::new(kit::meta(ui, line)).wrap());
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .link(egui::RichText::new("Sources and RCS").small())
                        .clicked()
                    {
                        self.show_sources = true;
                    }
                    if self.source == Source::Phone
                        && self.connected
                        && ui
                            .link(egui::RichText::new("Why are messages missing?").small())
                            .clicked()
                    {
                        self.show_why = !self.show_why;
                    }
                });
            });
        if self.show_why && self.source == Source::Phone && self.connected {
            egui::ScrollArea::vertical()
                .id_salt("why-scroll")
                .max_height(160.0)
                .show(ui, |ui| self.why_card(ui));
        }
    }

    /// The right side: the thread's header, its bubbles, the compose bar.
    fn thread_column(&mut self, ui: &mut Ui, h: f32) {
        self.upload_thumbs(ui.ctx());
        let thread = self.open_thread_ref().cloned();
        // (the details pane: beside the thread, 296 pt - DESIGN.md 2.4; an
        // overlay at its right edge where the two don't fit - 4.3)
        let beside = ui.available_width() >= 296.0 + 16.0 + THREAD_MIN_W;
        if self.details_open
            && let Some(t) = &thread
            && !beside
        {
            let col =
                egui::Rect::from_min_size(ui.cursor().min, egui::vec2(ui.available_width(), h));
            self.thread_column_inner(ui, h, thread.as_ref());
            let t = t.clone();
            let w = 296.0f32.min(col.width());
            let p = kit::pal(ui);
            egui::Area::new(egui::Id::unique(("msg-details", &self.phone_hash)))
                .order(egui::Order::Foreground)
                .fixed_pos(egui::pos2(col.right() - w, col.top()))
                .show(ui.ctx(), |ui| {
                    egui::Frame::new()
                        .fill(p.bg)
                        .stroke(egui::Stroke::new(1.0, p.rule_strong))
                        .corner_radius(kit::panel_radius(ui))
                        .show(ui, |ui| {
                            ui.set_max_size(egui::vec2(w, h));
                            egui::ScrollArea::vertical()
                                .id_salt("msg-details-scroll")
                                .max_height(h)
                                .show(ui, |ui| self.details_pane(ui, &t));
                        });
                });
        } else if self.details_open
            && let Some(t) = &thread
        {
            let w = ui.available_width() - 296.0 - 16.0;
            let t = t.clone();
            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(w, h),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_min_width(w);
                        self.thread_column_inner(ui, h, thread.as_ref());
                    },
                );
                ui.add_space(16.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(296.0, h),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| self.details_pane(ui, &t),
                );
            });
        } else {
            self.thread_column_inner(ui, h, thread.as_ref());
        }
        // (the pictures the bubbles asked for: to the worker, once each)
        let wants: Vec<(u64, bool)> = self.thumb_wants.borrow_mut().drain(..).collect();
        for (part, full) in wants {
            if !self.thumbs.contains_key(&part)
                && self.cmd(MsgCmd::Thumb {
                    part_id: part,
                    full,
                })
            {
                self.thumbs.insert(part, ThumbState::Asked);
            }
        }
    }

    /// Decoded pictures become textures (the upload only: decoded on the
    /// worker).
    fn upload_thumbs(&mut self, ctx: &egui::Context) {
        let ready: Vec<u64> = self
            .thumbs
            .iter()
            .filter(|(_, s)| matches!(s, ThumbState::Decoded(_)))
            .map(|(k, _)| *k)
            .collect();
        for k in ready {
            if let Some(ThumbState::Decoded(pic)) = self.thumbs.remove(&k) {
                let img = egui::ColorImage::from_rgba_unmultiplied(
                    [pic.width as usize, pic.height as usize],
                    &pic.rgba,
                );
                let tex = ctx.load_texture(format!("mms-{k}"), img, egui::TextureOptions::LINEAR);
                self.thumbs.insert(k, ThumbState::Ready(tex));
            }
        }
    }

    /// A picture's texture as if its thumbnail had come (the tests: a
    /// picture of a given size without a companion).
    #[doc(hidden)]
    pub fn put_thumb(&mut self, part: u64, tex: egui::TextureHandle) {
        self.thumbs.insert(part, ThumbState::Ready(tex));
    }

    /// The drawn height of an MMS's loaded pictures (as
    /// [`Self::attachments_ui`] draws them: at most 320 points wide, or the
    /// bubble's width); None while none is loaded.
    fn thumbs_height(&self, m: &Message, max_w: f32) -> Option<f32> {
        let w_max = 320.0f32.min(max_w);
        let mut sum = None;
        for (k, a) in m.attachments.iter().enumerate() {
            let part = m.part_ids.get(k).copied().unwrap_or(0);
            if matches!(a, buddy_messages::model::Attachment::Picture)
                && part > 0
                && !self.privacy
                && let Some(ThumbState::Ready(tex)) = self.thumbs.get(&part)
            {
                let size = tex.size_vec2();
                let h = if size.x > w_max && size.x > 0.0 {
                    size.y * w_max / size.x
                } else {
                    size.y
                };
                *sum.get_or_insert(0.0) += h + 4.0;
            }
        }
        sum
    }

    /// An MMS's attachments in its bubble: a picture as its thumbnail
    /// (asked of the worker; "click to load" where the companion makes
    /// none), a file or a sound as a chip. In privacy mode no picture is
    /// loaded.
    fn attachments_ui(&self, ui: &mut Ui, m: &Message) {
        let p = kit::pal(ui);
        for (k, a) in m.attachments.iter().enumerate() {
            let part = m.part_ids.get(k).copied().unwrap_or(0);
            match a {
                buddy_messages::model::Attachment::Picture if part > 0 && !self.privacy => {
                    match self.thumbs.get(&part) {
                        Some(ThumbState::Ready(tex)) => {
                            let size = tex.size_vec2();
                            let r = ui.add(
                                egui::Image::new((tex.id(), size))
                                    .max_width(320.0f32.min(ui.available_width()))
                                    .corner_radius(8),
                            );
                            r.widget_info(|| {
                                egui::WidgetInfo::labeled(egui::Role::Image, true, "Picture")
                            });
                        }
                        Some(ThumbState::Failed(e)) => {
                            if self.caps.part_data
                                && !self.caps.thumbnails
                                && e.contains("click to load")
                            {
                                if kit::icon_text_button(ui, Icon::Image, "Picture: click to load")
                                    .on_hover_text("The companion makes no thumbnails (0.3.1 does): the whole picture is fetched")
                                    .clicked()
                                {
                                    self.thumb_wants.borrow_mut().push((part, true));
                                }
                            } else {
                                kit::chip_icon(ui, Chip::Neutral, Some(Icon::Image), "Picture")
                                    .on_hover_text(e.as_str());
                            }
                        }
                        Some(_) => {
                            let (rect, _) = ui.allocate_exact_size(
                                egui::vec2(160.0, 120.0),
                                egui::Sense::hover(),
                            );
                            ui.painter().rect_filled(rect, 8.0, p.raised_2);
                            kit::paint_icon(
                                ui.painter(),
                                egui::Rect::from_center_size(rect.center(), egui::vec2(28.0, 28.0)),
                                Icon::Image,
                                p.muted,
                            );
                        }
                        None => {
                            if self.caps.thumbnails {
                                self.thumb_wants.borrow_mut().push((part, false));
                                let (rect, _) = ui.allocate_exact_size(
                                    egui::vec2(160.0, 120.0),
                                    egui::Sense::hover(),
                                );
                                ui.painter().rect_filled(rect, 8.0, p.raised_2);
                            } else if self.caps.part_data {
                                if kit::icon_text_button(ui, Icon::Image, "Picture: click to load")
                                    .on_hover_text("The companion makes no thumbnails (0.3.1 does): the whole picture is fetched")
                                    .clicked()
                                {
                                    self.thumb_wants.borrow_mut().push((part, true));
                                }
                            } else {
                                kit::chip_icon(ui, Chip::Neutral, Some(Icon::Image), "Picture")
                                    .on_hover_text(
                                        "Shown on the phone: this companion hands out no pictures",
                                    );
                            }
                        }
                    }
                }
                _ => {
                    let (icon, word) = match a {
                        buddy_messages::model::Attachment::Picture => {
                            (Icon::Image, "Picture".to_owned())
                        }
                        buddy_messages::model::Attachment::Video => {
                            (Icon::Camera, "Video".to_owned())
                        }
                        buddy_messages::model::Attachment::Audio => {
                            (Icon::VolUp, "Audio".to_owned())
                        }
                        buddy_messages::model::Attachment::File(_) => (
                            Icon::File,
                            a.label(self.privacy).trim_matches(['[', ']']).to_owned(),
                        ),
                    };
                    let why = if self.privacy {
                        "Privacy mode: pictures are not loaded"
                    } else {
                        "Shown on the phone: this part is not loaded here"
                    };
                    kit::chip_icon(ui, Chip::Neutral, Some(icon), &word).on_hover_text(why);
                }
            }
        }
    }

    /// The details pane: who, the number (to copy), how many messages are
    /// loaded and since when, the pictures and files among them.
    fn details_pane(&mut self, ui: &mut Ui, t: &Thread) {
        let p = kit::pal(ui);
        let mut close = false;
        kit::group_frame(ui).show(ui, |ui| {
            ui.set_width(296.0 - 24.0);
            ui.horizontal(|ui| {
                ui.label(kit::title("Details").color(p.ink));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if kit::icon_button(ui, Icon::Close, "Close the details").clicked() {
                        close = true;
                    }
                });
            });
            kit::hairline(ui);
            let key = t.addresses.first().map(String::as_str).unwrap_or(&t.title);
            ui.horizontal(|ui| {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(40.0, 40.0), egui::Sense::hover());
                kit::paint_avatar(
                    ui.painter(),
                    &p,
                    rect.center(),
                    20.0,
                    kit::initials(&t.title).as_deref(),
                    kit::avatar_hue(key),
                    self.privacy,
                );
                if self.privacy {
                    kit::hatch(ui, 140.0);
                } else {
                    ui.label(
                        kit::title(if t.title.is_empty() {
                            "(no number)"
                        } else {
                            &t.title
                        })
                        .color(p.ink),
                    );
                }
            });
            for a in &t.addresses {
                ui.horizontal(|ui| {
                    ui.label(kit::measured(self.num(a)).color(p.ink_2));
                    if !self.privacy
                        && kit::icon_button(ui, Icon::Copy, "Copy the number").clicked()
                    {
                        ui.ctx().copy_text(a.clone());
                    }
                });
            }
            ui.add_space(kit::SPACE[2]);
            let msgs = self.view_msgs();
            let first = msgs.iter().map(|m| m.date).filter(|d| *d > 0).min();
            ui.label(kit::meta(
                ui,
                format!(
                    "{} message(s) loaded{}",
                    msgs.len(),
                    first
                        .map(|d| format!(", since {}", when_long(d)))
                        .unwrap_or_default()
                ),
            ));
            let pics: usize = msgs
                .iter()
                .flat_map(|m| m.attachments.iter())
                .filter(|a| matches!(a, buddy_messages::model::Attachment::Picture))
                .count();
            let files: usize = msgs
                .iter()
                .flat_map(|m| m.attachments.iter())
                .filter(|a| !matches!(a, buddy_messages::model::Attachment::Picture))
                .count();
            ui.label(kit::meta(
                ui,
                format!("{pics} picture(s), {files} other attachment(s) among them"),
            ));
            if t.addresses.len() > 1 {
                ui.label(kit::meta(
                    ui,
                    format!(
                        "A group of {}: a reply goes to each as an SMS of its own.",
                        t.addresses.len()
                    ),
                ));
            }
            ui.add_space(kit::SPACE[2]);
            // (pinning by the keyboard too, not only the row's right-click
            // menu - review 0.2.0 UI I5)
            let pinned = self.pinned.contains(&t.id);
            if kit::icon_text_button(
                ui,
                Icon::Pin,
                if pinned { "Unpin" } else { "Pin to the top" },
            )
            .on_hover_text("Pinned conversations come first in the list")
            .clicked()
            {
                if pinned {
                    self.pinned.retain(|x| *x != t.id);
                } else {
                    self.pinned.push(t.id);
                }
                self.pinned_changed = true;
            }
            ui.add_space(kit::SPACE[2]);
            ui.label(kit::meta(
                ui,
                "Export: the Backup page writes the phone's messages and contacts to a file.",
            ));
        });
        if close {
            self.details_open = false;
        }
    }

    fn thread_column_inner(&mut self, ui: &mut Ui, h: f32, thread: Option<&Thread>) {
        let p = kit::pal(ui);
        let thread = thread.cloned();
        // the header
        if self.composing && self.selected.is_none() {
            if self.narrow {
                self.back_row(ui);
            }
            self.recipients_field(ui);
        } else if let Some(t) = &thread {
            self.thread_header(ui, t);
        }
        kit::hairline(ui);
        let compose_h = self.compose_h.max(84.0);
        let room = (ui.available_height().min(h) - compose_h - 8.0).max(120.0);
        let state = self.conversation_state();
        ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width(), room),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_min_height(room);
                if let Some(t) = &state {
                    if self.loading_messages {
                        kit::spinner(ui, None, t);
                        // (the skeleton only stands in for messages not yet
                        // there: a reload keeps the ones shown in their room)
                        if self.messages.is_empty() {
                            kit::skeleton_rows(ui, 4, 44.0, false);
                        }
                    } else if self.selected.is_none()
                        && !self.composing
                        && parse_recipients(&self.to).is_empty()
                    {
                        let mut new = false;
                        ui.add_space(40.0);
                        if kit::empty_state(
                            ui,
                            Icon::Messages,
                            "Pick a conversation, or write to anyone",
                            t,
                            Some("New message"),
                        ) {
                            new = true;
                        }
                        if new {
                            self.new_message();
                        }
                    } else {
                        ui.add_space(kit::SPACE[3]);
                        ui.add(egui::Label::new(egui::RichText::new(t).color(p.ink_2)).wrap());
                    }
                }
                if self.selected.is_some() && !self.messages.is_empty() {
                    self.load_older_row(ui);
                    self.bubbles(ui, thread.as_ref());
                }
            },
        );
        // the compose bar (or the RCS read-only strip)
        let top = ui.cursor().top();
        self.compose(ui, thread.as_ref());
        self.compose_h = (ui.cursor().top() - top).max(60.0);
    }

    /// The thread's header: avatar, name, number (mono) and kind, and the
    /// details / open-on-the-phone tools.
    fn thread_header(&mut self, ui: &mut Ui, t: &Thread) {
        let p = kit::pal(ui);
        let id = t.id;
        let mut back = false;
        ui.horizontal(|ui| {
            ui.set_min_height(44.0);
            if self.narrow && kit::icon_button(ui, Icon::Left, "Back to the list").clicked() {
                back = true;
            }
            let (rect, _) = ui.allocate_exact_size(egui::vec2(32.0, 32.0), egui::Sense::hover());
            let key = t.addresses.first().map(String::as_str).unwrap_or(&t.title);
            kit::paint_avatar(
                ui.painter(),
                &p,
                rect.center(),
                16.0,
                kit::initials(&t.title).as_deref(),
                kit::avatar_hue(key),
                self.privacy,
            );
            // (the tools and chips first, from the right: they always show;
            // the name and the number take what is left, cut to fit -
            // review 0.2.0 UI M2)
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if kit::icon_button(ui, Icon::Info, "Details").clicked() {
                    self.details_open = !self.details_open;
                }
                // (an Android store's conversation: its thread id is the SMS
                // app's - the companion opens it (0.3.1), else ADB does)
                if self.source == Source::Phone
                    && kit::icon_button(ui, Icon::External, "Open on the phone").clicked()
                {
                    self.cmd(MsgCmd::OpenThread(id));
                }
                match self.source {
                    Source::Phone => {
                        if !self.merged.is_empty() {
                            kit::chip(ui, Chip::Cool, "RCS")
                                .on_hover_text("RCS messages of this number merged in (read-only)");
                        }
                        kit::chip(ui, Chip::Neutral, "SMS");
                    }
                    Source::ChatCopy | Source::Root => {
                        kit::chip(ui, Chip::Cool, "RCS");
                    }
                }
                if t.addresses.len() > 1 {
                    kit::chip_icon(ui, Chip::Neutral, Some(Icon::Users), "Group");
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    if self.privacy {
                        kit::hatch(ui, 120.0f32.min(ui.available_width()));
                    } else {
                        let title = if t.title.is_empty() {
                            "(no number)"
                        } else {
                            &t.title
                        };
                        ui.add(egui::Label::new(kit::title(title).color(p.ink)).truncate());
                    }
                    let numbers: Vec<String> = t.addresses.iter().map(|a| self.num(a)).collect();
                    if !numbers.is_empty() && (self.privacy || numbers.join(", ") != t.title) {
                        ui.add(
                            egui::Label::new(kit::measured(numbers.join(", ")).color(p.muted))
                                .truncate(),
                        );
                    }
                });
            });
        });
        if back {
            self.back_to_list();
        }
    }

    /// The To field of a new message: chips of the numbers picked, a line
    /// to type in, suggestions from the contacts.
    fn recipients_field(&mut self, ui: &mut Ui) {
        let p = kit::pal(ui);
        let mut remove: Option<usize> = None;
        let picked = parse_recipients(&self.to);
        ui.horizontal_wrapped(|ui| {
            ui.set_min_height(44.0);
            let l = ui.label(kit::medium("To").color(p.ink_2));
            for (i, n) in picked.iter().enumerate() {
                let shown = self.num(n);
                let name = self
                    .contacts
                    .iter()
                    .find(|c| {
                        c.numbers.iter().any(|(x, norm, _)| {
                            same_number(n, if norm.is_empty() { x } else { norm })
                        })
                    })
                    .map(|c| self.name(&c.name));
                let label = match name {
                    Some(nm) if !self.privacy => format!("{nm} {shown}"),
                    _ => shown,
                };
                kit::chip(ui, Chip::You, &label);
                if kit::icon_button(ui, Icon::Close, &format!("Remove {}", self.num(n))).clicked() {
                    remove = Some(i);
                }
            }
            if self.privacy {
                ui.label(kit::meta(
                    ui,
                    "Privacy mode hides the numbers: turn it off to change them",
                ))
                .labelled_by(l.id);
            } else {
                let r = ui
                    .add(
                        egui::TextEdit::singleline(&mut self.to_input)
                            .hint_text("A name or a number, Enter to add")
                            .desired_width(240.0),
                    )
                    .labelled_by(l.id);
                if std::mem::take(&mut self.focus_to) {
                    r.request_focus();
                }
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    let typed = self.to_input.trim().to_owned();
                    if !typed.is_empty() {
                        self.add_recipient(&typed);
                        self.to_input.clear();
                        r.request_focus();
                    }
                }
            }
        });
        if let Some(i) = remove {
            let mut v = parse_recipients(&self.to);
            v.remove(i);
            self.to = v.join(", ");
        }
        // suggestions
        let q = self.to_input.trim().to_lowercase();
        if !q.is_empty() && !self.privacy {
            let digits: String = q.chars().filter(|c| c.is_ascii_digit()).collect();
            let mut sugg: Vec<(String, String, String)> = Vec::new();
            for c in &self.contacts {
                for (n, norm, kind) in &c.numbers {
                    let num = if norm.is_empty() {
                        n.clone()
                    } else {
                        norm.clone()
                    };
                    let nd: String = n.chars().filter(|c| c.is_ascii_digit()).collect();
                    if c.name.to_lowercase().contains(&q)
                        || (!digits.is_empty() && nd.contains(&digits))
                    {
                        sugg.push((c.name.clone(), num, kind.clone()));
                    }
                }
                if sugg.len() >= 6 {
                    break;
                }
            }
            let mut add = None;
            egui::Frame::new()
                .fill(p.raised)
                .stroke(egui::Stroke::new(1.0, p.rule))
                .corner_radius(kit::panel_radius(ui))
                .inner_margin(egui::Margin::same(4))
                .show(ui, |ui| {
                    for (name, num, kind) in &sugg {
                        let (rect, r) = kit::list_row(ui, 32.0, false, &format!("{name} {num}"));
                        ui.painter().text(
                            rect.left_center() + egui::vec2(12.0, 0.0),
                            egui::Align2::LEFT_CENTER,
                            format!("{name}  {num}  {kind}"),
                            egui::FontId::proportional(14.0),
                            p.ink,
                        );
                        if r.clicked() {
                            add = Some(num.clone());
                        }
                    }
                    if !digits.is_empty() {
                        let typed = self.to_input.trim().to_owned();
                        let (rect, r) =
                            kit::list_row(ui, 32.0, false, &format!("Write to {typed} as typed"));
                        ui.painter().text(
                            rect.left_center() + egui::vec2(12.0, 0.0),
                            egui::Align2::LEFT_CENTER,
                            format!("Write to {typed} as typed"),
                            egui::FontId::proportional(14.0),
                            p.ink_2,
                        );
                        if r.clicked() {
                            add = Some(typed);
                        }
                    }
                });
            if let Some(n) = add {
                self.add_recipient(&n);
                self.to_input.clear();
            }
        }
    }

    /// A number into To; one that matches a one-to-one conversation (as
    /// Android compares) opens that conversation instead.
    fn add_recipient(&mut self, n: &str) {
        let mut v = parse_recipients(&self.to);
        if v.is_empty()
            && let Some(t) = self
                .threads
                .iter()
                .find(|t| t.addresses.len() == 1 && same_number(&t.addresses[0], n))
                .cloned()
        {
            self.composing = false;
            self.open_thread(&t);
            self.notice = Some((
                format!("Opened your conversation with {}", self.name(&t.title)),
                false,
            ));
            return;
        }
        if !v.iter().any(|x| same_number(x, n)) && v.len() < 10 {
            v.push(n.to_owned());
        }
        self.to = v.join(", ");
    }

    /// "Load older messages" at the top, and how many of how many are
    /// shown.
    fn load_older_row(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            if self.messages.len() >= messages::MESSAGES_CAP {
                ui.label(kit::meta(
                    ui,
                    format!(
                        "The newest {} messages are shown: older ones are not read.",
                        messages::MESSAGES_CAP
                    ),
                ));
            } else if self.older.is_some() {
                if ui
                    .add_enabled(
                        !self.loading_messages,
                        egui::Button::new("Load older messages"),
                    )
                    .clicked()
                {
                    self.want_older = true;
                }
                let n = self.messages.len();
                ui.label(kit::meta(ui, format!("The newest {n} are shown")));
            }
        });
    }

    /// The bubbles: theirs left on raised, yours right on the accent's
    /// soft colour; runs grouped (the time under the last of a run, the
    /// sender's name above the first in a group); day separators; your
    /// sends' states under them. Only what is in view is laid out (an
    /// estimate of each item's height places the rest).
    fn bubbles(&mut self, ui: &mut Ui, thread: Option<&Thread>) {
        let p = kit::pal(ui);
        let width = ui.available_width();
        let max_w = (width * 0.72).min(62.0 * 8.5);
        let items = items_of(self.view_msgs());
        let group = thread.is_some_and(|t| t.addresses.len() > 1);
        let char_w = 8.0;
        let line_h = 22.0;
        let est: Vec<f32> = items
            .iter()
            .map(|it| match it {
                Item::Day(_) => 36.0,
                Item::Bubble { i, first, last } => {
                    let m = &self.view_msgs()[*i];
                    let lines = if self.privacy {
                        1.0
                    } else {
                        let per = ((max_w - 24.0) / char_w).max(8.0);
                        m.body
                            .split('\n')
                            .map(|l| (l.chars().count() as f32 / per).ceil().max(1.0))
                            .sum::<f32>()
                    };
                    let att = if m.attachments.is_empty() {
                        0.0
                    } else if m
                        .attachments
                        .iter()
                        .any(|a| matches!(a, buddy_messages::model::Attachment::Picture))
                    {
                        // (a picture shown: its own height as drawn - at
                        // most 320 wide - so the bubbles after it are not
                        // pushed out under the end; before it is loaded, 200)
                        self.thumbs_height(m, max_w).unwrap_or(200.0)
                    } else {
                        26.0
                    };
                    let name = if group && *first && !mine(m) {
                        18.0
                    } else {
                        0.0
                    };
                    let foot = if *last { 20.0 } else { 0.0 };
                    lines * line_h + 16.0 + att + name + foot + 4.0
                }
            })
            .collect();
        let mut prefix = Vec::with_capacity(est.len() + 1);
        prefix.push(0.0f32);
        for e in &est {
            prefix.push(prefix.last().unwrap() + e);
        }
        let total = *prefix.last().unwrap_or(&0.0);
        // (the outbox's sends to this conversation, not in the store yet,
        // with their state - at the end)
        let pending: Vec<Entry> = match thread {
            Some(t) if self.source == Source::Phone => self
                .open_outbox()
                .into_iter()
                .filter(|e| {
                    !e.recipients.is_empty()
                        && e.recipients
                            .iter()
                            .all(|r| t.addresses.iter().any(|a| same_number(a, r)))
                })
                .collect(),
            _ => Vec::new(),
        };
        let mut sa = egui::ScrollArea::vertical()
            .id_salt("conversation")
            .auto_shrink([false, false])
            .stick_to_bottom(true);
        if let Some(y) = self.scroll_set.take() {
            sa = sa.vertical_scroll_offset(y);
        }
        // a search hit: scrolled to it
        // (kept until the message is loaded: a hit of the whole phone's
        // search comes once its conversation is read)
        if let Some(id) = self.scroll_to_msg
            && let Some(k) = items.iter().position(
                |it| matches!(it, Item::Bubble { i, .. } if self.view_msgs()[*i].id == id),
            )
        {
            sa = sa.vertical_scroll_offset(prefix[k].max(0.0));
            self.hit = Some(id);
            self.scroll_to_msg = None;
        }
        let out = sa.show_viewport(ui, |ui, view| {
            ui.set_height(total + pending.len() as f32 * 72.0);
            // (the viewport's own width: inside the scroll bar - a reply's
            // state at the right edge never cut)
            let width = ui.available_width().min(width);
            let first = prefix
                .partition_point(|y| *y <= view.min.y)
                .saturating_sub(1);
            let top = ui.min_rect().top();
            let mut y = top + prefix.get(first).copied().unwrap_or(0.0);
            let mut k = first;
            while k < items.len() && y < top + view.max.y {
                let rect = egui::Rect::from_min_size(
                    egui::pos2(ui.min_rect().left(), y),
                    egui::vec2(width, est[k]),
                );
                let used =
                    crate::theme::place(ui, rect, |ui| self.item(ui, &items[k], max_w, group, &p))
                        .max(1.0);
                y += used;
                k += 1;
            }
            if !pending.is_empty() {
                let mut yy = (top + total).max(y);
                for e in &pending {
                    let rect = egui::Rect::from_min_size(
                        egui::pos2(ui.min_rect().left(), yy),
                        egui::vec2(width, 72.0),
                    );
                    yy += crate::theme::place(ui, rect, |ui| self.pending_bubble(ui, e, max_w, &p))
                        .max(1.0);
                }
            }
        });
        // (Load older keeps the place: once the page is in, the scroll is
        // moved by the height of what came before)
        if let Some(a) = self.anchor
            && !self.loading_messages
        {
            self.anchor = None;
            if let Some(k) = items
                .iter()
                .position(|it| matches!(it, Item::Bubble { i, .. } if self.view_msgs()[*i].id == a))
            {
                self.scroll_set = Some(out.state.unclamped_offset().y + prefix[k]);
                ui.ctx().request_repaint();
            }
        }
    }

    /// One item of the thread; the height it took.
    fn item(
        &self,
        ui: &mut Ui,
        it: &Item,
        max_w: f32,
        group: bool,
        p: &crate::theme::Palette,
    ) -> f32 {
        let top = ui.cursor().top();
        match it {
            Item::Day(label) => {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let w = ui.available_width();
                    let g = ui.painter().layout_no_wrap(
                        label.clone(),
                        egui::FontId::proportional(12.0),
                        p.muted,
                    );
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(w, 20.0), egui::Sense::hover());
                    let c = rect.center();
                    let half = g.size().x / 2.0 + 12.0;
                    ui.painter().hline(
                        rect.left()..=c.x - half,
                        c.y,
                        egui::Stroke::new(1.0, p.rule),
                    );
                    ui.painter().hline(
                        c.x + half..=rect.right(),
                        c.y,
                        egui::Stroke::new(1.0, p.rule),
                    );
                    ui.painter().galley(c - g.size() / 2.0, g, p.muted);
                });
                ui.add_space(8.0);
            }
            Item::Bubble { i, first, last } => {
                let m = &self.view_msgs()[*i];
                let me = mine(m);
                if group && *first && !me {
                    ui.horizontal(|ui| {
                        ui.add_space(12.0);
                        if self.privacy {
                            kit::hatch(ui, 80.0);
                        } else {
                            ui.label(kit::meta(ui, self.num(&m.address)));
                        }
                    });
                }
                let layout = if me {
                    egui::Layout::right_to_left(egui::Align::Min)
                } else {
                    egui::Layout::left_to_right(egui::Align::Min)
                };
                ui.with_layout(layout, |ui| {
                    let r = BUBBLE_R;
                    let t = BUBBLE_T;
                    let corners = if me {
                        egui::CornerRadius {
                            nw: r,
                            ne: if *first { r } else { t },
                            sw: r,
                            se: t,
                        }
                    } else {
                        egui::CornerRadius {
                            nw: if *first { r } else { t },
                            ne: r,
                            sw: t,
                            se: r,
                        }
                    };
                    let hit = self.hit == Some(m.id);
                    let fill = if me { p.accent_soft } else { p.raised };
                    let resp = egui::Frame::new()
                        .fill(fill)
                        .stroke(if hit {
                            egui::Stroke::new(2.0, p.accent_strong)
                        } else {
                            egui::Stroke::NONE
                        })
                        .corner_radius(corners)
                        .inner_margin(egui::Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.set_max_width(max_w);
                            ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                                // (an MMS's picture or file named, never an
                                // empty bubble: MR-L3)
                                if !m.attachments.is_empty() {
                                    self.attachments_ui(ui, m);
                                }
                                if self.privacy {
                                    kit::hatch(ui, 180.0);
                                } else if !m.body.is_empty() {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&m.body)
                                                .font(bubble_style())
                                                .color(p.ink),
                                        )
                                        .wrap(),
                                    );
                                }
                                // (Google Messages' database: which kind each is)
                                if self.source == Source::Root {
                                    let kind = match m.kind.as_str() {
                                        "rcs" => "RCS chat",
                                        "mms" => "MMS",
                                        _ => "SMS",
                                    };
                                    ui.label(kit::meta(ui, kind));
                                }
                            });
                        })
                        .response;
                    resp.on_hover_text(format!("{} (UTC: {})", when_long(m.date), when(m.date)));
                });
                if *last {
                    ui.with_layout(
                        if me {
                            egui::Layout::right_to_left(egui::Align::Center)
                        } else {
                            egui::Layout::left_to_right(egui::Align::Center)
                        },
                        |ui| {
                            ui.add_space(4.0);
                            ui.label(kit::measured(when_time(m.date)).size(11.0).color(p.muted));
                            if me {
                                let (icon, word, colour) = store_state(m, p);
                                ui.label(egui::RichText::new(word).small().color(colour));
                                kit::icon_sized(ui, icon, 12.0, colour);
                            }
                        },
                    );
                }
                ui.add_space(2.0);
            }
        }
        ui.cursor().top() - top
    }

    /// A send of this conversation still with the outbox: its bubble with
    /// the state and the actions.
    fn pending_bubble(
        &mut self,
        ui: &mut Ui,
        e: &Entry,
        max_w: f32,
        p: &crate::theme::Palette,
    ) -> f32 {
        let top = ui.cursor().top();
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
            egui::Frame::new()
                .fill(p.accent_soft)
                .corner_radius(egui::CornerRadius {
                    nw: BUBBLE_R,
                    ne: BUBBLE_R,
                    sw: BUBBLE_R,
                    se: BUBBLE_T,
                })
                .inner_margin(egui::Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.set_max_width(max_w);
                    if self.privacy {
                        kit::hatch(ui, 180.0);
                    } else {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(&e.text)
                                    .font(bubble_style())
                                    .color(p.ink),
                            )
                            .wrap(),
                        );
                    }
                });
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(4.0);
            let (word, tone) = delivery_word(e.summary());
            let (icon, colour) = match tone {
                Tone::Warn => (Icon::Question, p.warn),
                Tone::Bad => (Icon::Alert, p.bad),
                Tone::Cool => (Icon::Check, p.cool),
                Tone::Muted => (Icon::Clock, p.muted),
            };
            let shown = if e.recipients.len() > 1 {
                let done = e
                    .states
                    .iter()
                    .filter(|s| {
                        matches!(
                            s,
                            buddy_messages::outbox::State::Sent
                                | buddy_messages::outbox::State::Delivered
                        )
                    })
                    .count();
                format!("{word} (sent to {done} of {})", e.recipients.len())
            } else {
                word.to_owned()
            };
            let r = ui.label(egui::RichText::new(shown).small().color(colour));
            if !e.note.is_empty() {
                r.on_hover_text(self.said(&e.note));
            }
            kit::icon_sized(ui, icon, 12.0, colour);
            ui.label(
                kit::measured(when_time(e.created_ms))
                    .size(11.0)
                    .color(p.muted),
            );
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(4.0);
            let e = e.clone();
            ui.scope(|ui| self.outbox_actions(ui, &e));
        });
        ui.cursor().top() - top
    }

    /// The compose bar: the check strip (the one question, inline), the
    /// group note, the box, the SIM picker, the counter; or, in an RCS
    /// chat, the read-only strip.
    fn compose(&mut self, ui: &mut Ui, thread: Option<&Thread>) {
        let p = kit::pal(ui);
        let group = parse_recipients(&self.to).len() > 1;
        if self.source != Source::Phone && self.selected.is_some() && !self.reply_by_sms {
            // (Reply by SMS only to a number: the chat copy knows many
            // chats by their name alone - review 0.2.0 UI L8)
            let numbered =
                thread.is_some_and(|t| !parse_recipients(&t.addresses.join(", ")).is_empty());
            if numbered {
                if let Some(n) = kit::banner(
                    ui,
                    Banner::Cool,
                    "This is an RCS chat, read from Google Messages. Replies over RCS can't be sent from here.",
                    &["Reply by SMS"],
                    false,
                ) && n == 0
                {
                    self.reply_by_sms = true;
                }
            } else {
                kit::banner(
                    ui,
                    Banner::Cool,
                    "This is an RCS chat, read from Google Messages. No number is known for it, so no SMS can go to it from here: answer it in Google Messages on the phone.",
                    &[],
                    false,
                );
            }
            return;
        }
        if group {
            kit::banner(
                ui,
                Banner::You,
                &format!(
                    "A reply here goes as {} separate SMS, one to each member, never as a group MMS. They will see it as a message from you alone.",
                    parse_recipients(&self.to).len()
                ),
                &[],
                false,
            );
        }
        // the check strip: the one question before a send (Enter, then
        // Enter again; Esc goes back to editing)
        if let Some(c) = self.confirm.clone() {
            self.check_strip(ui, &c);
        }
        let can_write = !parse_recipients(&self.to).is_empty() || thread.is_some();
        let pending = self.pending.is_some();
        egui::Frame::new()
            .fill(p.raised)
            .stroke(egui::Stroke::new(1.0, p.rule))
            .corner_radius(kit::panel_radius(ui))
            .inner_margin(egui::Margin::same(8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    kit::icon_button_enabled(
                        ui,
                        false,
                        Icon::Attach,
                        "Pictures and files can't be sent from here yet: MMS sending needs the companion's support. Screen → Send a file to an app… shares a file into any messenger on the phone.",
                    );
                    // (the Send button's width as last drawn: the field takes
                    // the rest, Send never pushed off the edge - review 0.2.0
                    // UI M2)
                    let send_w_id = egui::Id::unique(("compose-send-w", self.phone_hash.as_str()));
                    let send_w: f32 = ui.data(|d| d.get_temp(send_w_id)).unwrap_or(110.0);
                    let id = egui::Id::unique(("compose", self.phone_hash.as_str()));
                    let (privacy, return_key) = (self.privacy, self.return_key());
                    let te = egui::TextEdit::multiline(&mut self.text)
                        .id(id)
                        .desired_rows(1)
                        .desired_width(
                            (ui.available_width() - send_w - ui.spacing().item_spacing.x).max(60.0),
                        )
                        .hint_text(if can_write { "Message" } else { "Pick a conversation first" })
                        .font(bubble_style())
                        // (privacy mode: what is typed is masked too)
                        .password(privacy)
                        .return_key(return_key);
                    let r = ui.add_enabled(can_write && self.confirm.is_none(), te);
                    let r = r.on_hover_text("The message");
                    // Enter (or Ctrl+Enter): the check; Shift+Enter a new line
                    let send_key = r.has_focus()
                        && ui.input(|i| {
                            if self.enter_sends {
                                i.key_pressed(egui::Key::Enter) && !i.modifiers.shift
                            } else {
                                i.key_pressed(egui::Key::Enter) && i.modifiers.command
                            }
                        });
                    let label = if pending { "Sending…" } else { "Send…" };
                    let send = kit::primary_icon_button(
                        ui,
                        self.connected && !pending && can_write && self.confirm.is_none(),
                        Icon::Send,
                        label,
                    );
                    let w = send.rect.width();
                    if (w - send_w).abs() > 0.5 {
                        ui.data_mut(|d| d.insert_temp(send_w_id, w));
                        ui.ctx().request_repaint();
                    }
                    if (send.clicked() || (send_key && self.connected && !pending)) && can_write {
                        if self.to.is_empty()
                            && let Some(t) = thread
                        {
                            self.to = t.addresses.join(", ");
                        }
                        self.text = self.text.trim_end_matches('\n').to_owned();
                        self.send_from_compose();
                    }
                });
                // the SIM, the counter, the SMS it becomes
                ui.horizontal(|ui| {
                    self.sim_picker(ui);
                    let units = self.text.encode_utf16().count();
                    let gsm = self.text.chars().all(gsm7);
                    let (per, multi) = if gsm { (160, 153) } else { (70, 67) };
                    let parts = if units == 0 {
                        0
                    } else if units <= per {
                        1
                    } else {
                        units.div_ceil(multi)
                    };
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let over = units > crate::messages::MAX_TEXT_UNITS;
                        ui.label(
                            kit::measured(format!("{units} / {}", if parts <= 1 { per } else { multi * parts }))
                                .color(if over { p.bad } else { p.muted }),
                        )
                        .on_hover_text("Characters as the phone counts them (an emoji is two)");
                        if parts > 0 {
                            ui.label(kit::meta(ui, format!("{parts} SMS")));
                        }
                        let hint = match (self.enter_sends, self.send_check_known) {
                            (true, true) => "Enter sends after one check",
                            (true, false) => "Enter sends (known chats without the check)",
                            (false, true) => "Ctrl+Enter sends after one check",
                            (false, false) => "Ctrl+Enter sends",
                        };
                        // (only where it fits whole: a cut hint says less
                        // than none; the hover keeps it)
                        let font = egui::TextStyle::Small.resolve(ui.style());
                        let need = ui.ctx().fonts_mut(|f| {
                            f.layout_no_wrap(
                                hint.to_owned(),
                                font,
                                p.muted,
                            )
                            .size()
                            .x
                        });
                        if ui.available_width() > need + 8.0 {
                            ui.label(kit::meta(ui, hint));
                        }
                    });
                });
            });
    }

    fn return_key(&self) -> Option<egui::KeyboardShortcut> {
        // (Enter sends: a new line is Shift+Enter; Ctrl+Enter sends: Enter
        // is a new line)
        if self.enter_sends {
            Some(egui::KeyboardShortcut::new(
                egui::Modifiers::SHIFT,
                egui::Key::Enter,
            ))
        } else {
            Some(egui::KeyboardShortcut::new(
                egui::Modifiers::NONE,
                egui::Key::Enter,
            ))
        }
    }

    /// The SIM the message goes from: the conversation's choice, else the
    /// phone's default (Settings), else the phone's own default.
    fn sim_picker(&mut self, ui: &mut Ui) {
        if self.sims.len() < 2 {
            return;
        }
        let now = self.sim_for.or(self.sim_default);
        let shown = now
            .and_then(|id| self.sims.iter().find(|s| s.sub_id == id))
            .map(|s| s.label())
            .unwrap_or_else(|| "Phone's default SIM".into());
        let mut pick: Option<Option<i64>> = None;
        egui::ComboBox::from_label("SIM")
            .selected_text(shown)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(now.is_none(), "Phone's default SIM")
                    .clicked()
                {
                    pick = Some(None);
                }
                for s in &self.sims {
                    if ui
                        .selectable_label(now == Some(s.sub_id), s.label())
                        .clicked()
                    {
                        pick = Some(Some(s.sub_id));
                    }
                }
            })
            .response
            .on_hover_text("The SIM this conversation's messages go from (kept per conversation)");
        if let Some(sub) = pick {
            self.sim_for = sub;
            self.sim_picked = Some((self.selected, sub));
        }
    }

    /// The SIM a send goes from now (-1: the phone's default).
    pub fn sub_id(&self) -> i64 {
        self.sim_for
            .or(self.sim_default)
            .filter(|id| self.sims.iter().any(|s| s.sub_id == *id))
            .unwrap_or(-1)
    }

    /// The check strip above the compose box: what goes where, counted as
    /// the phone counts; Send now (Enter) or Cancel (Esc).
    fn check_strip(&mut self, ui: &mut Ui, c: &Confirm) {
        let p = kit::pal(ui);
        let units = c.text.encode_utf16().count();
        let over = units > crate::messages::MAX_TEXT_UNITS;
        let to: Vec<String> = c.recipients.iter().map(|r| self.num(r)).collect();
        let sim = if self.sims.len() > 1 {
            self.sims
                .iter()
                .find(|s| s.sub_id == self.sub_id())
                .map(|s| format!(" From {}.", s.label()))
                .unwrap_or_else(|| " From the phone's default SIM.".into())
        } else {
            String::new()
        };
        let what = if c.again.is_some() {
            format!(
                "Send again to {}? The phone said this message was never accepted. It is sent with its first name (client_ref): if it had gone after all, it is not sent twice.",
                to.join(", ")
            )
        } else if c.recipients.len() > 1 {
            format!(
                "Send {} separate SMS, one to each of: {}?{sim} {units} characters (as the phone counts them: an emoji is two).",
                c.recipients.len(),
                to.join(", ")
            )
        } else {
            // (a reply to an RCS chat goes as an SMS: said)
            let by = if self.source != Source::Phone {
                " by SMS"
            } else {
                ""
            };
            format!(
                "Send{by} to {}?{sim} {units} characters (as the phone counts them: an emoji is two).",
                to.join(", ")
            )
        };
        let mut answer = None;
        egui::Frame::new()
            .fill(p.accent_soft)
            .corner_radius(kit::radius(ui))
            .inner_margin(egui::Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    kit::icon(ui, Icon::Send, p.accent_strong);
                    ui.add(egui::Label::new(egui::RichText::new(&what).color(p.ink)).wrap());
                    if over {
                        ui.label(
                            egui::RichText::new(format!(
                                "{units} characters - over {}: the phone refuses it",
                                crate::messages::MAX_TEXT_UNITS
                            ))
                            .color(p.bad),
                        );
                    }
                });
                ui.horizontal(|ui| {
                    let send = kit::primary_button_enabled(
                        ui,
                        !over,
                        if c.again.is_some() {
                            "Send again"
                        } else {
                            "Send now"
                        },
                    );
                    if !over && self.check_focus {
                        send.request_focus();
                        self.check_focus = false;
                    }
                    if send.clicked() {
                        answer = Some(true);
                    }
                    if ui
                        .button("Cancel")
                        .on_hover_text("Back to editing (Esc)")
                        .clicked()
                    {
                        answer = Some(false);
                    }
                    ui.label(kit::meta(ui, "Enter sends, Esc goes back"));
                });
            });
        if answer.is_none() {
            ui.input(|i| {
                if i.key_pressed(egui::Key::Escape) {
                    answer = Some(false);
                }
            });
        }
        match answer {
            Some(true) => self.confirm_yes(),
            Some(false) => self.confirm = None,
            None => {}
        }
    }

    /// Where the conversations come from: Android's store, the chat copy,
    /// Google Messages' database (root; asked before it is read) - the
    /// Sources dialog's rows.
    fn sources_rows(&mut self, ui: &mut Ui) {
        let p = kit::pal(ui);
        let mut pick = None;
        let row = |ui: &mut Ui, on: bool, icon: Icon, title: &str, body: &str| {
            ui.horizontal(|ui| {
                kit::icon(ui, icon, if on { p.cool } else { p.muted });
                ui.vertical(|ui| {
                    ui.label(kit::medium(title).color(p.ink));
                    ui.add(egui::Label::new(kit::meta(ui, body)).wrap());
                });
            });
        };
        let src = self.source;
        let (have_rcs, loading_rcs) = (self.rcs.is_some(), self.loading_rcs);
        let (adb_open, over_adb) = (self.adb_open, self.over_adb);
        let mut ask_root = false;
        let mut show_switch = false;
        kit::panel(
            ui,
            "SMS and MMS",
            |ui| {
                if src == Source::Phone {
                    kit::chip(ui, Chip::Ok, "Shown");
                } else if ui.button("Show").clicked() {
                    pick = Some(Source::Phone);
                }
            },
            |ui| {
                row(
                    ui,
                    true,
                    Icon::Sms,
                    "Android's store, through the companion",
                    "What the companion reads from Android's SMS/MMS store: always on.",
                );
            },
        );
        ui.add_space(kit::SPACE[2]);
        kit::panel(
            ui,
            "RCS from Google Messages' database",
            |ui| {
                if src == Source::Root {
                    kit::chip(ui, Chip::Ok, "Shown");
                } else if have_rcs {
                    if ui.button("Show").clicked() {
                        pick = Some(Source::Root);
                    }
                } else {
                    // (the read goes over adb: the mark beside the button
                    // itself, and a shut link says so - review net-9 R9-3)
                    if over_adb {
                        ui.label(
                            egui::RichText::new(crate::linksec::OVER_ADB_MARK)
                                .small()
                                .color(p.warn),
                        )
                        .on_hover_text(crate::ui::wifi::adb_part(crate::ui::Tab::Messages));
                    }
                    if ui
                        .add_enabled(
                            !loading_rcs && adb_open,
                            egui::Button::new(if loading_rcs {
                                "Reading…"
                            } else {
                                "Turn on…"
                            }),
                        )
                        .on_disabled_hover_text(crate::linksec::ADB_PART_SHUT)
                        .clicked()
                    {
                        ask_root = true;
                    }
                }
            },
            |ui| {
                row(ui, have_rcs, Icon::Key, "Needs root", ROOT_NOTE);
                if let Some(b) = &self.rcs {
                    let c = &b.counts;
                    ui.label(kit::meta(
                        ui,
                        format!(
                            "Read: {} conversations, {} chat (RCS) messages, {} SMS, {} MMS{}{}.",
                            c.conversations,
                            c.rcs,
                            c.sms,
                            c.mms,
                            if c.left_out > 0 {
                                format!("; {} left out", c.left_out)
                            } else {
                                String::new()
                            },
                            if c.damaged > 0 {
                                format!("; {} damaged parts of the copy skipped", c.damaged)
                            } else {
                                String::new()
                            }
                        ),
                    ));
                }
                if let Some(e) = &self.rcs_error {
                    ui.label(
                        egui::RichText::new(format!("Google Messages (root): {e}")).color(p.bad),
                    );
                }
            },
        );
        ui.add_space(kit::SPACE[2]);
        kit::panel(
            ui,
            "New RCS messages from notifications",
            |ui| {
                if src == Source::ChatCopy {
                    kit::chip(ui, Chip::Ok, "Shown");
                } else if ui.button("Show").clicked() {
                    pick = Some(Source::ChatCopy);
                }
            },
            |ui| {
                row(
                    ui,
                    !self.chats.is_empty(),
                    Icon::Messages,
                    "The chat copy (no root)",
                    CHAT_COPY_NOTE,
                );
                if let Some(e) = self.chats_error.clone() {
                    ui.label(egui::RichText::new(format!("Chat copy: {e}")).color(p.bad));
                    if e.contains("is off on the phone")
                        && ui
                            .button("Show the switch on the phone")
                            .on_hover_text(
                                "Opens the companion app at the switch: turn it on there",
                            )
                            .clicked()
                    {
                        show_switch = true;
                    }
                } else if self.loading_chats {
                    ui.label(kit::meta(ui, "Reading the chat copy…"));
                }
            },
        );
        if ask_root {
            self.rcs_ask = true;
        }
        if show_switch {
            self.cmd(MsgCmd::ShowSwitch("chat_copy"));
        }
        if let Some(s) = pick {
            self.set_source(s);
        }
    }

    /// The source shown, in a line above the list when it is not Android's
    /// store (each of the others says what it is).
    fn source_note(&mut self, ui: &mut Ui) {
        match self.source {
            Source::Phone => {}
            Source::ChatCopy => {
                if kit::banner(ui, Banner::Cool, CHAT_COPY_NOTE, &["Back to SMS"], false).is_some()
                {
                    self.set_source(Source::Phone);
                }
            }
            Source::Root => {
                if kit::banner(ui, Banner::Cool, ROOT_NOTE, &["Back to SMS"], false).is_some() {
                    self.set_source(Source::Phone);
                }
            }
        }
    }

    /// "Why are messages missing?": what the phone has, what is shown, what
    /// can't be read and why (`messages.stats`, counts only) - opened by
    /// itself when RCS is likely.
    pub fn why_card(&mut self, ui: &mut Ui) {
        if self.source != Source::Phone || !self.connected {
            return;
        }
        let rcs = self.stats.as_ref().is_some_and(|s| s.rcs_likely());
        let header = if rcs {
            "Why are messages missing? (RCS likely)"
        } else {
            "Why are messages missing?"
        };
        let mut open = self.show_why;
        let resp = egui::CollapsingHeader::new(header)
            .id_salt("why-missing")
            .open(Some(open))
            .show(ui, |ui| match (&self.stats, &self.stats_error) {
                (Some(s), _) => {
                    let e = s.explain(self.threads.len());
                    ui.label(&e.summary);
                    ui.label(&e.shown);
                    for r in &e.reasons {
                        ui.add(egui::Label::new(format!("• {r}")).wrap());
                    }
                    if e.reasons.is_empty() {
                        ui.label(
                            "Nothing is held back: every SMS and MMS of Android's store is shown.",
                        );
                    }
                    if e.rcs_likely {
                        ui.add(
                            egui::Label::new(RichText::new(
                                "RCS chats can be shown two ways: \"Chat copy\" keeps new chats from the notifications from now on (a switch in the companion app); \"Google Messages (root)\" reads them all from its database, on a rooted phone.",
                            ).strong())
                            .wrap(),
                        );
                    }
                }
                (None, Some(e)) => {
                    ui.add(egui::Label::new(RichText::new(e).weak()).wrap());
                    ui.add(egui::Label::new(RichText::new(NO_SMS).weak()).wrap());
                }
                (None, None) => {
                    ui.label(RichText::new("Counting what the phone has…").weak());
                }
            });
        if resp.header_response.clicked() {
            open = !open;
        }
        self.show_why = open;
    }

    /// A permission the companion lacks: what it is for, how it is granted
    /// on the phone, and "Grant over ADB" - only on this click, never by
    /// itself (the user's U2).
    fn missing_card(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        if self.missing.is_empty() && self.grant_note.is_none() {
            return;
        }
        let mut grant: Vec<(String, String)> = Vec::new();
        let mut hide = false;
        let pal = kit::pal(ui);
        // (one strip for the permissions missing, each with what it is for
        // and its grant - DESIGN "Permissions missing")
        egui::Frame::new()
            .fill(pal.warn_soft)
            .corner_radius(kit::radius(ui))
            .inner_margin(egui::Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                for (package, permission) in &self.missing {
                    ui.label(crate::messages::permission_text(permission));
                    let busy = self.granting.contains(permission);
                    if ui
                    .add_enabled(
                        !busy,
                        egui::Button::new(if busy {
                            format!("Granting {permission}…")
                        } else {
                            format!("Grant {permission} over ADB")
                        }),
                    )
                    .on_hover_text(format!(
                        "pm grant {package} android.permission.{permission} - on this phone, now"
                    ))
                    .clicked()
                {
                    grant.push((package.clone(), permission.clone()));
                }
                }
                if let Some((t, err)) = &self.grant_note {
                    if *err {
                        error_label(ui, t);
                    } else {
                        ui.label(RichText::new(t).weak());
                    }
                }
                ui.horizontal(|ui| {
                    let open: Vec<(String, String)> = self
                        .missing
                        .iter()
                        .filter(|(_, p)| !self.granting.contains(p))
                        .cloned()
                        .collect();
                    if open.len() > 1
                        && ui
                            .button(format!("Grant all {} over ADB", open.len()))
                            .clicked()
                    {
                        grant = open;
                    }
                    if ui.button("Hide").clicked() {
                        hide = true;
                    }
                });
            });
        // (only on this click, never by itself: the user's U2; the answer
        // comes back to this tab, which reads the lists again - MR-M1)
        for (package, permission) in grant {
            if self.granting.contains(&permission) {
                continue;
            }
            self.granting.push(permission.clone());
            self.grant_note = None;
            crate::ops::change(
                jobs,
                key.clone(),
                dev.clone(),
                crate::jobs::Pane::Messages,
                crate::ops::Change::CompanionPermission {
                    package,
                    permission,
                },
            );
        }
        if hide {
            self.missing.clear();
            self.grant_note = None;
        }
    }

    /// The errors kept (each can be hidden) and the last notice (a number
    /// in them masked in privacy mode).
    pub fn notice_line(&mut self, ui: &mut Ui) {
        let mut hide = None;
        let errors: Vec<String> = self.errors.iter().map(|(_, t)| self.said(t)).collect();
        for (i, t) in errors.iter().enumerate() {
            // (an error stays until the same request works, or is hidden)
            if kit::banner(ui, Banner::Bad, t, &[], true).is_some() {
                hide = Some(i);
            }
            ui.add_space(4.0);
        }
        if let Some(i) = hide {
            let (_, t) = self.errors.remove(i);
            if self.notice.as_ref().is_some_and(|(n, _)| *n == t) {
                self.notice = None;
            }
        }
        if let Some((t, err)) = &self.notice {
            // (an error kept above is not said twice)
            if *err && self.errors.iter().any(|(_, e)| e == t) {
                return;
            }
            let t = self.said(t);
            if *err {
                error_label(ui, &t)
            } else {
                ui.label(kit::meta(ui, t));
            }
        }
    }

    /// While this pane's privacy switch is on: the cache blocked at once
    /// (lock-free; the App lifts it when privacy goes off).
    pub fn block_cache_now(&self) {
        if self.privacy
            && let Some(c) = &self.cache
        {
            c.block(Some(buddy_cache::Block::Privacy));
        }
    }

    /// The worker told when the cache may or may not be used now (the
    /// setting, privacy mode) - once per change, retried while its queue is
    /// full; App::sync_privacy calls it for every phone on every frame
    /// (the cache itself enforces it anyway: buddy_cache::Cache::block).
    pub fn cache_tell(&mut self) {
        let now = if self.privacy {
            crate::cache::why_off(true, true)
        } else {
            self.cache_not_now.clone()
        };
        if self.cache_told.as_ref() == Some(&now) {
            return;
        }
        if let Some(h) = &self.handle
            && h.send(MsgCmd::CacheMode(now.clone()))
        {
            self.cache_told = Some(now);
        }
    }

    /// One line on the cache: what is shown came from it (and when it was
    /// synced), a sync's progress, or why there is none.
    pub fn cache_strip(&mut self, ui: &mut Ui) {
        let Some(v) = self.cache_view.clone() else {
            return;
        };
        let mut text = cache_text(&v, crate::cache::clock_text);
        // (this conversation: its last read failed - what shows is the
        // cache's, not the phone's now)
        if self.selected.is_some_and(|t| v.stale.contains(&t)) && v.off.is_none() {
            if !text.is_empty() {
                text.push_str(" · ");
            }
            text.push_str("this conversation is from the cache: its last sync failed");
        }
        if text.is_empty() {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            if v.progress.is_some() {
                ui.spinner();
            }
            ui.label(kit::meta(ui, text)).on_hover_text(
                "buddy keeps this phone's messages, contacts and call log in an encrypted local \
                 cache, its key in the system's keyring (docs/CACHE.md). Settings → Privacy and \
                 messages → Local cache: turn it off, clear it, or read everything again.",
            );
        });
        ui.add_space(2.0);
    }

    /// Sends that are not done, and those not sent: never silently gone.
    pub fn outbox_strip(&mut self, ui: &mut Ui) {
        let open: Vec<Entry> = self
            .outbox
            .iter()
            .filter(|e| !matches!(e.summary(), Summary::Sent | Summary::Delivered))
            .cloned()
            .collect();
        if open.is_empty() {
            return;
        }
        let pal = crate::theme::palette(ui.ctx());
        kit::panel(
            ui,
            "Outbox",
            |_| {},
            |ui| {
                for e in &open {
                    ui.horizontal(|ui| {
                        let (mark, color) = match e.summary() {
                            Summary::Uncertain => ("?", pal.warn),
                            Summary::NotSent => ("not sent", pal.bad),
                            Summary::Failed => ("failed", pal.bad),
                            Summary::Queued => ("queued", pal.muted),
                            _ => ("sending", pal.muted),
                        };
                        ui.colored_label(color, RichText::new(mark).strong());
                        let to: Vec<String> = e.recipients.iter().map(|r| self.num(r)).collect();
                        ui.label(to.join(", "));
                        ui.label(
                            RichText::new(self.body(&e.text.chars().take(60).collect::<String>()))
                                .weak(),
                        );
                        if !e.note.is_empty() {
                            ui.label(RichText::new(self.said(&e.note)).small().weak());
                        }
                        match e.summary() {
                            Summary::Uncertain | Summary::Sending => {
                                if ui.small_button("Ask the phone").clicked() {
                                    self.cmd(MsgCmd::Check(e.client_ref.clone()));
                                }
                            }
                            // (only a send proven not sent is offered again)
                            Summary::NotSent if ui.small_button("Send again…").clicked() => {
                                self.ask_send(
                                    e.recipients.clone(),
                                    e.text.clone(),
                                    Some(e.client_ref.clone()),
                                );
                            }
                            _ => {}
                        }
                        if ui.small_button("Forget…").clicked() {
                            self.forget = Some(Forget::Ask(e.client_ref.clone()));
                        }
                    });
                }
            },
        );
    }

    /// What the conversation list says above (or instead of) its rows:
    /// loading, empty, not connected, more than kept (MR-M2, MR-M3).
    fn threads_state(&self) -> Option<String> {
        match self.source {
            Source::Phone => {}
            Source::ChatCopy => {
                return (self.src_threads.is_empty() && !self.loading_chats).then(|| {
                    "No chat messages kept: the companion keeps them only while its switch \"Keep a copy of new chat messages\" is on, from then on.".into()
                });
            }
            Source::Root => {
                return self.src_threads.is_empty().then(|| {
                    if self.loading_rcs {
                        "Reading Google Messages' database…".into()
                    } else {
                        "Not read: click \"Google Messages (root)…\" above.".into()
                    }
                });
            }
        }
        let n = self.threads.len();
        if n == 0 {
            return Some(if self.loading_threads {
                "Loading the conversations…".into()
            } else if self.connected {
                "No conversations in the phone's SMS/MMS store.".into()
            } else if self.handle.is_some() {
                "Not connected to the companion: the conversations are read once it is.".into()
            } else {
                "Connect to the companion to see the conversations.".into()
            });
        }
        if self.loading_threads {
            Some(format!("Loading… {n} so far"))
        } else if self.threads_more {
            Some(format!(
                "The newest {n} conversations are shown: older ones are not read (to keep the program quick)."
            ))
        } else {
            None
        }
    }

    /// What the conversation pane says: loading, no SMS (RCS), a new
    /// message, nothing picked (MR-M3).
    fn conversation_state(&self) -> Option<String> {
        if self.selected.is_none() {
            let to = parse_recipients(&self.to);
            return Some(if to.is_empty() {
                "Pick a conversation on the left, or write to a number below.".into()
            } else {
                let to: Vec<String> = to.iter().map(|n| self.num(n)).collect();
                format!(
                    "New message to {} - there is no conversation with this number yet.",
                    to.join(", ")
                )
            });
        }
        if self.loading_messages {
            return Some("Loading the messages…".into());
        }
        if !self.messages.is_empty() {
            return None;
        }
        if self.source != Source::Phone {
            return Some("No messages kept for this conversation.".into());
        }
        // (a failed read is not an empty conversation)
        Some(if self.errors.iter().any(|(w, _)| w == "Messages") {
            "The messages could not be read (the error above says why).".into()
        } else {
            NO_SMS.to_owned()
        })
    }

    /// What the contact list says above (or instead of) its rows:
    /// loading, empty, "showing N of M" (MR-M2, MR-M3).
    fn contacts_state(&self) -> Option<String> {
        let n = self.contacts.len();
        if n == 0 {
            return Some(if self.loading_contacts {
                "Loading the contacts…".into()
            } else if self.connected {
                "No contacts on the phone (or none the companion may read).".into()
            } else if self.handle.is_some() {
                "Not connected to the companion: the contacts are read once it is.".into()
            } else {
                "Connect to the companion to see the contacts.".into()
            });
        }
        match (self.loading_contacts, self.contacts_total) {
            (true, Some(t)) => Some(format!("Loading… {n} of {t}")),
            (true, None) => Some(format!("Loading… {n} so far")),
            (false, Some(t)) if t > n as u64 => Some(format!(
                "Showing {n} of {t} contacts: the rest are not read (to keep the program quick)."
            )),
            _ => Some(format!("{n} contacts")),
        }
    }

    /// The number of a contact a click on its name opens: the one with a
    /// conversation, else the first.
    fn number_of(&self, c: &Contact) -> Option<String> {
        let numbers: Vec<String> = c
            .numbers
            .iter()
            .map(|(n, norm, _)| {
                if norm.is_empty() {
                    n.clone()
                } else {
                    norm.clone()
                }
            })
            .collect();
        numbers
            .iter()
            .find(|n| {
                self.threads
                    .iter()
                    .any(|t| t.addresses.len() == 1 && same_number(&t.addresses[0], n))
            })
            .or(numbers.first())
            .cloned()
    }

    pub fn contacts_view(&mut self, ui: &mut Ui) {
        if let Some(t) = self.contacts_state() {
            ui.label(RichText::new(t).weak());
        }
        let row_h = ui.text_style_height(&egui::TextStyle::Body) + 6.0;
        let mut to = None;
        let mut no_number = false;
        egui::ScrollArea::vertical()
            .id_salt("contacts")
            .auto_shrink([false, false])
            .show_rows(ui, row_h, self.contacts.len(), |ui, range| {
                for c in &self.contacts[range] {
                    ui.horizontal(|ui| {
                        let name = format!(
                            "{}{}",
                            if c.starred { "★ " } else { "" },
                            self.name(&c.name)
                        );
                        // (the name acts too: its conversation, or a new
                        // message - MR-L1)
                        if c.numbers.is_empty() {
                            if ui
                                .add(egui::Button::new(RichText::new(name).weak()).frame(false))
                                .on_hover_text("This contact has no phone number")
                                .clicked()
                            {
                                no_number = true;
                            }
                            ui.label(RichText::new("no phone number").weak().italics());
                            return;
                        }
                        if ui
                            .add(egui::Button::new(RichText::new(name).strong()).frame(false))
                            .on_hover_text("Open the conversation (or write a new message)")
                            .clicked()
                        {
                            to = self.number_of(c);
                        }
                        for (n, norm, kind) in &c.numbers {
                            if ui
                                .small_button(format!("{} ({kind})", self.num(n)))
                                .on_hover_text(
                                    "Open the conversation with this number (or write a new message)",
                                )
                                .clicked()
                            {
                                to = Some(if norm.is_empty() {
                                    n.clone()
                                } else {
                                    norm.clone()
                                });
                            }
                        }
                    });
                }
            });
        if let Some(n) = to {
            self.open_number(&n);
        } else if no_number {
            self.notice = Some((
                "This contact has no phone number: there is nothing to write to.".into(),
                false,
            ));
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        let p = crate::theme::palette(ctx);
        // the sources (DESIGN: "Sources and RCS"): Android's store, RCS from
        // Google Messages' database (root, asked first), the chat copy
        if self.show_sources && !self.rcs_ask {
            let mut close = false;
            let m = egui::Modal::new(egui::Id::unique("msg-sources"))
                .backdrop_color(p.scrim)
                .show(ctx, |ui| {
                    ui.set_max_width(560.0);
                    ui.horizontal(|ui| {
                        kit::icon(ui, Icon::Messages, p.ink_2);
                        ui.label(kit::medium("Where messages come from").text_style(egui::TextStyle::Heading));
                    });
                    ui.add(egui::Label::new(kit::secondary(ui, "Android's store has SMS and MMS. RCS chats live in Google Messages' own store: they can be read with root, or kept from the notifications from now on. Nothing is written on the phone.")).wrap());
                    ui.add_space(kit::SPACE[3]);
                    egui::ScrollArea::vertical()
                        .max_height(ctx.content_rect().height() * 0.6)
                        .show(ui, |ui| self.sources_rows(ui));
                    ui.add_space(kit::SPACE[3]);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Close").clicked() {
                            close = true;
                        }
                    });
                });
            if close || m.should_close() {
                self.show_sources = false;
            }
        }
        if self.rcs_ask {
            let mut answer = None;
            let modal = egui::Modal::new(egui::Id::unique("msg-rcs-root"))
                .backdrop_color(p.scrim)
                .show(ctx, |ui| {
                    ui.set_max_width(520.0);
                    ui.label(
                        kit::medium("Read Google Messages' database (root)?")
                            .text_style(egui::TextStyle::Heading),
                    );
                    ui.add(egui::Label::new(crate::rcs::NOTICE).wrap());
                    ui.add_space(kit::SPACE[3]);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if kit::primary_button(ui, "Read it").clicked() {
                            answer = Some(true);
                        }
                        let cancel = ui.button("Cancel");
                        if ui.memory(|m| m.focused().is_none()) {
                            cancel.request_focus();
                        }
                        if cancel.clicked() {
                            answer = Some(false);
                        }
                    });
                });
            if modal.should_close() && answer.is_none() {
                answer = Some(false);
            }
            match answer {
                Some(true) => {
                    self.rcs_ask = false;
                    self.rcs_error = None;
                    if self.cmd(MsgCmd::ReadRcs) {
                        self.loading_rcs = true;
                    }
                }
                Some(false) => self.rcs_ask = false,
                None => {}
            }
        }
        if let Some(Forget::Ask(r)) = self.forget.clone() {
            let mut answer = None;
            egui::Modal::new(egui::Id::unique("msg-forget"))
                .backdrop_color(p.scrim)
                .show(ctx, |ui| {
                    ui.set_max_width(480.0);
                    ui.label(kit::medium("Forget this send?").text_style(egui::TextStyle::Heading));
                    ui.add(egui::Label::new("It leaves the outbox. If the phone did not say whether it went, it may still have been sent - the phone is not asked any more.").wrap());
                    ui.add_space(kit::SPACE[3]);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Forget").clicked() {
                            answer = Some(true);
                        }
                        let cancel = ui.button("Cancel");
                        if ui.memory(|m| m.focused().is_none()) {
                            cancel.request_focus();
                        }
                        if cancel.clicked() {
                            answer = Some(false);
                        }
                    });
                });
            match answer {
                Some(true) => {
                    self.cmd(MsgCmd::Forget(r.clone()));
                    if self.outbox_pick.as_deref() == Some(r.as_str()) {
                        self.outbox_pick = None;
                    }
                    self.forget = None;
                }
                Some(false) => self.forget = None,
                None => {}
            }
        }
    }
}

/// A message's time as the bubble shows it (UTC, as the Files tab's
/// dates): "2026-11-29 16:35".
fn when(ms: u64) -> String {
    if ms == 0 {
        return String::new();
    }
    super::filelist::when(i64::try_from(ms / 1000).unwrap_or(0))
}

/// The cache strip's words (`clock`: a moment as the computer's time).
pub fn cache_text(v: &crate::messages::CacheView, clock: fn(u64) -> String) -> String {
    let when = v
        .synced_ms
        .map(|t| format!("last synced {}", clock(t)))
        .unwrap_or_else(|| "not synced yet".into());
    if let Some(why) = &v.off {
        // (said only where it means something: no keyring, locked, privacy)
        return if why == "not open yet" {
            String::new()
        } else {
            format!("Not cached: {why}")
        };
    }
    let progress = v
        .progress
        .map(|(n, of)| format!(" · syncing {n} of {of} conversations"))
        .unwrap_or_default();
    let stale = match v.stale.len() {
        0 => String::new(),
        1 => " · 1 conversation not synced".into(),
        n => format!(" · {n} conversations not synced"),
    };
    let progress = progress + &stale;
    let mut text = if v.from_cache || (!stale.is_empty() && v.progress.is_none()) {
        format!("From cache, {when}{progress}")
    } else if !progress.is_empty() {
        format!("Cached, {when}{progress}")
    } else {
        format!("Cached · {when}")
    };
    // (a list the phone read far shorter than kept: what shows of it is
    // the cache's - review cache-030, D1)
    for h in &v.held {
        text.push_str(" · kept from the cache: ");
        text.push_str(h);
    }
    text
}

/// "a, b; c" -> ["a", "b", "c"] (the companion normalizes and checks them).
pub fn parse_recipients(s: &str) -> Vec<String> {
    s.split([',', ';'])
        .map(|x| x.trim().to_owned())
        .filter(|x| !x.is_empty())
        .take(10)
        .collect()
}

/// The bubbles' font (16 pt).
fn bubble_style() -> egui::FontId {
    crate::theme::named_font(crate::theme::BUBBLE)
}

/// A message of yours (sent from this phone).
fn mine(m: &Message) -> bool {
    matches!(
        m.folder.as_str(),
        "sent" | "outbox" | "queued" | "failed" | "draft"
    )
}

/// One item of a thread: a day's separator, or a bubble (the first and
/// the last of its run).
#[derive(Clone, Debug, PartialEq)]
enum Item {
    Day(String),
    Bubble { i: usize, first: bool, last: bool },
}

/// The thread's items: a separator at each new day (local), bubbles in
/// runs - the same sender, at most 5 minutes apart.
fn items_of(msgs: &[Message]) -> Vec<Item> {
    let mut out = Vec::with_capacity(msgs.len() + 8);
    let mut last_day: Option<i64> = None;
    for (i, m) in msgs.iter().enumerate() {
        let day = local_day(m.date);
        if last_day != Some(day) {
            out.push(Item::Day(day_label(m.date)));
            last_day = Some(day);
        }
        let same = |a: &Message, b: &Message| {
            mine(a) == mine(b)
                && (mine(a) || a.address == b.address)
                && a.date.abs_diff(b.date) <= 5 * 60 * 1000
                && local_day(a.date) == local_day(b.date)
        };
        let first = i == 0 || !same(&msgs[i - 1], m);
        let last = i + 1 == msgs.len() || !same(m, &msgs[i + 1]);
        out.push(Item::Bubble { i, first, last });
    }
    out
}

/// What a message of yours in the phone's store says about itself:
/// delivered (the phone has the report), sent, sending, not sent.
fn store_state(
    m: &Message,
    p: &crate::theme::Palette,
) -> (Icon, &'static str, crate::theme::Colour) {
    match (m.folder.as_str(), m.status.as_str()) {
        ("outbox" | "queued", _) => (Icon::Clock, "Sending…", p.muted),
        ("failed", _) => (Icon::Alert, "Not sent", p.bad),
        (_, "complete") => (Icon::Check2, "Delivered", p.cool),
        (_, "failed") => (Icon::Alert, "Not delivered", p.bad),
        (_, "pending") => (Icon::Check, "Sent", p.muted),
        _ => (Icon::Check, "Sent", p.muted),
    }
}

/// How a state is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tone {
    Muted,
    Cool,
    Warn,
    Bad,
}

/// An outbox entry's state in words (and its tone): never by colour alone.
fn delivery_word(s: Summary) -> (&'static str, Tone) {
    match s {
        Summary::Queued => ("Waiting", Tone::Muted),
        Summary::Sending => ("Sending…", Tone::Muted),
        Summary::Sent => ("Sent", Tone::Muted),
        Summary::Delivered => ("Delivered", Tone::Cool),
        Summary::Uncertain => ("The phone did not say whether it went", Tone::Warn),
        Summary::NotSent => ("Not sent", Tone::Bad),
        Summary::Failed => ("Failed", Tone::Bad),
    }
}

/// A text on one line: control characters as spaces, at most `n`
/// characters.
fn one_line(t: &str, n: usize) -> String {
    t.chars()
        .take(n)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// A line with every match of `q` (lower case) marked in the accent's
/// soft colour (search results).
fn highlight(
    line: &str,
    q: &str,
    p: &crate::theme::Palette,
    style: &egui::Style,
) -> egui::text::LayoutJob {
    let font = egui::TextStyle::Body.resolve(style);
    let plain = egui::TextFormat::simple(font.clone(), p.ink);
    let mut hit = egui::TextFormat::simple(font, p.ink);
    hit.background = p.accent_soft;
    let mut job = egui::text::LayoutJob::default();
    let lower = line.to_lowercase();
    // (lower case can change lengths: then no marks, the line as it is)
    if lower.len() != line.len() || q.is_empty() {
        job.append(line, 0.0, plain);
        return job;
    }
    let mut at = 0;
    while let Some(k) = lower[at..].find(q) {
        let s = at + k;
        let e = s + q.len();
        if !line.is_char_boundary(s) || !line.is_char_boundary(e) {
            break;
        }
        job.append(&line[at..s], 0.0, plain.clone());
        job.append(&line[s..e], 0.0, hit.clone());
        at = e;
    }
    job.append(&line[at..], 0.0, plain);
    job
}

/// A UTC moment (ms) as the computer's local seconds since 1970.
fn local_secs(ms: u64) -> i64 {
    let utc = i64::try_from(ms / 1000).unwrap_or(0);
    utc + crate::localtime::offset(utc)
}

/// The local day number of a moment (days since 1970).
fn local_day(ms: u64) -> i64 {
    local_secs(ms).div_euclid(86_400)
}

/// The civil date of a day number: (year, month 1..12, day 1..31)
/// (Howard Hinnant's algorithm).
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const WEEKDAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];

fn today() -> i64 {
    local_day(buddy_messages::outbox::now_ms())
}

/// "08:06" (local, 24 h).
fn when_time(ms: u64) -> String {
    if ms == 0 {
        return String::new();
    }
    let s = local_secs(ms).rem_euclid(86_400);
    format!("{:02}:{:02}", s / 3600, (s / 60) % 60)
}

/// A day's separator: "Today", "Yesterday", "Mon 30 Nov" (a year when
/// it is not this one).
fn day_label(ms: u64) -> String {
    let d = local_day(ms);
    let t = today();
    if d == t {
        return "Today".into();
    }
    if d == t - 1 {
        return "Yesterday".into();
    }
    let (y, m, day) = civil(d);
    let wd = WEEKDAYS[d.rem_euclid(7) as usize];
    let (ty, _, _) = civil(t);
    if y == ty {
        format!("{wd} {day} {}", MONTHS[m as usize - 1])
    } else {
        format!("{wd} {day} {} {y}", MONTHS[m as usize - 1])
    }
}

/// A conversation's time in the list: "09:40" today, "Yesterday", the
/// weekday within a week, else "28 Nov".
fn when_short(ms: u64) -> String {
    if ms == 0 {
        return String::new();
    }
    let d = local_day(ms);
    let t = today();
    if d == t {
        return when_time(ms);
    }
    if d == t - 1 {
        return "Yesterday".into();
    }
    if (t - 6..t).contains(&d) {
        return WEEKDAYS[d.rem_euclid(7) as usize].into();
    }
    let (y, m, day) = civil(d);
    let (ty, _, _) = civil(t);
    if y == ty {
        format!("{day} {}", MONTHS[m as usize - 1])
    } else {
        format!("{day} {} {y}", MONTHS[m as usize - 1])
    }
}

/// The full local date and time (a bubble's hover).
fn when_long(ms: u64) -> String {
    if ms == 0 {
        return String::new();
    }
    let d = local_day(ms);
    let (y, m, day) = civil(d);
    let zone = if crate::localtime::local() {
        ""
    } else {
        " UTC"
    };
    format!(
        "{} {day} {} {y}, {}{zone}",
        WEEKDAYS[d.rem_euclid(7) as usize],
        MONTHS[m as usize - 1],
        when_time(ms)
    )
}

/// A character the GSM 7-bit alphabet has (160 to an SMS); others make it
/// UCS-2 (70).
fn gsm7(c: char) -> bool {
    (c.is_ascii() && (c == '\n' || c == '\r' || !c.is_ascii_control()))
        || "£¥èéùìòÇØøÅåΔ_ΦΓΛΩΠΨΣΘΞÆæßÉÄÖÑÜ§¿äöñüà€".contains(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The text a frame painted, one string per piece of text (only the
    /// glyphs laid out: a cut line ends in "…").
    fn painted(out: &egui::FullOutput) -> Vec<String> {
        fn walk(s: &egui::Shape, out: &mut Vec<String>) {
            match s {
                egui::Shape::Text(t) => out.push(
                    t.galley
                        .rows
                        .iter()
                        .map(|r| r.row.glyphs.iter().map(|g| g.chr).collect::<String>())
                        .collect::<Vec<_>>()
                        .join("\n"),
                ),
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut v = Vec::new();
        for c in &out.shapes {
            walk(&c.shape, &mut v);
        }
        v
    }

    fn pane(privacy: bool) -> MessagesPane {
        MessagesPane {
            privacy,
            threads: vec![
                Thread {
                    id: 1,
                    date: 0,
                    unread: 2,
                    snippet: "See you at the station at eight".into(),
                    title: "Ada Lovelace".into(),
                    addresses: vec!["+15555215554".into()],
                },
                Thread {
                    id: 2,
                    date: 0,
                    unread: 0,
                    snippet: "A very long message that goes on and on, far wider than the list of conversations is, and then some more\nwith a second line".into(),
                    title: "Charles Babbage".into(),
                    addresses: vec!["+15555215556".into()],
                },
            ],
            ..MessagesPane::default()
        }
    }

    /// "Why are messages missing?": the counts, what can't be read and why,
    /// and - Google Messages the SMS app, conversations with nothing in the
    /// store - "RCS likely" with the two ways to RCS.
    #[test]
    fn why_messages_are_missing_is_said_with_rcs_likely() {
        let stats = buddy_messages::stats::PhoneStats::parse(&serde_json::json!({
            "android": {"sdk_int": 35, "release": "15"}, "default_sms_app": false,
            "default_sms_package": "com.google.android.apps.messaging", "restricted": true,
            "sub_filter": true, "profile": {"managed": false, "profiles": 1}, "read_sms_op": "allow",
            "threads": {"total": 3, "message_count_sum": 4, "count_zero": 1, "empty": 1,
                        "none_readable": 0, "partly_readable": 1},
            "sms": {"total": 3, "by_type": {"1": 2, "2": 1}}, "mms": {"total": 0, "by_box": {}, "by_type": {}},
            "orphans": {"threads": 0, "messages": 0}, "hidden": 1,
            "chat_copy": {"on": false, "kept": 0}}))
        .unwrap();
        let m = MessagesPane {
            connected: true,
            show_why: true,
            stats: Some(stats),
            ..pane(false)
        };
        let mut h = egui_kittest::Harness::builder()
            .with_size([900.0, 700.0])
            .build_ui_state(|ui, m: &mut MessagesPane| m.why_card(ui), m);
        h.run();
        let p = painted(h.output()).join("\n");
        assert!(p.contains("Why are messages missing? (RCS likely)"), "{p}");
        assert!(p.contains("3 SMS, 0 MMS in 3 conversations"), "{p}");
        assert!(p.contains("Not readable: 1 message"), "{p}");
        assert!(p.contains("Google Messages is the default SMS app"), "{p}");
        assert!(p.contains("Chat copy"), "{p}");
    }

    /// Google Messages' database (root): chats and SMS in one conversation,
    /// each bubble saying which it is.
    #[test]
    fn the_root_view_says_which_kind_each_message_is() {
        let msg = |id: u64, kind: &str, folder: &str, body: &str| Message {
            kind: kind.into(),
            id,
            date: 1_764_150_000_000 + id,
            folder: folder.into(),
            address: String::new(),
            body: body.into(),
            status: String::new(),
            attachments: Vec::new(),
            thread_id: 0,
            part_ids: Vec::new(),
        };
        let mut m = MessagesPane {
            connected: true,
            source: Source::Root,
            src_threads: vec![Thread {
                id: 1 << 62,
                date: 0,
                unread: 0,
                snippet: "1 SMS, 0 MMS, 1 chat".into(),
                title: "Ada Example".into(),
                addresses: vec!["+15555550101".into()],
            }],
            ..MessagesPane::default()
        };
        m.selected = Some(1 << 62);
        m.messages = vec![
            msg(1, "sms", "inbox", "by SMS"),
            msg(2, "rcs", "sent", "by chat"),
        ];
        // (the bubbles' arrows need the program's own fonts)
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx);
        let raw = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 500.0),
            )),
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw(), |ui| m.threads_view(ui));
        for _ in 0..2 {
            // (no renderer here: the textures are let go)
            out.textures_delta.clear();
            out = ctx.run_ui(raw(), |ui| m.threads_view(ui));
        }
        out.textures_delta.clear();
        let p = painted(&out).join("\n");
        assert!(p.contains("Ada Example"), "{p}");
        // (each bubble: its text, and under it which kind it is)
        let lines: Vec<&str> = p.lines().collect();
        let at = |t: &str| lines.iter().position(|l| *l == t);
        let (sms, chat) = (at("by SMS").expect(&p), at("by chat").expect(&p));
        assert_eq!(lines.get(sms + 1), Some(&"SMS"), "{p}");
        assert_eq!(lines.get(chat + 1), Some(&"RCS chat"), "{p}");
    }

    /// A conversation row shows the name with the unread count, and below
    /// it one line of the last message - not "Name…" alone (the two lines
    /// were one button cut to one line).
    #[test]
    fn a_conversation_row_shows_the_name_the_count_and_a_line_of_the_text() {
        let mut h = egui_kittest::Harness::builder()
            .with_size([900.0, 500.0])
            .build_ui_state(|ui, m: &mut MessagesPane| m.threads_view(ui), pane(false));
        h.run();
        let p = painted(h.output());
        assert!(p.iter().any(|t| t == "Ada Lovelace"), "{p:?}");
        // (the unread count: a pill with the number; "2 new" for a screen
        // reader, below)
        assert!(p.iter().any(|t| t == "2"), "{p:?}");
        assert!(
            p.iter().any(|t| t == "See you at the station at eight"),
            "{p:?}"
        );
        assert!(p.iter().any(|t| t == "Charles Babbage"), "{p:?}");
        // a long one: one line, cut to the width
        let long = p
            .iter()
            .find(|t| t.starts_with("A very long message"))
            .unwrap_or_else(|| panic!("{p:?}"));
        assert!(!long.contains('\n') && long.ends_with('…'), "{long:?}");
        // one button a conversation, named for a screen reader
        use egui_kittest::kittest::Queryable as _;
        h.get_by_label("Ada Lovelace, 2 new: See you at the station at eight")
            .click();
        h.run();
        assert_eq!(h.state().selected, Some(1));
    }

    /// Privacy mode: the numbers masked, no text of a message - the
    /// unread count stays.
    #[test]
    fn privacy_mode_hides_the_text_of_a_conversation_row() {
        let mut h = egui_kittest::Harness::builder()
            .with_size([900.0, 500.0])
            .build_ui_state(|ui, m: &mut MessagesPane| m.threads_view(ui), pane(true));
        h.run();
        let p = painted(h.output());
        let all = p.join("\n");
        for secret in ["See you", "A very long", "Ada", "Charles", "+15555215554"] {
            assert!(
                !all.contains(secret),
                "{secret:?} shown in privacy mode: {p:?}"
            );
        }
        // the last line: a hatch of a fixed width, said as hidden; the
        // count stays
        use egui_kittest::kittest::Queryable as _;
        assert!(
            h.query_by_label_contains("2 new: hidden by privacy mode")
                .is_some(),
            "{p:?}"
        );
        assert!(p.iter().any(|t| t == "2"), "{p:?}");
        assert!(
            p.iter().any(|t| t == &masked_number("+15555215554")),
            "{p:?}"
        );
    }

    /// Every piece of text a frame shows: painted, and in the a11y tree
    /// (labels and values).
    fn shown(h: &egui_kittest::Harness<'_, MessagesPane>) -> String {
        use egui_kittest::kittest::{NodeT as _, Queryable as _};
        let mut all = painted(h.output());
        for n in h.query_all_by(|_| true) {
            let n = n.accesskit_node();
            all.extend(n.label());
            all.extend(n.value());
        }
        all.join("\n")
    }

    /// Review 8, N8-L1: in privacy mode a picked conversation's number goes
    /// to the To: field masked (the real one kept for the send); the text
    /// typed is masked too.
    #[test]
    fn privacy_mode_masks_the_to_field_after_a_pick_and_the_compose_text() {
        use egui_kittest::kittest::Queryable as _;
        let mut h = egui_kittest::Harness::builder()
            .with_size([900.0, 500.0])
            .build_ui_state(
                |ui, m: &mut MessagesPane| m.threads_view(ui),
                MessagesPane {
                    text: "meet me at the harbour".into(),
                    ..pane(true)
                },
            );
        h.run();
        h.get_by_label_contains(&masked_number("+15555215554"))
            .click();
        h.run();
        h.run();
        // the real number is kept for the send
        assert_eq!(h.state().to, "+15555215554");
        let all = shown(&h);
        for secret in ["5555215554", "harbour"] {
            assert!(
                !all.contains(secret),
                "{secret:?} shown in privacy mode: {all}"
            );
        }
        assert!(all.contains(&masked_number("+15555215554")), "{all}");
        // privacy off: the field is the number again, editable
        h.state_mut().privacy = false;
        h.run();
        assert!(shown(&h).contains("+15555215554"));
    }

    /// Review 8, N8-L1: the Contacts view in privacy mode: no name, no
    /// number - and a number picked goes to To: masked.
    #[test]
    fn privacy_mode_masks_the_contacts_names_and_numbers() {
        use egui_kittest::kittest::Queryable as _;
        let m = MessagesPane {
            privacy: true,
            view: View::Contacts,
            contacts: vec![Contact {
                id: 1,
                name: "Ada Lovelace".into(),
                starred: true,
                numbers: vec![(
                    "+1 555-521-5554".into(),
                    "+15555215554".into(),
                    "mobile".into(),
                )],
            }],
            ..MessagesPane::default()
        };
        let mut h = egui_kittest::Harness::builder()
            .with_size([900.0, 500.0])
            .build_ui_state(
                |ui, m: &mut MessagesPane| match m.view {
                    View::Threads | View::Outbox => m.threads_view(ui),
                    View::Contacts => m.contacts_view(ui),
                },
                m,
            );
        h.run();
        let all = shown(&h);
        for secret in ["Ada", "Lovelace", "555-521", "5215554"] {
            assert!(
                !all.contains(secret),
                "{secret:?} shown in privacy mode: {all}"
            );
        }
        h.get_by_label_contains("•••54").click();
        h.run();
        h.run();
        assert_eq!(h.state().view, View::Threads);
        assert_eq!(h.state().to, "+15555215554");
        let all = shown(&h);
        assert!(!all.contains("5215554"), "{all}");
    }

    /// Review 8, N8-L1 (the audit): the outbox's note and the notice - a
    /// reason the phone gave, which can name a number - are masked in
    /// privacy mode too.
    #[test]
    fn privacy_mode_masks_numbers_in_the_outbox_notes() {
        let mut e = Entry::with_ref(
            "r1".into(),
            vec!["+15555215554".into()],
            "see you".into(),
            -1,
            String::new(),
            0,
        );
        e.note = "invalid recipient +1 555 521 5554".into();
        let mut h = egui_kittest::Harness::builder()
            .with_size([900.0, 300.0])
            .build_ui_state(
                |ui, m: &mut MessagesPane| {
                    m.notice_line(ui);
                    m.outbox_strip(ui)
                },
                MessagesPane {
                    privacy: true,
                    outbox: vec![e],
                    notice: Some((
                        "Send: not sent: +1 555 521 5554 is no valid number".into(),
                        true,
                    )),
                    ..MessagesPane::default()
                },
            );
        h.run();
        let all = shown(&h);
        for secret in ["5554", "521", "see you"] {
            assert!(
                !all.contains(secret),
                "{secret:?} shown in privacy mode: {all}"
            );
        }
        assert!(all.contains("invalid recipient"), "{all}");
        assert!(all.contains("is no valid number"), "{all}");
    }

    // ---- review "messages and messengers" (2026-12-03): its repros,
    // turned round ----

    /// MR-M4: privacy mode says so where it hides things, with the switch
    /// right there; a conversation whose number the companion could not
    /// read is "(no number)", never a row of dots alone.
    #[test]
    fn privacy_mode_says_so_and_can_be_turned_off_there() {
        use egui_kittest::kittest::Queryable as _;
        let m = MessagesPane {
            privacy: true,
            threads: vec![Thread {
                id: 9,
                date: 0,
                unread: 0,
                snippet: "Hallo".into(),
                title: String::new(),
                addresses: vec![],
            }],
            ..MessagesPane::default()
        };
        let mut h = egui_kittest::Harness::builder()
            .with_size([900.0, 500.0])
            .build_ui_state(
                |ui, m: &mut MessagesPane| {
                    privacy_banner(ui, &mut m.privacy);
                    m.threads_view(ui)
                },
                m,
            );
        h.run();
        let p = painted(h.output());
        assert!(p.iter().any(|t| t == PRIVACY_ON), "{p:?}");
        assert!(p.iter().any(|t| t == "(no number)"), "{p:?}");
        assert!(!p.join("\n").contains("Hallo"), "{p:?}");
        h.get_by_label("Show them").click();
        h.run();
        assert!(!h.state().privacy);
        h.run();
        let p = painted(h.output());
        assert!(!p.iter().any(|t| t == PRIVACY_ON), "{p:?}");
        assert!(p.iter().any(|t| t == "Hallo"), "{p:?}");
    }

    /// MR-L1: a contact's number opens the conversation with that number
    /// (written another way: Android's loose match), its name too.
    #[test]
    fn picking_a_contact_opens_its_conversation() {
        use egui_kittest::kittest::Queryable as _;
        let (tx, rx) = crossbeam_channel::bounded(8);
        let m = MessagesPane {
            view: View::Contacts,
            selected: Some(2),
            handle: Some(MsgHandle {
                id: 1,
                cmds: tx,
                cancel: buddy_adb::Cancel::new(),
                sealed: Default::default(),
            }),
            connected: true,
            contacts: vec![Contact {
                id: 1,
                name: "Ada Lovelace".into(),
                starred: false,
                numbers: vec![(
                    "+1 555-521-5554".into(),
                    "+15555215554".into(),
                    "mobile".into(),
                )],
            }],
            ..pane(false)
        };
        let mut h = egui_kittest::Harness::builder()
            .with_size([900.0, 500.0])
            .build_ui_state(
                |ui, m: &mut MessagesPane| match m.view {
                    View::Threads | View::Outbox => m.threads_view(ui),
                    View::Contacts => m.contacts_view(ui),
                },
                m,
            );
        h.run_steps(3);
        h.get_by_label_contains("+1 555-521-5554").click();
        h.run_steps(3);
        h.run_steps(3);
        assert_eq!(h.state().view, View::Threads);
        assert_eq!(h.state().selected, Some(1));
        assert_eq!(h.state().to, "+15555215554");
        assert!(h.state().loading_messages);
        assert_eq!(rx.try_recv(), Ok(MsgCmd::Messages(1)));
        // the name: the same
        h.state_mut().view = View::Contacts;
        h.state_mut().selected = None;
        h.run_steps(3);
        h.get_by_label("Ada Lovelace").click();
        h.run_steps(3);
        assert_eq!(h.state().selected, Some(1));
        assert_eq!(rx.try_recv(), Ok(MsgCmd::Messages(1)));
        // a number with no conversation: a new message, said so
        h.state_mut().threads.clear();
        h.state_mut().view = View::Contacts;
        h.run_steps(3);
        h.get_by_label("Ada Lovelace").click();
        h.run_steps(3);
        h.run_steps(3);
        assert_eq!(h.state().selected, None);
        let all = painted(h.output()).join("\n");
        assert!(all.contains("New message to +15555215554"), "{all}");
    }

    /// MR-L1: a contact without a number says so - and a click on it says
    /// why nothing opens.
    #[test]
    fn a_contact_without_a_number_says_so() {
        use egui_kittest::kittest::Queryable as _;
        let m = MessagesPane {
            view: View::Contacts,
            contacts: vec![Contact {
                id: 3,
                name: "Mail Only".into(),
                starred: false,
                numbers: vec![],
            }],
            contacts_total: Some(1),
            ..MessagesPane::default()
        };
        let mut h = egui_kittest::Harness::builder()
            .with_size([900.0, 500.0])
            .build_ui_state(|ui, m: &mut MessagesPane| m.contacts_view(ui), m);
        h.run();
        assert!(painted(h.output()).iter().any(|t| t == "no phone number"));
        h.get_by_label("Mail Only").click();
        h.run();
        assert_eq!(h.state().view, View::Contacts);
        assert!(h.state().to.is_empty());
        let n = h.state().notice.clone().unwrap();
        assert!(n.0.contains("no phone number"), "{n:?}");
    }

    /// MR-M3: the empty states - loading, no conversations, a conversation
    /// with no SMS (RCS), not connected; MR-M2: "N of M" past a cap.
    #[test]
    fn empty_and_loading_lists_say_so() {
        let shown_by = |m: MessagesPane| {
            let mut h = egui_kittest::Harness::builder()
                .with_size([900.0, 500.0])
                .build_ui_state(
                    |ui, m: &mut MessagesPane| match m.view {
                        View::Threads | View::Outbox => m.threads_view(ui),
                        View::Contacts => m.contacts_view(ui),
                    },
                    m,
                );
            // (a spinner and the skeleton move while loading: steps, not settle)
            h.run_steps(3);
            painted(h.output()).join("\n")
        };
        let all = shown_by(MessagesPane {
            connected: true,
            loading_threads: true,
            ..MessagesPane::default()
        });
        assert!(all.contains("Loading the conversations"), "{all}");
        let all = shown_by(MessagesPane {
            connected: true,
            ..MessagesPane::default()
        });
        assert!(all.contains("No conversations"), "{all}");
        let all = shown_by(MessagesPane {
            connected: true,
            selected: Some(1),
            ..pane(false)
        });
        assert!(all.contains("No SMS or MMS in this conversation"), "{all}");
        assert!(all.contains("RCS"), "{all}");
        let all = shown_by(MessagesPane {
            connected: true,
            selected: Some(1),
            loading_messages: true,
            ..pane(false)
        });
        assert!(all.contains("Loading the messages"), "{all}");
        let all = shown_by(MessagesPane::default());
        assert!(all.contains("Connect to the companion"), "{all}");
        let all = shown_by(MessagesPane {
            connected: true,
            view: View::Contacts,
            contacts: vec![Contact {
                id: 1,
                name: "A".into(),
                starred: false,
                numbers: vec![],
            }],
            contacts_total: Some(12_000),
            ..MessagesPane::default()
        });
        assert!(all.contains("Showing 1 of 12000 contacts"), "{all}");
        let all = shown_by(MessagesPane {
            connected: true,
            threads_more: true,
            ..pane(false)
        });
        assert!(
            all.contains("The newest 2 conversations are shown"),
            "{all}"
        );
    }

    /// MR-L2: an error goes when the same request works later; the next
    /// notice does not overwrite it; every missing permission has its card.
    #[test]
    fn an_error_stays_until_its_request_works_and_every_permission_is_named() {
        let mut m = MessagesPane::default();
        m.event(MsgEvent::Done(
            "Threads".into(),
            Err(crate::messages::permission_text("READ_SMS")),
        ));
        m.event(MsgEvent::Permission {
            package: "p".into(),
            permission: "READ_SMS".into(),
        });
        m.event(MsgEvent::Permission {
            package: "p".into(),
            permission: "READ_CONTACTS".into(),
        });
        m.event(MsgEvent::Permission {
            package: "p".into(),
            permission: "READ_SMS".into(),
        });
        assert_eq!(m.missing.len(), 2);
        // another notice: the error stays
        m.event(MsgEvent::Done(
            "Send".into(),
            Ok("accepted by the phone".into()),
        ));
        assert_eq!(m.errors.len(), 1);
        m.event(MsgEvent::Threads {
            list: vec![],
            done: true,
            more: false,
        });
        assert!(m.errors.is_empty());
        assert!(!m.notice.as_ref().unwrap().1);
        // an error that is the last notice goes too
        m.event(MsgEvent::Done("Contacts".into(), Err("x".into())));
        m.event(MsgEvent::Contacts {
            list: vec![],
            done: true,
            total: Some(0),
        });
        assert!(m.errors.is_empty() && m.notice.is_none(), "{:?}", m.notice);
    }

    fn msg(id: u64, date: u64) -> Message {
        Message {
            kind: "sms".into(),
            id,
            date,
            folder: "inbox".into(),
            address: "+1".into(),
            body: format!("m{id}"),
            status: String::new(),
            attachments: vec![],
            thread_id: 0,
            part_ids: vec![],
        }
    }

    /// MR-M2: pages of a conversation: older ones before, the newest page
    /// read again merged with the older pages shown, each message once.
    #[test]
    fn pages_of_a_conversation_meet() {
        let mut m = MessagesPane {
            selected: Some(7),
            ..MessagesPane::default()
        };
        let ev = |page: Vec<Message>, part, older| MsgEvent::Messages {
            thread: 7,
            page,
            part,
            older,
        };
        let b = |id| Some(crate::messages::Before::of(&msg(id, id * 10)));
        m.event(ev(
            (6..=10).map(|i| msg(i, i * 10)).collect(),
            Part::Open,
            b(6),
        ));
        m.event(ev(
            (1..=6).map(|i| msg(i, i * 10)).collect(),
            Part::Older,
            None,
        ));
        let ids: Vec<u64> = m.messages.iter().map(|m| m.id).collect();
        assert_eq!(ids, (1..=10).collect::<Vec<_>>());
        assert!(m.older.is_none());
        // two new: the newest page again (8..=12) - the older ones kept
        m.event(ev(
            (8..=12).map(|i| msg(i, i * 10)).collect(),
            Part::Refresh,
            b(8),
        ));
        let ids: Vec<u64> = m.messages.iter().map(|m| m.id).collect();
        assert_eq!(ids, (1..=12).collect::<Vec<_>>());
        assert!(m.older.is_none(), "the oldest were read already");
        // another conversation's page is not shown here
        m.event(MsgEvent::Messages {
            thread: 8,
            page: vec![msg(99, 990)],
            part: Part::Open,
            older: None,
        });
        assert_eq!(m.messages.len(), 12);
    }

    /// MR-M3: a request the worker answers while not connected is said in
    /// the tab, and Loading stops.
    #[test]
    fn a_request_while_not_connected_is_said() {
        let mut m = MessagesPane {
            loading_threads: true,
            ..MessagesPane::default()
        };
        m.event(MsgEvent::Done(
            "Threads".into(),
            Err(crate::messages::NOT_YET.into()),
        ));
        assert!(!m.loading_threads);
        assert!(m.errors[0].1.contains("not connected"));
    }

    /// Review 1, L15: a command the worker can't take now is said, not
    /// dropped, and a send that did not reach it is not left pending.
    #[test]
    fn a_full_worker_queue_is_said_not_dropped() {
        let (tx, _rx) = crossbeam_channel::bounded(1);
        let mut m = MessagesPane {
            handle: Some(MsgHandle {
                id: 1,
                cmds: tx,
                cancel: buddy_adb::Cancel::new(),
                sealed: Default::default(),
            }),
            connected: true,
            ..MessagesPane::default()
        };
        assert!(m.handle.as_ref().unwrap().send(MsgCmd::Threads));
        m.ask_send(vec!["+1".into()], "x".into(), None);
        m.confirm_yes();
        assert!(m.pending.is_none());
        let n = m.notice.clone().unwrap();
        assert!(n.1 && n.0.contains("nothing was done"), "{n:?}");
    }

    // ---- 0.2.0: the reworked page's send check (inline, Enter then Enter
    // again), the setting for known one-to-one chats, the outbox ----

    /// A pane with a worker channel the test reads, connected, one
    /// one-to-one conversation and one group open-able.
    fn sending_pane() -> (MessagesPane, crossbeam_channel::Receiver<MsgCmd>) {
        let (tx, rx) = crossbeam_channel::bounded(16);
        let m = MessagesPane {
            handle: Some(MsgHandle {
                id: 1,
                cmds: tx,
                cancel: buddy_adb::Cancel::new(),
                sealed: Default::default(),
            }),
            connected: true,
            threads: vec![
                Thread {
                    id: 1,
                    date: 0,
                    unread: 0,
                    snippet: "hi".into(),
                    title: "Ada Lovelace".into(),
                    addresses: vec!["+15555215554".into()],
                },
                Thread {
                    id: 3,
                    date: 0,
                    unread: 0,
                    snippet: "group".into(),
                    title: "Ada, Charles".into(),
                    addresses: vec!["+15555215554".into(), "+15555215556".into()],
                },
            ],
            ..MessagesPane::default()
        };
        (m, rx)
    }

    fn sends(rx: &crossbeam_channel::Receiver<MsgCmd>) -> usize {
        rx.try_iter()
            .filter(|c| matches!(c, MsgCmd::Send { .. }))
            .count()
    }

    fn open(h: &mut egui_kittest::Harness<'_, MessagesPane>, id: u64) {
        let t = h
            .state()
            .threads
            .iter()
            .find(|t| t.id == id)
            .cloned()
            .unwrap();
        h.state_mut().open_thread(&t);
        h.run_steps(2);
    }

    fn compose_box<'a>(h: &'a egui_kittest::Harness<'_, MessagesPane>) -> egui_kittest::Node<'a> {
        use egui_kittest::kittest::Queryable as _;
        h.query_by(|n| n.data().placeholder() == Some("Message"))
            .expect("the compose box")
    }

    fn type_and_enter(h: &mut egui_kittest::Harness<'_, MessagesPane>, text: &str) {
        h.state_mut().text = text.into();
        h.run_steps(1);
        compose_box(h).focus();
        h.run_steps(1);
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
    }

    /// One Enter never sends: it opens the check strip (what goes where,
    /// counted); Esc goes back to editing with the text kept; Enter again
    /// (on Send now, which has the focus) sends - once.
    #[test]
    fn one_enter_never_sends_esc_cancels_the_second_sends_once() {
        let (m, rx) = sending_pane();
        let mut h = egui_kittest::Harness::builder()
            .with_size([1000.0, 640.0])
            .build_ui_state(|ui, m: &mut MessagesPane| m.threads_view(ui), m);
        open(&mut h, 1);
        type_and_enter(&mut h, "see you at eight");
        assert!(h.state().confirm.is_some(), "the check is asked");
        assert_eq!(sends(&rx), 0, "one Enter sent it");
        let all = painted(h.output()).join("\n");
        assert!(all.contains("Send to +15555215554?"), "{all}");
        assert!(all.contains("16 characters"), "{all}");
        // Esc: back to editing, nothing sent, the text kept
        h.key_press(egui::Key::Escape);
        h.run_steps(2);
        assert!(h.state().confirm.is_none());
        assert_eq!(h.state().text, "see you at eight");
        assert_eq!(sends(&rx), 0);
        // Enter, then Enter again: one send
        type_and_enter(&mut h, "see you at eight");
        assert!(h.state().confirm.is_some());
        h.run_steps(2);
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
        assert!(h.state().confirm.is_none());
        assert_eq!(sends(&rx), 1, "the second Enter sends, once");
        assert!(h.state().pending.is_some());
        // a pending send blocks a second: Send is off, a second check is
        // refused
        h.state_mut()
            .ask_send(vec!["+15555215554".into()], "again".into(), None);
        assert!(h.state().confirm.is_none(), "asked again while pending");
    }

    /// The setting: with "ask before every send" off, a reply in a known
    /// one-to-one conversation goes on Enter - the same path answered yes
    /// at once (one Send, its client_ref made at the question).
    #[test]
    fn the_check_can_be_left_out_for_a_known_one_to_one_chat_only() {
        let (mut m, rx) = sending_pane();
        m.send_check_known = false;
        let mut h = egui_kittest::Harness::builder()
            .with_size([1000.0, 640.0])
            .build_ui_state(|ui, m: &mut MessagesPane| m.threads_view(ui), m);
        open(&mut h, 1);
        type_and_enter(&mut h, "on my way");
        assert!(h.state().confirm.is_none());
        assert_eq!(sends(&rx), 1, "a known one-to-one reply goes at once");
        h.state_mut().pending = None;
        // a group: always asked
        open(&mut h, 3);
        type_and_enter(&mut h, "hello all");
        assert!(h.state().confirm.is_some(), "a group is always asked");
        assert_eq!(sends(&rx), 0);
        let all = painted(h.output()).join("\n");
        assert!(all.contains("2 separate SMS"), "{all}");
        h.state_mut().confirm = None;
        // a new number: always asked
        h.state_mut().new_message();
        h.state_mut().to = "+15555215999".into();
        h.run_steps(2);
        type_and_enter(&mut h, "who is this");
        assert!(h.state().confirm.is_some(), "a new number is always asked");
        assert_eq!(sends(&rx), 0);
        // and "Send again" always asks too
        let c = Confirm {
            recipients: vec!["+15555215554".into()],
            text: "x".into(),
            again: Some("r1".into()),
            client_ref: "r2".into(),
        };
        assert!(!h.state().may_skip_check(&c));
    }

    /// A group shows before writing that a reply goes as one SMS to each
    /// member, never as a group MMS.
    #[test]
    fn a_group_says_how_a_reply_goes_before_writing() {
        let (m, _rx) = sending_pane();
        let mut h = egui_kittest::Harness::builder()
            .with_size([1000.0, 640.0])
            .build_ui_state(|ui, m: &mut MessagesPane| m.threads_view(ui), m);
        open(&mut h, 3);
        let all = painted(h.output()).join("\n");
        assert!(
            all.contains("goes as 2 separate SMS, one to each member, never as a group MMS"),
            "{all}"
        );
    }

    /// Bubbles: yours and theirs, a day's separator, the local time under
    /// the last of a run, your send's state as a word and a glyph.
    #[test]
    fn a_thread_reads_as_bubbles_with_days_times_and_states() {
        crate::localtime::ready_for_tests();
        let (m, _rx) = sending_pane();
        let mut h = egui_kittest::Harness::builder()
            .with_size([1000.0, 640.0])
            .build_ui_state(|ui, m: &mut MessagesPane| m.threads_view(ui), m);
        open(&mut h, 1);
        let day = 1_764_150_000_000u64; // 2025-11-26
        let mk = |id: u64, at: u64, folder: &str, body: &str, status: &str| Message {
            kind: "sms".into(),
            id,
            date: at,
            folder: folder.into(),
            address: "+15555215554".into(),
            body: body.into(),
            status: status.into(),
            attachments: vec![],
            thread_id: 0,
            part_ids: vec![],
        };
        h.state_mut().messages = vec![
            mk(1, day, "inbox", "Morning! Still on for Saturday?", ""),
            mk(2, day + 60_000, "inbox", "The lake trail", ""),
            mk(
                3,
                day + 10 * 60_000,
                "sent",
                "Yes! Meet at the bakery at 8?",
                "complete",
            ),
            mk(4, day + 86_400_000, "sent", "On my way", "none"),
        ];
        h.run_steps(3);
        let all = painted(h.output()).join("\n");
        for t in [
            "Morning! Still on for Saturday?",
            "The lake trail",
            "Yes! Meet at the bakery at 8?",
            "Delivered",
            "Sent",
        ] {
            assert!(all.contains(t), "{t:?} not shown: {all}");
        }
        // two days, two separators; a run of two shows one time
        assert!(all.contains("26 Nov") || all.contains("Nov"), "{all}");
        assert!(!all.contains("2025-11-26"), "UTC dates as before: {all}");
    }

    /// Privacy mode: the bubbles are fixed-width hatches - no text, no
    /// length (the same width for a short and a long message).
    #[test]
    fn privacy_mode_hides_the_bubbles_lengths_too() {
        let (mut m, _rx) = sending_pane();
        m.privacy = true;
        let mut h = egui_kittest::Harness::builder()
            .with_size([1000.0, 640.0])
            .build_ui_state(|ui, m: &mut MessagesPane| m.threads_view(ui), m);
        open(&mut h, 1);
        h.state_mut().messages = vec![msg(1, 1_000), msg(2, 2_000)];
        h.state_mut().messages[0].body = "x".into();
        h.state_mut().messages[1].body = "a much much longer secret text than the first".into();
        h.run_steps(3);
        let all = painted(h.output()).join("\n");
        assert!(!all.contains("secret") && !all.contains("\nx\n"), "{all}");
        use egui_kittest::kittest::Queryable as _;
        let widths: Vec<f32> = h
            .query_all_by_label("Hidden by privacy mode")
            .map(|n| n.rect().width())
            .collect();
        assert!(widths.len() >= 2, "{widths:?}");
        // (both bubbles: the same fixed width, whatever their length)
        assert!(
            widths.iter().filter(|w| (**w - 180.0).abs() < 0.5).count() >= 2,
            "the hatches follow the text's length: {widths:?}"
        );
    }

    /// Pinned conversations come first; the search finds names, numbers
    /// and texts of what was read and marks the hit.
    #[test]
    fn pinned_first_and_the_search_finds_what_was_read() {
        let (mut m, _rx) = sending_pane();
        m.pinned = vec![3];
        let mut h = egui_kittest::Harness::builder()
            .with_size([1000.0, 640.0])
            .build_ui_state(|ui, m: &mut MessagesPane| m.threads_view(ui), m);
        h.run_steps(2);
        use egui_kittest::kittest::Queryable as _;
        let ada = h.get_by_label_contains("Ada Lovelace: hi").rect().top();
        let group = h.get_by_label_contains("Ada, Charles").rect().top();
        assert!(group < ada, "the pinned one is not first");
        h.state_mut().search = "charles".into();
        // (the search runs on a thread of its own: its answer awaited)
        let t = std::time::Instant::now();
        while !h.state().search_settled() {
            assert!(t.elapsed() < std::time::Duration::from_secs(10));
            h.run_steps(1);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        h.run_steps(2);
        let all = painted(h.output()).join("\n");
        assert!(all.contains("Searched 2 conversations"), "{all}");
        assert!(h.query_by_label_contains("Ada, Charles").is_some());
        assert!(h.query_by_label_contains("Ada Lovelace: hi").is_none());
        // in privacy mode the search is off
        h.state_mut().privacy = true;
        h.run_steps(2);
        let all = painted(h.output()).join("\n");
        assert!(all.contains("Search is off in privacy mode"), "{all}");
    }

    /// The SIM picker: with two SIMs the conversation's choice goes with
    /// the send (its subscription id).
    #[test]
    fn the_sim_picked_goes_with_the_send() {
        let (mut m, rx) = sending_pane();
        m.sims = vec![
            SimChoice {
                sub_id: 3,
                slot: 0,
                operator: Some("Northwind".into()),
            },
            SimChoice {
                sub_id: 7,
                slot: 1,
                operator: Some("Fernwave".into()),
            },
        ];
        m.sim_for = Some(7);
        let mut h = egui_kittest::Harness::builder()
            .with_size([1000.0, 640.0])
            .build_ui_state(|ui, m: &mut MessagesPane| m.threads_view(ui), m);
        open(&mut h, 1);
        h.state_mut().sim_for = Some(7);
        type_and_enter(&mut h, "from the second SIM");
        let all = painted(h.output()).join("\n");
        assert!(all.contains("From SIM 2 Fernwave"), "{all}");
        h.state_mut().confirm_yes();
        let sub: Vec<i64> = rx
            .try_iter()
            .filter_map(|c| match c {
                MsgCmd::Send { sub_id, .. } => Some(sub_id),
                _ => None,
            })
            .collect();
        assert_eq!(sub, vec![7]);
        // the SIMs of a telephony.info answer
        let s = crate::messages::sims_of(&serde_json::json!({"subscriptions": [
            {"sub_id": 7, "slot_index": 1, "operator_name": "Fernwave"},
            {"sub_id": 3, "slot_index": 0, "operator_name": "Northwind"},
            {"sub_id": -1, "slot_index": 2}]}));
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].label(), "SIM 1 Northwind");
    }

    // ---- the gaps closed: details, RCS merged, pictures, the phone's
    // search, a conversation opened on the phone ----

    /// The details pane: who, the number, what is loaded; closed again.
    #[test]
    fn the_details_pane_says_who_and_what_is_loaded() {
        use egui_kittest::kittest::Queryable as _;
        let (m, _rx) = sending_pane();
        let mut h = egui_kittest::Harness::builder()
            .with_size([1200.0, 700.0])
            .build_ui_state(|ui, m: &mut MessagesPane| m.threads_view(ui), m);
        open(&mut h, 1);
        h.state_mut().messages = vec![msg(1, 1_764_150_000_000), msg(2, 1_764_160_000_000)];
        h.run_steps(2);
        h.get_by_label("Details").click();
        h.run_steps(3);
        assert!(h.state().details_open);
        let all = painted(h.output()).join("\n");
        assert!(all.contains("2 message(s) loaded"), "{all}");
        assert!(all.contains("+15555215554"), "{all}");
        h.get_by_label("Close the details").click();
        h.run_steps(2);
        assert!(!h.state().details_open);
    }

    /// RCS merged by the conversation: the chat copy's messages of the same
    /// person read in the SMS conversation, by date, marked RCS; a reply to
    /// an RCS-only chat is said to go by SMS.
    #[test]
    fn rcs_messages_merge_into_the_sms_conversation() {
        let (mut m, _rx) = sending_pane();
        m.chats = vec![buddy_messages::chats::ChatMessage {
            id: 9,
            app: "com.google.android.apps.messaging".into(),
            conversation: "0123456789abcdef0123456789abcdef".into(),
            title: "Ada Lovelace".into(),
            sender: Some("Ada Lovelace".into()),
            text: "by chat, in between".into(),
            when: 1_764_155_000_000,
            group: false,
        }];
        let t = m.threads[0].clone();
        m.open_thread(&t);
        m.event(MsgEvent::Messages {
            thread: 1,
            page: vec![msg(1, 1_764_150_000_000), msg(2, 1_764_160_000_000)],
            part: Part::Open,
            older: None,
        });
        let ids: Vec<u64> = m.view_msgs().iter().map(|x| x.id).collect();
        assert_eq!(ids, vec![1, 9, 2], "merged by date");
        assert_eq!(m.messages.len(), 2, "the SMS conversation itself unchanged");
        // an RCS-only chat: a reply is said to go by SMS
        m.source = Source::ChatCopy;
        m.reply_by_sms = true;
        m.ask_send(vec!["+15555215554".into()], "hi".into(), None);
        let mut h = egui_kittest::Harness::builder()
            .with_size([1200.0, 700.0])
            .build_ui_state(|ui, m: &mut MessagesPane| m.threads_view(ui), m);
        h.run_steps(2);
        let all = painted(h.output()).join("\n");
        assert!(all.contains("Send by SMS to"), "{all}");
    }

    /// Pictures: with a companion 0.3.1 a bubble asks for its thumbnail
    /// (once); with 0.3.0 it offers "click to load" (the whole part); in
    /// privacy mode nothing is asked.
    #[test]
    fn pictures_are_asked_by_capability_and_never_in_privacy_mode() {
        let (mut m, rx) = sending_pane();
        let mut pic = msg(5, 1_764_150_000_000);
        pic.kind = "mms".into();
        pic.attachments = vec![buddy_messages::model::Attachment::Picture];
        pic.part_ids = vec![301];
        let t = m.threads[0].clone();
        m.open_thread(&t);
        while rx.try_recv().is_ok() {}
        m.messages = vec![pic];
        m.caps = Caps {
            thumbnails: true,
            part_data: true,
            search: true,
            open: true,
        };
        let mut h = egui_kittest::Harness::builder()
            .with_size([1200.0, 700.0])
            .build_ui_state(|ui, m: &mut MessagesPane| m.threads_view(ui), m);
        h.run_steps(3);
        let asked: Vec<MsgCmd> = rx.try_iter().collect();
        assert_eq!(
            asked
                .iter()
                .filter(|c| matches!(
                    c,
                    MsgCmd::Thumb {
                        part_id: 301,
                        full: false
                    }
                ))
                .count(),
            1,
            "{asked:?}"
        );
        // 0.3.0: no thumbnails - a button, and the whole part on its click
        h.state_mut().caps.thumbnails = false;
        h.state_mut().thumbs.clear();
        h.run_steps(2);
        use egui_kittest::kittest::Queryable as _;
        h.get_by_label("Picture: click to load").click();
        h.run_steps(2);
        let asked: Vec<MsgCmd> = rx.try_iter().collect();
        assert!(
            asked.iter().any(|c| matches!(
                c,
                MsgCmd::Thumb {
                    part_id: 301,
                    full: true
                }
            )),
            "{asked:?}"
        );
        // privacy mode: nothing loaded, nothing asked
        h.state_mut().thumbs.clear();
        h.state_mut().caps.thumbnails = true;
        h.state_mut().privacy = true;
        h.run_steps(3);
        assert!(
            !rx.try_iter().any(|c| matches!(c, MsgCmd::Thumb { .. })),
            "a picture asked for in privacy mode"
        );
    }

    /// The whole phone's search (the companion's store) and Open on the
    /// phone: by capability, each a command to the worker.
    #[test]
    fn the_phone_is_searched_and_a_conversation_opened_on_it() {
        use egui_kittest::kittest::Queryable as _;
        let (mut m, rx) = sending_pane();
        m.caps.search = true;
        m.search = "station".into();
        let mut h = egui_kittest::Harness::builder()
            .with_size([1200.0, 700.0])
            .build_ui_state(|ui, m: &mut MessagesPane| m.threads_view(ui), m);
        h.run_steps(2);
        h.get_by_label("Search the whole phone").click();
        h.run_steps(2);
        assert!(
            rx.try_iter()
                .any(|c| c == MsgCmd::SearchPhone("station".into()))
        );
        let mut hit = msg(77, 1_764_150_000_000);
        hit.thread_id = 1;
        hit.body = "See you at the station".into();
        h.state_mut().event(MsgEvent::Found {
            query: "station".into(),
            result: Ok(vec![hit]),
        });
        h.run_steps(2);
        let all = painted(h.output()).join("\n");
        assert!(all.contains("On the phone: 1"), "{all}");
        // a click on the hit opens its conversation
        h.get_by_label("See you at the station").click();
        h.run_steps(2);
        assert_eq!(h.state().selected, Some(1));
        while rx.try_recv().is_ok() {}
        h.get_by_label("Open on the phone").click();
        h.run_steps(2);
        assert!(rx.try_iter().any(|c| c == MsgCmd::OpenThread(1)));
    }
}
