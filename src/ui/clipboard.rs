//! The Clipboard page (docs/CLIPBOARD.md): the phone's clipboard and this
//! computer's, side by side (one below the other when narrow), what is in
//! each and the buttons that carry it across; live copying, off by default;
//! the recent clips of this session.
//!
//! Nothing is read before the page is opened. Clips are never logged,
//! written or put into a title.

use std::path::PathBuf;
use std::time::{Instant, SystemTime};

use buddy_device::Device;
use egui::{Align, Layout, RichText, TextEdit, TextureHandle, TextureOptions, Ui, vec2};

use super::kit;
use crate::clipboard::host::{self, HostClipboard, HostCmd, HostEvent, HostHandle};
use crate::clipboard::live::{Decision, Echo};
use crate::clipboard::phone::{self, Fix, PhoneCmd, PhoneEvent, PhoneHandle, Problem, Way};
use crate::clipboard::{Clip, Content, History, Key, MAX_SET_UNITS, Picture, Secrets};
use crate::jobs::Jobs;

/// The text shown before "Show all".
const SHOWN: usize = 2000;
/// The most of a long text drawn at all (a mebibyte lays out too slowly).
const SHOWN_ALL: usize = 100_000;

/// This computer's half, and what all phones share.
#[derive(Default)]
pub struct Center {
    /// The clipboard to use (main sets the system's; the tests a fake).
    pub provider: Option<Box<dyn HostClipboard>>,
    host: Option<HostHandle>,
    pub computer: Option<Result<Clip, String>>,
    reading: Option<Instant>,
    /// The text typed to be sent.
    pub compose: String,
    /// A picture file named to be sent, and the picture once read.
    pub picture_path: String,
    pub chosen: Option<Picture>,
    opening: bool,
    pub history: History,
    pub echo: Echo,
    pub secrets: Secrets,
    /// Secrets the user asked to see (the page's "Show").
    shown: std::collections::HashSet<Key>,
    /// How a copy a Screen page asked for went: the phone, and why not.
    screen_results: Vec<(String, Result<(), String>)>,
    watching: bool,
    pub notice: Option<(String, bool)>,
    show_all: bool,
    textures: Textures,
}

#[derive(Default)]
struct Textures(Vec<(crate::clipboard::Key, TextureHandle)>);

impl Textures {
    fn get(&mut self, ctx: &egui::Context, p: &Picture) -> Option<TextureHandle> {
        let pre = p.preview.as_ref()?;
        if let Some((_, t)) = self.0.iter().find(|(k, _)| *k == p.key) {
            return Some(t.clone());
        }
        let img = egui::ColorImage::from_rgba_unmultiplied(
            [pre.width as usize, pre.height as usize],
            &pre.pixels,
        );
        let t = ctx.load_texture("clipboard", img, TextureOptions::LINEAR);
        self.0.truncate(3);
        self.0.insert(0, (p.key, t.clone()));
        Some(t)
    }
}

impl Center {
    /// The computer's worker (started by the first use).
    fn host(&mut self, jobs: &Jobs) -> Option<&HostHandle> {
        if self.host.is_none()
            && let Some(p) = self.provider.take()
        {
            self.host = Some(host::start(jobs, p));
        }
        self.host.as_ref()
    }

    pub fn read(&mut self, jobs: &Jobs) {
        match self.host(jobs) {
            Some(h) => {
                h.send(HostCmd::Read);
                self.reading = Some(Instant::now());
            }
            None => self.computer = Some(Err("this computer has no clipboard here".into())),
        }
    }

    pub fn copy(&mut self, jobs: &Jobs, content: Content) {
        self.copy_for(jobs, content, None);
    }

    /// `asker`: the phone whose Screen page waits to hear how it went.
    fn copy_for(&mut self, jobs: &Jobs, content: Content, asker: Option<&str>) {
        let secret = self.secrets.has(content.key());
        if let Some(k) = content.key() {
            // (before the set: a watch must not take it for a new clip)
            self.echo.put_on_computer(k);
        }
        let asker = asker.map(str::to_owned);
        match self.host(jobs) {
            Some(h) => h.send(HostCmd::Set(content, secret, asker)),
            None => {
                let why = "this computer has no clipboard here".to_owned();
                if let Some(a) = asker {
                    self.screen_results.push((a, Err(why.clone())));
                }
                self.notice = Some((why, true));
            }
        }
    }

    /// A clip that just arrived: the sensitive mark it carries is kept by
    /// its key, one it had before is put on it again.
    fn mark(&mut self, c: &mut Clip) {
        if c.revealed {
            c.secret = true;
        }
        let key = c.key();
        if c.secret {
            if let Some(k) = key {
                self.secrets.mark(k);
            }
        } else {
            c.secret = self.secrets.has(key);
        }
    }

    /// Hidden until asked: a secret the user has not asked to see.
    fn hidden(&self, clip: &Clip) -> Option<Key> {
        clip.key()
            .filter(|k| self.secrets.has(Some(*k)) && !self.shown.contains(k))
    }

    pub fn open_picture(&mut self, jobs: &Jobs, path: PathBuf) {
        self.opening = true;
        if let Some(h) = self.host(jobs) {
            h.send(HostCmd::Open(path));
        } else {
            self.opening = false;
        }
    }

    pub fn watch_computer(&mut self, jobs: &Jobs, on: bool) {
        if self.watching != on {
            self.watching = on;
            if let Some(h) = self.host(jobs) {
                h.send(HostCmd::Watch(on));
            }
        }
    }
}

/// What the page says of a computer clip whose secret mark can't be read.
pub const UNSURE: &str =
    "Whether this is marked as a secret could not be read: live does not send it by itself.";

/// A request of another page (the Screen page's two buttons).
pub enum Want {
    /// The phone's clipboard onto this computer's.
    Get,
    /// This text into the phone's clipboard.
    Set(String),
}

/// One phone's half.
#[derive(Default)]
pub struct ClipPane {
    worker: Option<PhoneHandle>,
    /// A stopped worker that may still be ending: the next one waits.
    ended: Option<crossbeam_channel::Receiver<()>>,
    /// The page was opened: the first reads are done.
    opened: bool,
    pub phone: Option<Result<Clip, Problem>>,
    reading: Option<Instant>,
    sending: Option<Instant>,
    pub way: Option<Way>,
    /// Live, as asked; `watching` once the phone says so.
    pub live: bool,
    pub watching: bool,
    /// New phone clips are copied to this computer.
    pub live_copy: bool,
    /// New computer clips are sent to this phone.
    pub live_send: bool,
    /// Why live stopped, or what a send gave.
    pub notice: Option<(Problem, bool)>,
    show_all: bool,
    /// The Screen page asked for the phone's clip to be copied here.
    copy_next: bool,
    /// The Screen page waits for the outcome (shown there).
    for_screen: bool,
    pub screen_said: Option<(String, bool)>,
    stopped: Option<String>,
    saving: Option<crossbeam_channel::Receiver<Result<PathBuf, String>>>,
}

impl ClipPane {
    fn worker(&mut self, jobs: &Jobs, dev: &Device) -> &PhoneHandle {
        self.worker
            .get_or_insert_with(|| phone::start(jobs, dev.clone(), self.ended.take()))
    }

    /// The phone went away (or its connection's question opened): nothing
    /// more is asked, live is off.
    pub fn stop(&mut self) {
        let had = self.live || self.live_send;
        let ended = self
            .worker
            .as_ref()
            .map(|w| w.ended.clone())
            .or_else(|| self.ended.take());
        *self = ClipPane {
            ended,
            ..ClipPane::default()
        };
        if had {
            self.stopped = Some("Clipboard live was turned off: the phone went away".into());
            self.notice = Some((
                Problem {
                    text: "Live was turned off: the phone went away".into(),
                    fix: None,
                },
                true,
            ));
        }
    }

    /// Clips move by themselves.
    pub fn is_live(&self) -> bool {
        self.watching || self.live_send
    }

    /// What is to be said outside the page: live ended without the user.
    pub fn take_stopped(&mut self) -> Option<String> {
        self.stopped.take()
    }

    pub fn active(&self) -> bool {
        self.worker.is_some()
    }

    fn read(
        &mut self,
        jobs: &Jobs,
        dev: &Device,
        trust: Option<buddy_companion::setup::Trust>,
        reveal: Option<u64>,
    ) {
        self.worker(jobs, dev)
            .send(trust, PhoneCmd::Read { reveal });
        self.reading = Some(Instant::now());
        self.notice = None;
    }

    fn send(
        &mut self,
        jobs: &Jobs,
        dev: &Device,
        trust: Option<buddy_companion::setup::Trust>,
        content: &Content,
        center: &mut Center,
        serial: &str,
    ) {
        let secret = center.secrets.has(content.key());
        let cmd = match content {
            Content::Text { text, .. } => PhoneCmd::SetText(text.clone(), secret),
            Content::Image(p) => PhoneCmd::SetImage(p.clone(), secret),
            _ => return,
        };
        if let Some(k) = content.key() {
            center.echo.put_on_phone(serial, k);
        }
        self.worker(jobs, dev).send(trust, cmd);
        self.sending = Some(Instant::now());
        self.notice = None;
    }

    /// A request of the Screen page.
    pub fn want(
        &mut self,
        jobs: &Jobs,
        dev: &Device,
        trust: Option<buddy_companion::setup::Trust>,
        want: Want,
        center: &mut Center,
        serial: &str,
    ) {
        self.for_screen = true;
        match want {
            Want::Get => {
                self.copy_next = true;
                self.read(jobs, dev, trust, None);
            }
            Want::Set(t) => {
                let content = Content::text(t);
                self.send(jobs, dev, trust, &content, center, serial);
            }
        }
    }

    fn tell_screen(&mut self, text: String, bad: bool) {
        self.for_screen = false;
        self.screen_said = Some((format!("Phone clipboard: {text}"), bad));
    }

    fn say(&mut self, text: String, bad: bool, fix: Option<Fix>) {
        if std::mem::take(&mut self.for_screen) {
            self.screen_said = Some((format!("Phone clipboard: {text}"), bad));
        }
        self.notice = Some((Problem { text, fix }, bad));
    }
}

/// The computer's events, once a frame.
pub fn pump_computer(center: &mut Center, jobs: &Jobs) -> Vec<Clip> {
    let mut changed = Vec::new();
    let Some(h) = &center.host else {
        return changed;
    };
    let events: Vec<HostEvent> = h.events.try_iter().collect();
    for e in events {
        match e {
            HostEvent::Clip(mut r) => {
                center.reading = None;
                center.show_all = false;
                if let Ok(c) = &mut r {
                    center.mark(c);
                    if let Some(k) = c.key() {
                        center.echo.computer_shows(k);
                    }
                    center.history.add("This computer", c);
                }
                center.computer = Some(r);
            }
            HostEvent::Changed(mut c) => {
                center.mark(&mut c);
                center.history.add("This computer", &c);
                center.computer = Some(Ok(c.clone()));
                changed.push(c);
            }
            HostEvent::Set(r, secret, asker) => {
                if let Some(a) = asker {
                    center
                        .screen_results
                        .push((a, r.as_ref().map(|_| ()).map_err(Clone::clone)));
                }
                match r {
                    Ok(keys) => {
                        for k in keys {
                            // (what the platform made of it is as secret)
                            if secret {
                                center.secrets.mark(k);
                            }
                            center.echo.put_on_computer(k);
                        }
                        center.notice = Some(("Copied to this computer's clipboard".into(), false));
                        center.read(jobs);
                    }
                    Err(e) => center.notice = Some((e, true)),
                }
            }
            HostEvent::Opened(r) => {
                center.opening = false;
                match r {
                    Ok(p) => center.chosen = Some(p),
                    Err(e) => center.notice = Some((e, true)),
                }
            }
        }
    }
    changed
}

/// Which of this computer's new clips live may send, decided once for all
/// phones; true: too many in a short time, live sending is to stop.
pub fn approve_computer(center: &mut Center, changed: &[Clip], now: Instant) -> (Vec<Clip>, bool) {
    let mut send = Vec::new();
    for c in changed {
        let Some(k) = c.key() else { continue };
        center.echo.computer_shows(k);
        // (a secret never travels by itself, nor what may be one)
        if c.secret || c.unsure {
            continue;
        }
        match center.echo.from_computer(k, now) {
            Decision::Copy => send.push(c.clone()),
            Decision::Echo => {}
            Decision::Runaway => return (Vec::new(), true),
        }
    }
    (send, false)
}

/// Live sending stops after a burst.
pub fn runaway_computer(pane: &mut ClipPane, center: &mut Center) {
    if pane.live_send {
        runaway(pane, center);
    }
}

/// One phone's events, and the computer's changes for it, once a frame.
#[allow(clippy::too_many_arguments)]
pub fn pump_phone(
    pane: &mut ClipPane,
    center: &mut Center,
    jobs: &Jobs,
    trust: Option<buddy_companion::setup::Trust>,
    serial: &str,
    name: &str,
    computer_changed: &[Clip],
    now: Instant,
) {
    let mut i = 0;
    while i < center.screen_results.len() {
        if center.screen_results[i].0 == serial {
            match center.screen_results.remove(i).1 {
                Ok(()) => pane.tell_screen("copied to this computer".into(), false),
                Err(e) => pane.tell_screen(format!("not copied: {e}"), true),
            }
        } else {
            i += 1;
        }
    }
    let events: Vec<PhoneEvent> = pane
        .worker
        .as_ref()
        .map(|w| w.events.try_iter().collect())
        .unwrap_or_default();
    for e in events {
        match e {
            PhoneEvent::Way(w) => pane.way = Some(w),
            PhoneEvent::Read(mut r) => {
                pane.reading = None;
                pane.show_all = false;
                if let Ok(c) = &mut r {
                    center.mark(c);
                    if let Some(k) = c.key() {
                        center.echo.phone_shows(serial, k);
                    }
                }
                match &r {
                    Ok(c) => center.history.add(name, c),
                    Err(p) => pane.say(p.text.clone(), true, p.fix),
                }
                if std::mem::take(&mut pane.copy_next)
                    && let Ok(c) = &r
                {
                    match c.content {
                        Content::Text { .. } | Content::Image(_) => {
                            // (said when it is done)
                            center.copy_for(jobs, c.content.clone(), Some(serial));
                        }
                        Content::Sensitive => pane.say(
                            "the phone marks it sensitive (a password?): not copied".into(),
                            true,
                            None,
                        ),
                        Content::Empty => pane.say("it is empty".into(), false, None),
                        _ => pane.say("it holds nothing that can be copied".into(), true, None),
                    }
                }
                pane.phone = Some(r);
            }
            PhoneEvent::Changed(mut c) => {
                center.mark(&mut c);
                center.history.add(name, &c);
                pane.show_all = false;
                if pane.live_copy
                    && !c.secret
                    && let Some(k) = c.key()
                {
                    match center.echo.from_phone(serial, k, now) {
                        Decision::Copy => center.copy(jobs, c.content.clone()),
                        Decision::Echo => {}
                        Decision::Runaway => runaway(pane, center),
                    }
                }
                if let Some(k) = c.key() {
                    center.echo.phone_shows(serial, k);
                }
                pane.phone = Some(Ok(c));
            }
            PhoneEvent::Sent(r) => {
                pane.sending = None;
                match r {
                    Ok(k) => {
                        // (a read answered meanwhile may have forgotten it)
                        center.echo.put_on_phone(serial, k);
                        pane.say("sent to the phone's clipboard".into(), false, None);
                    }
                    Err(p) => pane.say(p.text, true, p.fix),
                }
            }
            PhoneEvent::Watching(r) => match r {
                Ok(on) => pane.watching = on,
                Err(p) => {
                    if pane.watching {
                        pane.stopped = Some(p.text.clone());
                    }
                    pane.watching = false;
                    pane.live = false;
                    pane.live_copy = false;
                    pane.say(p.text, true, p.fix);
                }
            },
        }
    }
    if let Some(r) = pane.saving.as_ref().and_then(|r| r.try_recv().ok()) {
        pane.saving = None;
        match r {
            Ok(p) => pane.say(format!("saved as {}", p.display()), false, None),
            Err(e) => pane.say(e, true, None),
        }
    }
    if !pane.live_send {
        return;
    }
    for c in computer_changed {
        let Some(k) = c.key() else { continue };
        let cmd = match &c.content {
            Content::Text { text, .. } if text.encode_utf16().count() <= MAX_SET_UNITS => {
                PhoneCmd::SetText(text.clone(), false)
            }
            Content::Image(p) => PhoneCmd::SetImage(p.clone(), false),
            _ => continue,
        };
        center.echo.put_on_phone(serial, k);
        if let Some(w) = &pane.worker {
            w.send(trust, cmd);
            pane.sending = Some(now);
        }
    }
}

fn count(chars: usize) -> String {
    match chars {
        1 => "1 character".to_owned(),
        n => format!("{n} characters"),
    }
}

fn runaway(pane: &mut ClipPane, center: &mut Center) {
    pane.live_copy = false;
    pane.live_send = false;
    center.echo.reset_guard();
    pane.stopped = Some("Clipboard live was turned off: too many clips in a few seconds".into());
    pane.say(
        "Automatic copying was turned off: too many clips in a few seconds (something may be copying them back)".into(),
        true,
        None,
    );
}

/// What the page needs of the app around it.
pub struct PageCtx<'a> {
    pub jobs: &'a Jobs,
    pub dev: &'a Device,
    pub serial: &'a str,
    pub trust: Option<buddy_companion::setup::Trust>,
    /// Privacy mode: contents masked.
    pub privacy: bool,
    /// Where "Save as file" writes.
    pub folder: &'a std::path::Path,
}

/// What the page asks of the app.
#[derive(Default)]
pub struct PageOut {
    pub goto_companion: bool,
}

enum Act {
    RefreshPhone(Option<u64>),
    Show(Key),
    CopyToComputer(Content),
    Save(Content),
    ToPhone(Content),
    RefreshComputer,
    OpenPicture,
}

fn when(at: SystemTime) -> String {
    let secs = at
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs()) as i64;
    let t = (secs + crate::localtime::offset(secs)).rem_euclid(86_400);
    let utc = if crate::localtime::local() {
        ""
    } else {
        " UTC"
    };
    format!("{:02}:{:02}:{:02}{utc}", t / 3600, (t / 60) % 60, t % 60)
}

fn size_text(n: usize) -> String {
    if n >= 1 << 20 {
        format!("{:.1} MiB", n as f64 / f64::from(1 << 20))
    } else if n >= 1 << 10 {
        format!("{:.0} KiB", n as f64 / 1024.0)
    } else {
        format!("{n} bytes")
    }
}

fn cut(text: &str, max: usize) -> (&str, bool) {
    match text.char_indices().nth(max) {
        Some((i, _)) => (&text[..i], true),
        None => (text, false),
    }
}

/// A clip's content, read only, with "Show all" for a long text.
fn show_content(
    ui: &mut Ui,
    content: &Content,
    textures: &mut Textures,
    show_all: &mut bool,
    privacy: bool,
    id: &str,
) {
    match content {
        Content::Empty => {
            ui.label(RichText::new("The clipboard is empty.").weak());
        }
        Content::Text {
            text,
            also,
            truncated,
        } => {
            let chars = text.chars().count();
            if privacy {
                ui.label(format!("{} of text, hidden (privacy mode).", count(chars)));
            } else {
                let (shown, more) = cut(text, if *show_all { SHOWN_ALL } else { SHOWN });
                let mut read_only = shown;
                egui::ScrollArea::vertical()
                    .id_salt(id)
                    .max_height(220.0)
                    .show(ui, |ui| {
                        ui.add(
                            TextEdit::multiline(&mut read_only)
                                .desired_width(f32::INFINITY)
                                .desired_rows(3),
                        );
                    });
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!("Text, {}", count(chars)))
                            .small()
                            .weak(),
                    );
                    if more && !*show_all && ui.small_button("Show all").clicked() {
                        *show_all = true;
                    } else if more && *show_all {
                        ui.label(
                            RichText::new("Only the start is shown; copy and save take all of it.")
                                .small()
                                .weak(),
                        );
                    }
                });
            }
            if *truncated {
                ui.label(
                    RichText::new("The phone sent only the first 100 000 characters.").small(),
                );
            }
            if !also.is_empty() {
                ui.label(
                    RichText::new(format!(
                        "The clip also holds {}: not opened, only the text is taken.",
                        also.join(", ")
                    ))
                    .small()
                    .weak(),
                );
            }
        }
        Content::Image(p) => {
            if privacy {
                ui.label("A picture, hidden (privacy mode).");
            } else if let Some(t) = textures.get(ui.ctx(), p) {
                let size = t.size_vec2();
                let max = egui::vec2(ui.available_width().max(80.0), 220.0);
                let scale = (max.x / size.x).min(max.y / size.y).min(1.0);
                ui.add(
                    egui::Image::new((t.id(), size * scale))
                        .alt_text("The picture on the clipboard"),
                );
            } else {
                ui.label("This kind of picture can't be shown here; save it as a file.");
            }
            let format = p.mime.trim_start_matches("image/").to_uppercase();
            let size = size_text(p.bytes.len());
            let line = if p.width == 0 {
                format!("Picture, {format}, {size}")
            } else {
                format!("Picture, {} × {}, {format}, {size}", p.width, p.height)
            };
            ui.label(RichText::new(line).small().weak());
        }
        Content::Sensitive => {
            ui.label(
                "Marked sensitive on the phone (a password manager's copy, say): it was not fetched.",
            );
        }
        Content::Named(what) => {
            ui.label(format!(
                "The clipboard holds {what}. It is not opened, and can't be copied from here."
            ));
        }
        Content::Refused(why) => {
            super::error_label(ui, &format!("Not taken: {why}"));
        }
    }
}

fn carries(c: &Content) -> bool {
    matches!(c, Content::Text { .. } | Content::Image(_))
}

fn phone_half(
    ui: &mut Ui,
    pane: &mut ClipPane,
    center: &mut Center,
    cx: &PageCtx<'_>,
    acts: &mut Vec<Act>,
    out: &mut PageOut,
) {
    kit::section(ui, "Phone");
    let content = match &pane.phone {
        Some(Ok(c)) => Some(c.clone()),
        _ => None,
    };
    let can = content.as_ref().is_some_and(|c| carries(&c.content));
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(pane.reading.is_none(), egui::Button::new("Refresh"))
            .on_hover_text("Read the phone's clipboard now")
            .clicked()
        {
            acts.push(Act::RefreshPhone(None));
        }
        if ui
            .add_enabled(can, egui::Button::new("Copy to this computer"))
            .clicked()
            && let Some(c) = &content
        {
            acts.push(Act::CopyToComputer(c.content.clone()));
        }
        if ui
            .add_enabled(can, egui::Button::new("Save as file"))
            .on_hover_text("Into the folder on this computer chosen on the Files page")
            .clicked()
            && let Some(c) = &content
        {
            acts.push(Act::Save(c.content.clone()));
        }
    });
    if pane.reading.is_some() {
        kit::spinner(ui, pane.reading, "Reading the phone's clipboard…");
    }
    if let Some(c) = &content {
        match center.hidden(c).filter(|_| !c.revealed) {
            Some(k) => hidden_clip(ui, k, "Show the phone's sensitive clip", acts),
            None => show_content(
                ui,
                &c.content,
                &mut center.textures,
                &mut pane.show_all,
                cx.privacy,
                "clip-phone",
            ),
        }
        if c.content == Content::Sensitive
            && matches!(pane.way, Some(Way::Helper(_)))
            && ui.button("Show anyway").clicked()
        {
            acts.push(Act::RefreshPhone(Some(c.stamp)));
        }
        if c.revealed {
            ui.label(
                RichText::new(
                    "Sensitive, shown because you asked. The recent list hides it, and it stays marked where you copy it.",
                )
                .small(),
            );
        }
        ui.label(
            RichText::new(format!("Read at {}", when(c.at)))
                .small()
                .weak(),
        );
    } else if pane.reading.is_none() && pane.notice.is_none() {
        ui.label(RichText::new("Not read yet.").weak());
    }
    if let Some((p, bad)) = pane.notice.clone() {
        if bad {
            super::error_label(ui, &p.text);
        } else {
            ui.label(&p.text);
        }
        match p.fix {
            Some(Fix::Switch(sw)) => {
                if ui.button("Open the switch on the phone").clicked()
                    && let Some(w) = &pane.worker
                {
                    w.send(cx.trust, PhoneCmd::ShowSwitch(sw));
                }
            }
            Some(Fix::Companion) if ui.button("Go to the Companion page").clicked() => {
                out.goto_companion = true;
            }
            Some(Fix::Companion) => {}
            None => {}
        }
    }
    match &pane.way {
        Some(Way::Helper(h)) => {
            ui.label(
                RichText::new("Read over ADB: nothing comes to the front on the phone.")
                    .small()
                    .weak(),
            )
            .on_hover_text(h.label());
        }
        Some(Way::Companion(why)) => {
            ui.label(
                RichText::new(
                    "Read through the companion app: it comes to the front for a moment.",
                )
                .small()
                .weak(),
            )
            .on_hover_text(why);
        }
        None => {}
    }
}

fn computer_half(
    ui: &mut Ui,
    center: &mut Center,
    cx: &PageCtx<'_>,
    sending: Option<Instant>,
    acts: &mut Vec<Act>,
) {
    kit::section(ui, "This computer");
    let content = match &center.computer {
        Some(Ok(c)) => Some(c.clone()),
        _ => None,
    };
    let can = content.as_ref().is_some_and(|c| carries(&c.content));
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(center.reading.is_none(), egui::Button::new("Refresh "))
            .on_hover_text("Read this computer's clipboard now")
            .clicked()
        {
            acts.push(Act::RefreshComputer);
        }
        if ui
            .add_enabled(
                can && sending.is_none(),
                egui::Button::new("Copy to the phone"),
            )
            .clicked()
            && let Some(c) = &content
        {
            acts.push(Act::ToPhone(c.content.clone()));
        }
    });
    if sending.is_some() {
        kit::spinner(ui, sending, "Sending to the phone…");
    }
    match &center.computer {
        Some(Ok(c)) => {
            match center.hidden(c) {
                Some(k) => hidden_clip(ui, k, "Show this computer's sensitive clip", acts),
                None => show_content(
                    ui,
                    &c.content,
                    &mut center.textures,
                    &mut center.show_all,
                    cx.privacy,
                    "clip-computer",
                ),
            }
            if c.unsure {
                ui.label(RichText::new(UNSURE).small());
            }
            ui.label(
                RichText::new(format!("Read at {}", when(c.at)))
                    .small()
                    .weak(),
            );
        }
        Some(Err(e)) => super::error_label(ui, e),
        None => {
            ui.label(RichText::new("Not read yet.").weak());
        }
    }
    if let Some((t, bad)) = &center.notice {
        if *bad {
            super::error_label(ui, t);
        } else {
            ui.label(t);
        }
    }
    ui.add_space(6.0);
    let label = ui.label("Write a text and send it:");
    ui.add(
        TextEdit::multiline(&mut center.compose)
            .desired_width(f32::INFINITY)
            .desired_rows(2)
            .password(cx.privacy)
            .hint_text("Text for the phone's clipboard"),
    )
    .labelled_by(label.id);
    ui.horizontal_wrapped(|ui| {
        let units = center.compose.encode_utf16().count();
        let fits = units > 0 && units <= MAX_SET_UNITS;
        if ui
            .add_enabled(
                fits && sending.is_none(),
                egui::Button::new("Send this text"),
            )
            .clicked()
        {
            acts.push(Act::ToPhone(Content::text(center.compose.clone())));
        }
        if content.as_ref().is_some_and(|c| {
            matches!(c.content, Content::Text { .. }) && center.hidden(c).is_none()
        }) && ui.button("Edit the computer's text").clicked()
            && let Some(Content::Text { text, .. }) = content.as_ref().map(|c| &c.content)
        {
            center.compose = cut(text, MAX_SET_UNITS).0.to_owned();
        }
        if units > MAX_SET_UNITS {
            ui.label("Too long: a phone takes 100 000 characters.");
        }
    });
    ui.add_space(6.0);
    let label = ui.label("Or send a picture file (type its path or drop it here):");
    ui.horizontal(|ui| {
        let w = (ui.available_width() - 90.0).max(80.0);
        let r = ui
            .add(TextEdit::singleline(&mut center.picture_path).desired_width(w))
            .labelled_by(label.id);
        let entered = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let some = !center.picture_path.trim().is_empty() && !center.opening;
        if ui.add_enabled(some, egui::Button::new("Open")).clicked() || (entered && some) {
            acts.push(Act::OpenPicture);
        }
    });
    if let Some(p) = center.chosen.clone() {
        let mut all = false;
        show_content(
            ui,
            &Content::Image(p.clone()),
            &mut center.textures,
            &mut all,
            cx.privacy,
            "clip-chosen",
        );
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(sending.is_none(), egui::Button::new("Send this picture"))
                .clicked()
            {
                acts.push(Act::ToPhone(Content::Image(p)));
            }
            if ui.button("Remove").clicked() {
                center.chosen = None;
            }
        });
    }
}

fn hidden_clip(ui: &mut Ui, key: Key, button: &str, acts: &mut Vec<Act>) {
    ui.label("Sensitive clip (a password?): hidden.");
    if ui.button(button).clicked() {
        acts.push(Act::Show(key));
    }
}

fn live_row(ui: &mut Ui, pane: &mut ClipPane, cx: &PageCtx<'_>) {
    kit::section(ui, "Live");
    ui.horizontal_wrapped(|ui| {
        if pane.is_live() {
            kit::chip(ui, kit::Chip::Warn, "LIVE").on_hover_text("Clips move by themselves");
        }
        let mut live = pane.live;
        if ui
            .checkbox(&mut live, "Show new phone clips by themselves")
            .changed()
        {
            pane.live = live;
            if !live {
                pane.live_copy = false;
                pane.watching = false;
            }
            pane.worker(cx.jobs, cx.dev)
                .send(cx.trust, PhoneCmd::Watch(live));
            pane.notice = None;
        }
        ui.add_enabled_ui(pane.live, |ui| {
            ui.checkbox(&mut pane.live_copy, "… and copy them to this computer");
        });
        ui.checkbox(&mut pane.live_send, "Send new computer clips to the phone");
    });
    ui.label(
        RichText::new(
            "Off by default, for this phone only, and off again when the phone goes. A clip marked sensitive - by the phone, or by the program that copied it here - never travels by itself; one without a mark is a clip like any other.",
        )
        .small()
        .weak(),
    );
}

fn history(ui: &mut Ui, center: &mut Center, cx: &PageCtx<'_>, acts: &mut Vec<Act>) {
    kit::section(ui, "Recent clips of this session");
    if center.history.items.is_empty() {
        ui.label(RichText::new("None yet. They are kept in memory only, at most 10.").weak());
        return;
    }
    if ui.button("Forget all").clicked() {
        center.history.forget(); // gui-ok: a list in memory, no cache
        center.shown.clear();
        return;
    }
    for (i, (from, c)) in center.history.items.iter().enumerate() {
        ui.push_id(i, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button("To this computer").clicked() {
                    acts.push(Act::CopyToComputer(c.content.clone()));
                }
                if ui.button("To the phone").clicked() {
                    acts.push(Act::ToPhone(c.content.clone()));
                }
                ui.label(
                    RichText::new(format!("{from}, {}", when(c.at)))
                        .small()
                        .weak(),
                );
                if let Some(k) = center.hidden(c) {
                    ui.label("Sensitive clip");
                    if ui.button("Show").clicked() {
                        acts.push(Act::Show(k));
                    }
                    return;
                }
                let what = match &c.content {
                    Content::Text { text, .. } if cx.privacy => {
                        format!("Text, {}", count(text.chars().count()))
                    }
                    Content::Text { text, .. } => {
                        let (start, more) = cut(text, 60);
                        let mut line: String = start
                            .chars()
                            .map(|c| if c.is_control() { ' ' } else { c })
                            .collect();
                        if more {
                            // (cut at a word, and said so)
                            if let Some(at) = line.rfind(' ').filter(|at| *at > 30) {
                                line.truncate(at);
                            }
                            line.push('…');
                        }
                        line
                    }
                    Content::Image(p) if p.width == 0 => format!(
                        "Picture ({})",
                        p.mime.trim_start_matches("image/").to_uppercase()
                    ),
                    Content::Image(p) => format!("Picture, {} × {}", p.width, p.height),
                    _ => String::new(),
                };
                ui.add(egui::Label::new(what).truncate());
            });
        });
    }
}

/// The page.
pub fn page(ui: &mut Ui, pane: &mut ClipPane, center: &mut Center, cx: &PageCtx<'_>) -> PageOut {
    let mut out = PageOut::default();
    let mut acts = Vec::new();
    if !pane.opened {
        // (the first look: both clipboards, once)
        pane.opened = true;
        pane.read(cx.jobs, cx.dev, cx.trust, None);
        center.read(cx.jobs);
    }
    // (no scroll area of its own: the window's centre scrolls the page)
    live_row(ui, pane, cx);
    ui.add_space(8.0);
    let sending = pane.sending;
    // (inside the page's edge, where a card's border would be cut: what is
    // above has already made the page as wide as the edge, so the cards get
    // an area of their own)
    // (the height only bounds what may be used, not what is taken: a low one
    // would squeeze the text boxes)
    let inside = vec2(ui.available_width() - 12.0, 4000.0);
    ui.allocate_ui_with_layout(inside, Layout::top_down(Align::Min), |ui| {
        if ui.available_width() >= 748.0 {
            ui.columns(2, |cols| {
                kit::group_frame(&cols[0]).show(&mut cols[0], |ui| {
                    ui.set_width(ui.available_width());
                    phone_half(ui, pane, center, cx, &mut acts, &mut out);
                });
                kit::group_frame(&cols[1]).show(&mut cols[1], |ui| {
                    ui.set_width(ui.available_width());
                    computer_half(ui, center, cx, sending, &mut acts);
                });
            });
        } else {
            kit::group_frame(ui).show(ui, |ui| {
                ui.set_width(ui.available_width());
                phone_half(ui, pane, center, cx, &mut acts, &mut out);
            });
            kit::group_frame(ui).show(ui, |ui| {
                ui.set_width(ui.available_width());
                computer_half(ui, center, cx, sending, &mut acts);
            });
        }
    });
    ui.add_space(8.0);
    history(ui, center, cx, &mut acts);
    ui.add_space(8.0);
    ui.label(
        RichText::new(if cfg!(any(windows, target_os = "macos")) {
            "What is copied to this computer stays on its clipboard after buddy closes."
        } else {
            "Linux: what buddy copied to this computer stays after buddy closes only if a clipboard manager keeps it."
        })
        .small()
        .weak(),
    );
    // (watching the computer only while some phone takes its clips)
    for a in acts {
        match a {
            Act::RefreshPhone(reveal) => pane.read(cx.jobs, cx.dev, cx.trust, reveal),
            Act::CopyToComputer(c) => center.copy(cx.jobs, c),
            Act::Show(k) => {
                center.shown.insert(k);
            }
            Act::Save(c) => save(pane, cx, c),
            Act::ToPhone(c) => pane.send(cx.jobs, cx.dev, cx.trust, &c, center, cx.serial),
            Act::RefreshComputer => center.read(cx.jobs),
            Act::OpenPicture => {
                let p = PathBuf::from(center.picture_path.trim());
                center.open_picture(cx.jobs, p);
            }
        }
    }
    out
}

/// "Save as file": the one time a clip goes to disk, on the user's click.
fn save(pane: &mut ClipPane, cx: &PageCtx<'_>, content: Content) {
    let (bytes, ext): (std::sync::Arc<[u8]>, &str) = match &content {
        Content::Text { text, .. } => (text.as_bytes().into(), "txt"),
        Content::Image(p) => (p.bytes.clone(), p.extension()),
        _ => return,
    };
    let folder = cx.folder.to_path_buf();
    let (tx, rx) = crossbeam_channel::bounded(1);
    cx.jobs.spawn("save the clip", move |jobs| {
        let _ = tx.send(write_new(&folder, ext, &bytes));
        jobs.repaint();
    });
    pane.saving = Some(rx);
}

// gui-worker: the save job
fn write_new(folder: &std::path::Path, ext: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    use std::io::Write;
    for n in 0..1000 {
        let name = if n == 0 {
            format!("phone-clipboard.{ext}")
        } else {
            format!("phone-clipboard-{n}.{ext}")
        };
        let path = folder.join(name);
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        match o.open(&path) {
            Ok(mut f) => {
                return f
                    .write_all(bytes)
                    .map(|()| path)
                    .map_err(|e| format!("saving: {e}"));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("saving: {e}")),
        }
    }
    Err("saving: no free file name".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(t: &str) -> Clip {
        Clip::new(Content::text(t.to_owned()), 0)
    }

    #[test]
    fn what_live_may_send_from_this_computer() {
        let mut center = Center::default();
        let now = Instant::now();
        // what was copied here from a phone does not go on
        center
            .echo
            .put_on_computer(clip("a").content.key().unwrap());
        assert!(
            approve_computer(&mut center, &[clip("a")], now)
                .0
                .is_empty()
        );
        // another is news, and then the first one is again
        assert_eq!(approve_computer(&mut center, &[clip("b")], now).0.len(), 1);
        assert_eq!(approve_computer(&mut center, &[clip("a")], now).0.len(), 1);
        // a secret never goes by itself
        let mut secret = clip("c");
        secret.secret = true;
        assert!(approve_computer(&mut center, &[secret], now).0.is_empty());
        // a burst ends it
        let many: Vec<Clip> = (0..20).map(|n| clip(&format!("n{n}"))).collect();
        assert!(approve_computer(&mut center, &many, now).1);
    }
}
