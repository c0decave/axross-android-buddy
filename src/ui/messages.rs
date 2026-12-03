//! Messages and contacts (through the companion). Every send - new, reply,
//! again - goes through one question ([`MessagesPane::ask_send`]); the
//! compose box is cleared only once the send is on disk; a send that may
//! have gone shows "?" with its text kept until the phone says or the user
//! forgets it; "Send again" only for a send proven not sent, and it asks.
//! Privacy mode hides numbers, names and texts everywhere in this tab: the
//! lists, the conversation, the To: field (shown masked, the real numbers
//! kept for the send), the text typed, the contacts, the outbox and the
//! notices (review 8, N8-L1).

use buddy_device::Device;
use buddy_messages::model::{masked_number, masked_numbers_in};
use buddy_messages::{Contact, Entry, Message, Summary, Thread};
use egui::{RichText, Ui};

use super::error_label;
use crate::jobs::{DeviceKey, Jobs};
use crate::messages::{self, MsgCmd, MsgEvent, MsgHandle};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Threads,
    Contacts,
}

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
    /// A permission the companion lacks (its package, the permission's
    /// short name): said with how to grant it, and a button (the user's U2).
    pub missing: Option<(String, String)>,
    pub view: View,
    pub notice: Option<(String, bool)>,
    /// The companion is missing or older than needed (why).
    pub companion: Option<String>,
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
            missing: None,
            view: View::Threads,
            notice: None,
            companion: None,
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
            }
            MsgEvent::Threads(t) => self.threads = t,
            MsgEvent::Messages(t, m) => {
                if Some(t) == self.selected {
                    self.messages = m;
                }
            }
            MsgEvent::Contacts(c) => self.contacts = c,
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
            } => self.missing = Some((package, permission)),
            MsgEvent::SendEnded(client_ref) => {
                if self.pending.as_deref() == Some(client_ref.as_str()) {
                    self.pending = None;
                }
            }
            MsgEvent::Done(what, r) => {
                self.notice = Some(match r {
                    Ok(t) => (format!("{what}: {t}"), false),
                    Err(e) => (format!("{what}: {e}"), true),
                })
            }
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
        ui.horizontal(|ui| {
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
                if !self.detail.is_empty() {
                    ui.label(RichText::new(self.said(&self.detail)).weak());
                }
            }
            ui.separator();
            ui.selectable_value(&mut self.view, View::Threads, "Conversations");
            if ui
                .selectable_value(&mut self.view, View::Contacts, "Contacts")
                .clicked()
            {
                self.cmd(MsgCmd::Contacts);
            }
            ui.separator();
            ui.checkbox(&mut self.privacy, "Privacy mode")
                .on_hover_text("Hides numbers, names and texts in this tab");
        });
        self.notice_line(ui);
        self.missing_card(ui, jobs, key, dev);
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

    /// A permission the companion lacks: what it is for, how it is granted
    /// on the phone, and "Grant over ADB" - only on this click, never by
    /// itself (the user's U2).
    fn missing_card(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        let Some((package, permission)) = self.missing.clone() else {
            return;
        };
        let mut close = false;
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.label(crate::messages::permission_text(&permission));
            ui.horizontal(|ui| {
                if ui
                    .button(format!("Grant {permission} over ADB"))
                    .on_hover_text(format!(
                        "pm grant {package} android.permission.{permission} - on this phone, now"
                    ))
                    .clicked()
                {
                    crate::ops::change(
                        jobs,
                        key.clone(),
                        dev.clone(),
                        crate::jobs::Pane::Apps,
                        crate::ops::Change::CompanionPermission {
                            package: package.clone(),
                            permission: permission.clone(),
                        },
                    );
                    close = true;
                }
                if ui.button("Hide").clicked() {
                    close = true;
                }
            });
        });
        if close {
            self.missing = None;
        }
    }

    /// The last notice (a number in it masked in privacy mode).
    fn notice_line(&self, ui: &mut Ui) {
        if let Some((t, err)) = &self.notice {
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

    fn threads_view(&mut self, ui: &mut Ui) {
        let mut pick = None;
        let compose_h = 70.0;
        ui.columns(2, |cols| {
            // (a row: the name and the unread count, then a line of the
            // last message - each line cut to the width on its own)
            let pad = cols[0].spacing().button_padding.y;
            let row_h = cols[0].text_style_height(&egui::TextStyle::Body) * 2.0 + 2.0 * pad + 2.0;
            egui::ScrollArea::vertical()
                .id_salt("threads")
                .auto_shrink([false, false])
                .max_height((cols[0].available_height() - compose_h).max(80.0))
                .show_rows(&mut cols[0], row_h, self.threads.len(), |ui, range| {
                    for t in &self.threads[range] {
                        let title = if self.privacy {
                            t.addresses
                                .iter()
                                .map(|a| masked_number(a))
                                .collect::<Vec<_>>()
                                .join(", ")
                        } else {
                            t.title.clone()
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
                        if thread_row(ui, row_h, sel, &title, t.unread, &snippet).clicked() {
                            pick = Some(t.clone());
                        }
                    }
                });
            let ui = &mut cols[1];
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
                        let line = format!(
                            "{} {}",
                            if mine { "→" } else { "←" },
                            self.body(&m.body.replace('\n', " "))
                        );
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
            self.selected = Some(t.id);
            self.messages.clear();
            self.to = t.addresses.join(", ");
            self.cmd(MsgCmd::Messages(t.id));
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

    fn contacts_view(&mut self, ui: &mut Ui) {
        let row_h = ui.text_style_height(&egui::TextStyle::Body) + 6.0;
        let mut to = None;
        egui::ScrollArea::vertical()
            .id_salt("contacts")
            .auto_shrink([false, false])
            .show_rows(ui, row_h, self.contacts.len(), |ui, range| {
                for c in &self.contacts[range] {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "{}{}",
                                if c.starred { "★ " } else { "" },
                                self.name(&c.name)
                            ))
                            .strong(),
                        );
                        for (n, norm, kind) in &c.numbers {
                            if ui
                                .small_button(format!("{} ({kind})", self.num(n)))
                                .on_hover_text("Write to this number")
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
            self.to = n;
            self.selected = None;
            self.messages.clear();
            self.view = View::Threads;
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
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
