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
use crate::jobs::{DeviceKey, Jobs};
use crate::messages::{self, Before, Load, MsgCmd, MsgEvent, MsgHandle, Part};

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
    let warn = crate::theme::palette(ui.ctx()).warn;
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(warn, PRIVACY_ON);
            if ui
                .button("Show them")
                .on_hover_text("Turns privacy mode off")
                .clicked()
            {
                *privacy = false;
            }
        });
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Threads,
    Contacts,
}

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
    /// The tests' fakes only (BUDDY_COMPANION_UNPINNED): any build.
    pub allow_unpinned: bool,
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
}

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
            allow_unpinned: buddy_companion::setup::test_unpinned(),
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
            self.handle = Some(messages::start(jobs, key.clone(), dev.clone(), trust));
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
        self.selected = Some(t.id);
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
                if self.cmd(MsgCmd::Send {
                    client_ref: c.client_ref,
                    recipients: c.recipients,
                    text: c.text,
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

    pub fn ui(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        if let Some(d) = self.untrusted.clone()
            && self.accept != buddy_companion::setup::digest_bytes(&d)
        {
            // (review 1, M3: one build, one phone, this run - never saved)
            ui.label(
                RichText::new(format!(
                    "The companion on this phone is not a released build. SHA-256: {d}. \
                     Accept it only if you built it yourself or know who did: whoever made it \
                     reads and sends this phone's messages."
                ))
                .color(crate::theme::palette(ui.ctx()).warn),
            );
            if ui
                .button("Accept this build for this phone until the program ends")
                .clicked()
            {
                self.accept = buddy_companion::setup::digest_bytes(&d);
                self.stop();
                self.start(jobs, key, dev);
            }
        }
        ui.horizontal_wrapped(|ui| {
            if self.handle.is_none() {
                if ui.button("Connect to the companion").clicked() {
                    self.start(jobs, key, dev);
                }
            } else {
                ui.label(if self.connected {
                    "connected"
                } else {
                    "not connected"
                });
                // (MR-M1: read everything again; not connected: now)
                let (label, hover) = if self.connected {
                    (
                        "⟳ Reload",
                        "Read the conversations, the contacts and the open conversation again",
                    )
                } else {
                    ("Connect now", "Connect to the companion again now")
                };
                if ui.button(label).on_hover_text(hover).clicked() {
                    self.reload(jobs, key, dev);
                }
                if !self.detail.is_empty() {
                    ui.label(RichText::new(self.said(&self.detail)).weak());
                }
            }
            ui.separator();
            ui.selectable_value(&mut self.view, View::Threads, "Conversations");
            if ui
                .selectable_value(&mut self.view, View::Contacts, "Contacts")
                .clicked()
                && self.contacts.is_empty()
                && !self.loading_contacts
                && self.connected
                && self.cmd(MsgCmd::Contacts)
            {
                self.loading_contacts = true;
            }
            ui.separator();
            ui.checkbox(&mut self.privacy, "Privacy mode")
                .on_hover_text("Hides numbers, names and texts in this tab");
        });
        privacy_banner(ui, &mut self.privacy);
        self.notice_line(ui);
        self.missing_card(ui, jobs, key, dev);
        if self.view == View::Threads {
            self.source_row(ui);
            self.why_card(ui);
        }
        if !self.corrupt.is_empty() {
            error_label(
                ui,
                &format!(
                    "{} outbox file(s) could not be read and were set aside (.corrupt).",
                    self.corrupt.len()
                ),
            );
        }
        self.outbox_strip(ui);
        match self.view {
            View::Threads => self.threads_view(ui),
            View::Contacts => self.contacts_view(ui),
        }
        self.dialogs(ui.ctx());
    }

    /// Where the conversations come from: Android's store, the chat copy,
    /// Google Messages' database (root; asked before it is read).
    fn source_row(&mut self, ui: &mut Ui) {
        let mut pick = None;
        ui.horizontal_wrapped(|ui| {
            ui.label("Show:");
            if ui
                .selectable_label(self.source == Source::Phone, "SMS/MMS (Android's store)")
                .on_hover_text("What the companion reads from Android's SMS/MMS store")
                .clicked()
            {
                pick = Some(Source::Phone);
            }
            if ui
                .selectable_label(
                    self.source == Source::ChatCopy,
                    "Chat copy (RCS, from notifications)",
                )
                .on_hover_text(CHAT_COPY_NOTE)
                .clicked()
            {
                pick = Some(Source::ChatCopy);
            }
            let label = if self.loading_rcs {
                "Google Messages (root): reading…".to_owned()
            } else if self.rcs.is_some() {
                "Google Messages (root)".to_owned()
            } else {
                "Google Messages (root)…".to_owned()
            };
            if ui
                .add_enabled(
                    !self.loading_rcs,
                    egui::Button::selectable(self.source == Source::Root, label),
                )
                .on_hover_text(crate::rcs::NOTICE)
                .clicked()
            {
                if self.rcs.is_some() {
                    pick = Some(Source::Root);
                } else {
                    self.rcs_ask = true;
                }
            }
        });
        if let Some(s) = pick {
            self.set_source(s);
        }
        let weak = |ui: &mut Ui, t: &str| {
            ui.add(egui::Label::new(RichText::new(t).weak()).wrap());
        };
        match self.source {
            Source::Phone => {}
            Source::ChatCopy => {
                weak(ui, CHAT_COPY_NOTE);
                if let Some(e) = self.chats_error.clone() {
                    error_label(ui, &format!("Chat copy: {e}"));
                    if e.contains("is off on the phone")
                        && ui
                            .button("Show the switch on the phone")
                            .on_hover_text(
                                "Opens the companion app at the switch: turn it on there",
                            )
                            .clicked()
                    {
                        self.cmd(MsgCmd::ShowSwitch("chat_copy"));
                    }
                } else if self.loading_chats {
                    weak(ui, "Reading the chat copy…");
                }
            }
            Source::Root => {
                weak(ui, ROOT_NOTE);
                if let Some(b) = &self.rcs {
                    let c = &b.counts;
                    weak(
                        ui,
                        &format!(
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
                    );
                }
            }
        }
        if let Some(e) = self.rcs_error.clone() {
            error_label(ui, &format!("Google Messages (root): {e}"));
        }
    }

    /// "Why are messages missing?": what the phone has, what is shown, what
    /// can't be read and why (`messages.stats`, counts only) - opened by
    /// itself when RCS is likely.
    fn why_card(&mut self, ui: &mut Ui) {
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
        egui::Frame::group(ui.style()).show(ui, |ui| {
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
    fn notice_line(&mut self, ui: &mut Ui) {
        let mut hide = None;
        for (i, (_, t)) in self.errors.iter().enumerate() {
            ui.horizontal(|ui| {
                if ui
                    .small_button("×")
                    .on_hover_text("Hide this message")
                    .clicked()
                {
                    hide = Some(i);
                }
                error_label(ui, &self.said(t));
            });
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
                ui.label(RichText::new(t).weak());
            }
        }
    }

    /// Sends that are not done, and those not sent: never silently gone.
    fn outbox_strip(&mut self, ui: &mut Ui) {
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
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.strong("Outbox");
            for e in &open {
                ui.horizontal(|ui| {
                    let (mark, color) = match e.summary() {
                        Summary::Uncertain => ("?", pal.warn),
                        Summary::NotSent => ("not sent", pal.error),
                        Summary::Failed => ("failed", pal.error),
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
        });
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

    fn threads_view(&mut self, ui: &mut Ui) {
        let mut pick = None;
        let mut older = false;
        let compose_h = 70.0;
        let threads_state = self.threads_state();
        let conversation_state = self.conversation_state();
        ui.columns(2, |cols| {
            if let Some(t) = &threads_state {
                cols[0].label(RichText::new(t).weak());
            }
            // (a row: the name and the unread count, then a line of the
            // last message - each line cut to the width on its own)
            let pad = cols[0].spacing().button_padding.y;
            let row_h = cols[0].text_style_height(&egui::TextStyle::Body) * 2.0 + 2.0 * pad + 2.0;
            // (the source chosen: Android's store, the chat copy, Google
            // Messages' database)
            let list = if self.source == Source::Phone {
                &self.threads
            } else {
                &self.src_threads
            };
            egui::ScrollArea::vertical()
                .id_salt("threads")
                .auto_shrink([false, false])
                .max_height((cols[0].available_height() - compose_h).max(80.0))
                .show_rows(&mut cols[0], row_h, list.len(), |ui, range| {
                    for t in &list[range] {
                        let title = if self.privacy && t.addresses.is_empty() && !t.title.is_empty()
                        {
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
                        // (the companion could not read who it is with:
                        // said, never an empty row - MR-M4)
                        let title = if title.is_empty() {
                            "(no number)".to_owned()
                        } else {
                            title
                        };
                        // (privacy mode: no text of a message)
                        let snippet = self.body(
                            &t.snippet
                                .chars()
                                .take(200)
                                .map(|c| if c.is_control() { ' ' } else { c })
                                .collect::<String>(),
                        );
                        let sel = self.selected == Some(t.id);
                        let mut r = thread_row(ui, row_h, sel, &title, t.unread, &snippet);
                        if self.privacy {
                            r = r.on_hover_text("Hidden by privacy mode");
                        }
                        if r.clicked() {
                            pick = Some(t.clone());
                        }
                    }
                });
            let ui = &mut cols[1];
            if let Some(t) = &conversation_state {
                ui.add(egui::Label::new(RichText::new(t).weak()).wrap());
            }
            if self.selected.is_some() && !self.messages.is_empty() {
                if self.messages.len() >= messages::MESSAGES_CAP {
                    ui.label(
                        RichText::new(format!(
                            "The newest {} messages are shown: older ones are not read.",
                            messages::MESSAGES_CAP
                        ))
                        .weak(),
                    );
                } else if self.older.is_some()
                    && ui
                        .add_enabled(
                            !self.loading_messages,
                            egui::Button::new("Load older messages"),
                        )
                        .clicked()
                {
                    older = true;
                }
            }
            let row_h = ui.text_style_height(&egui::TextStyle::Body) + 10.0;
            let pal = crate::theme::palette(ui.ctx());
            egui::ScrollArea::vertical()
                .id_salt("conversation")
                .auto_shrink([false, false])
                .stick_to_bottom(true)
                .max_height((ui.available_height() - compose_h).max(80.0))
                .show_rows(ui, row_h, self.messages.len(), |ui, range| {
                    for m in &self.messages[range] {
                        let mine = m.folder == "sent" || m.folder == "outbox";
                        // (an MMS's picture or file named, never an empty
                        // bubble; the time on each: MR-L3)
                        let mut text = self.body(&m.body.replace('\n', " "));
                        if !m.attachments.is_empty() {
                            let a: Vec<String> = m
                                .attachments
                                .iter()
                                .map(|a| a.label(self.privacy))
                                .collect();
                            if m.body.is_empty() {
                                text = a.join(" ");
                            } else {
                                text = format!("{} {text}", a.join(" "));
                            }
                        }
                        let at = when(m.date);
                        // (Google Messages' database: which kind each is)
                        if self.source == Source::Root {
                            let tag = match m.kind.as_str() {
                                "rcs" => "[chat] ",
                                "mms" => "[MMS] ",
                                _ => "[SMS] ",
                            };
                            text = format!("{tag}{text}");
                        }
                        let line = if at.is_empty() {
                            format!("{} {text}", if mine { "→" } else { "←" })
                        } else {
                            format!("{} {at}  {text}", if mine { "→" } else { "←" })
                        };
                        // a bubble: the phone's own on the right
                        let layout = if mine {
                            egui::Layout::right_to_left(egui::Align::Center)
                        } else {
                            egui::Layout::left_to_right(egui::Align::Center)
                        };
                        ui.allocate_ui_with_layout(
                            egui::vec2(ui.available_width(), row_h - 2.0),
                            layout,
                            |ui| {
                                egui::Frame::new()
                                    .fill(if mine { pal.bubble_out } else { pal.bubble_in })
                                    .corner_radius(6.0)
                                    .inner_margin(egui::Margin::symmetric(6, 1))
                                    .show(ui, |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(line).color(pal.bubble_text),
                                            )
                                            .truncate(),
                                        );
                                    });
                            },
                        );
                    }
                });
        });
        if let Some(t) = pick {
            self.open_thread(&t);
        }
        if older
            && let (Some(thread), Some(before)) = (self.selected, self.older.clone())
            && self.cmd(MsgCmd::Older { thread, before })
        {
            self.loading_messages = true;
        }
        ui.horizontal(|ui| {
            let to = ui.label("To:");
            if self.privacy {
                // (review 8, N8-L1: the numbers masked, the real ones kept
                // in self.to for the send; changed with privacy mode off)
                let masked = parse_recipients(&self.to)
                    .iter()
                    .map(|n| masked_number(n))
                    .collect::<Vec<_>>()
                    .join(", ");
                ui.add_sized(
                    [220.0, ui.spacing().interact_size.y],
                    egui::Label::new(if masked.is_empty() {
                        "-".to_owned()
                    } else {
                        masked
                    })
                    .truncate(),
                )
                .labelled_by(to.id)
                .on_hover_text("Privacy mode hides the numbers: turn it off to change them");
            } else {
                ui.add(
                    egui::TextEdit::singleline(&mut self.to)
                        .desired_width(220.0)
                        .hint_text("+49 …, several with commas"),
                )
                .labelled_by(to.id);
            }
            ui.add(
                egui::TextEdit::multiline(&mut self.text)
                    .desired_rows(2)
                    .desired_width(ui.available_width() - 90.0)
                    // (privacy mode: what is typed is masked too)
                    .password(self.privacy),
            )
            .on_hover_text("The message");
            let pending = self.pending.is_some();
            if ui
                .add_enabled(
                    self.connected && !pending,
                    egui::Button::new(if pending { "Sending…" } else { "Send…" }),
                )
                .clicked()
            {
                self.ask_send(parse_recipients(&self.to), self.text.clone(), None);
            }
        });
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

    fn contacts_view(&mut self, ui: &mut Ui) {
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
        if self.rcs_ask {
            let mut answer = None;
            let modal = egui::Modal::new(egui::Id::unique("msg-rcs-root")).show(ctx, |ui| {
                ui.set_max_width(480.0);
                ui.heading("Read Google Messages' database (root)?");
                ui.add(egui::Label::new(crate::rcs::NOTICE).wrap());
                ui.horizontal(|ui| {
                    let cancel = ui.button("Cancel");
                    if ui.memory(|m| m.focused().is_none()) {
                        cancel.request_focus();
                    }
                    if cancel.clicked() {
                        answer = Some(false);
                    }
                    if ui.button(RichText::new("Read it").strong()).clicked() {
                        answer = Some(true);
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
        if let Some(c) = self.confirm.clone() {
            let mut answer = None;
            let modal = egui::Modal::new(egui::Id::unique("msg-send")).show(ctx, |ui| {
                ui.set_max_width(460.0);
                ui.heading(if c.again.is_some() { "Send again" } else { "Send" });
                if c.recipients.len() > 1 {
                    ui.colored_label(
                        crate::theme::palette(ui.ctx()).warn,
                        format!("{} separate SMS, one to each of:", c.recipients.len()),
                    );
                }
                for r in &c.recipients {
                    ui.label(self.num(r));
                }
                // (counted as the companion counts: UTF-16 units - an emoji
                // is two; over its 5000 the phone refuses: 012-correctness
                // Info 6)
                let units = c.text.encode_utf16().count();
                if units > crate::messages::MAX_TEXT_UNITS {
                    ui.colored_label(
                        crate::theme::palette(ui.ctx()).error,
                        format!(
                            "{units} characters (as the phone counts them: an emoji is two) - over {}: the phone refuses it",
                            crate::messages::MAX_TEXT_UNITS
                        ),
                    );
                } else {
                    ui.label(
                        RichText::new(format!(
                            "{units} characters (as the phone counts them: an emoji is two)"
                        ))
                        .weak(),
                    );
                }
                if c.again.is_some() {
                    ui.label("The phone said this message was never accepted. It is sent with its first name (client_ref): if it had gone after all, it is not sent twice.");
                }
                ui.horizontal(|ui| {
                    let cancel = ui.button("Cancel");
                    if ui.memory(|m| m.focused().is_none()) {
                        cancel.request_focus();
                    }
                    if cancel.clicked() {
                        answer = Some(false);
                    }
                    if ui.button(RichText::new("Send").strong()).clicked() {
                        answer = Some(true);
                    }
                });
            });
            if modal.should_close() && answer.is_none() {
                answer = Some(false);
            }
            match answer {
                Some(true) => self.confirm_yes(),
                Some(false) => self.confirm = None,
                None => {}
            }
        }
        if let Some(Forget::Ask(r)) = self.forget.clone() {
            let mut answer = None;
            egui::Modal::new(egui::Id::unique("msg-forget")).show(ctx, |ui| {
                ui.heading("Forget this send?");
                ui.label("It leaves the outbox. If it is \"?\", it may still have been sent - the phone is not asked any more.");
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        answer = Some(false);
                    }
                    if ui.button("Forget").clicked() {
                        answer = Some(true);
                    }
                });
            });
            match answer {
                Some(true) => {
                    self.cmd(MsgCmd::Forget(r));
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

/// "a, b; c" -> ["a", "b", "c"] (the companion normalizes and checks them).
pub fn parse_recipients(s: &str) -> Vec<String> {
    s.split([',', ';'])
        .map(|x| x.trim().to_owned())
        .filter(|x| !x.is_empty())
        .take(10)
        .collect()
}

/// A conversation in the list: the name (cut to fit) and, at the right,
/// the unread count on the first line; a line of the last message below
/// (cut to fit). Clicked as a whole; named for a screen reader.
fn thread_row(
    ui: &mut Ui,
    row_h: f32,
    selected: bool,
    title: &str,
    unread: u64,
    snippet: &str,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), row_h),
        egui::Sense::click(),
    );
    let count = (unread > 0).then(|| format!("{unread} new"));
    let name = match &count {
        Some(c) => format!("{title}, {c}: {snippet}"),
        None => format!("{title}: {snippet}"),
    };
    resp.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::accesskit::Role::Button,
            ui.is_enabled(),
            selected,
            &name,
        )
    });
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    let visuals = ui.style().interact_selectable(&resp, selected);
    if selected || resp.hovered() || resp.highlighted() || resp.has_focus() {
        ui.painter().rect(
            rect,
            visuals.corner_radius,
            visuals.weak_bg_fill,
            visuals.bg_stroke,
            egui::StrokeKind::Inside,
        );
    }
    let inner = rect.shrink2(ui.spacing().button_padding);
    let color = visuals.text_color();
    let body = egui::TextStyle::Body;
    let gap = ui.spacing().item_spacing.x;
    let count_galley = count.map(|c| {
        egui::WidgetText::from(RichText::new(c).strong()).into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            body.clone(),
        )
    });
    let count_w = count_galley.as_ref().map_or(0.0, |g| g.size().x + gap);
    let name_galley = egui::WidgetText::from(RichText::new(title).strong()).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        (inner.width() - count_w).max(0.0),
        body.clone(),
    );
    let line2 = inner.top() + name_galley.size().y.max(ui.text_style_height(&body)) + 2.0;
    let snippet_galley = egui::WidgetText::from(RichText::new(snippet).weak()).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        inner.width(),
        body,
    );
    let painter = ui.painter_at(rect);
    painter.galley(inner.left_top(), name_galley, color);
    if let Some(g) = count_galley {
        painter.galley(
            egui::pos2(inner.right() - g.size().x, inner.top()),
            g,
            color,
        );
    }
    painter.galley(egui::pos2(inner.left(), line2), snippet_galley, color);
    resp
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
        assert!(p.contains("[SMS] by SMS"), "{p}");
        assert!(p.contains("[chat] by chat"), "{p}");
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
        assert!(p.iter().any(|t| t == "2 new"), "{p:?}");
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
        assert!(p.iter().any(|t| t == "•••"), "{p:?}");
        assert!(p.iter().any(|t| t == "2 new"), "{p:?}");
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
                    View::Threads => m.threads_view(ui),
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
                    View::Threads => m.threads_view(ui),
                    View::Contacts => m.contacts_view(ui),
                },
                m,
            );
        h.run();
        h.get_by_label_contains("+1 555-521-5554").click();
        h.run();
        h.run();
        assert_eq!(h.state().view, View::Threads);
        assert_eq!(h.state().selected, Some(1));
        assert_eq!(h.state().to, "+15555215554");
        assert!(h.state().loading_messages);
        assert_eq!(rx.try_recv(), Ok(MsgCmd::Messages(1)));
        // the name: the same
        h.state_mut().view = View::Contacts;
        h.state_mut().selected = None;
        h.run();
        h.get_by_label("Ada Lovelace").click();
        h.run();
        assert_eq!(h.state().selected, Some(1));
        assert_eq!(rx.try_recv(), Ok(MsgCmd::Messages(1)));
        // a number with no conversation: a new message, said so
        h.state_mut().threads.clear();
        h.state_mut().view = View::Contacts;
        h.run();
        h.get_by_label("Ada Lovelace").click();
        h.run();
        h.run();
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
                        View::Threads => m.threads_view(ui),
                        View::Contacts => m.contacts_view(ui),
                    },
                    m,
                );
            h.run();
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
}
