//! The Shell tab (0.3.0, docs/SHELL.md): terminals in tabs - interactive
//! PTY sessions with the phone's shell, as root (`su`, only on the user's
//! click) or as an app (`run-as`) - and "Run command", the one-shot mode
//! of before (output and errors apart, the exit status).
//!
//! The GUI thread draws, takes what the sessions sent within a budget
//! ([`ShellPane::pump`]) and sends what is typed; every session, push,
//! file and check runs on a worker (src/term_session.rs).

pub mod run;
pub mod scheme;
pub mod tab;
pub mod view;

use std::path::{Path, PathBuf};
use std::time::Instant;

use buddy_device::Device;
use egui::{Key, Modifiers, RichText, Ui};

use crate::theme::Colour;

pub use run::{MAX_BYTES, MAX_LINE, MAX_LINES, RunPane, SHOW_CHARS, shown};
use tab::{Display, Recording, TabState, TermTab};

use crate::jobs::{DeviceKey, Jobs};
use crate::term_session::{self, EndReason, RootInfo, ShellEv, ShellKind, Start};
use crate::ui::kit;

/// The most tabs per phone.
pub const MAX_TABS: usize = 12;

/// The terminal's or the one-shot mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Terminal,
    Run,
}

/// Whether the phone looks rooted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum RootState {
    #[default]
    Unknown,
    Reading,
    Known(RootInfo),
    Failed(String),
}

/// What the pane needs of the window each frame.
pub struct Cx<'a> {
    pub settings: &'a mut crate::settings::Settings,
    /// The settings' file: the history is kept beside it.
    pub settings_file: &'a Path,
    /// The phone's name and colour (the tabs' labels).
    pub phone: String,
    pub colour: Colour,
    /// This computer's folder of the Files tab (logs are suggested there).
    pub pc_folder: &'a Path,
    /// The phone's saved history's key: its identity hashed with this
    /// installation's salt (term_session::history_key; review L1).
    pub history_key: String,
    /// Privacy mode as the recorders check it (review N1).
    pub privacy: term_session::PrivacyFlag,
}

#[derive(Default)]
pub struct ShellPane {
    pub mode: Mode,
    pub run: RunPane,
    pub tabs: Vec<TermTab>,
    /// The tab shown (its index).
    pub active: usize,
    /// The tab shown beside it (its id), when the view is split.
    pub split: Option<u64>,
    next_id: u64,
    pub root: RootState,
    /// The package typed for a new app shell.
    pub app_pkg: String,
    /// An app shell asked for from the Apps tab: opened when shown.
    pub open_app: Option<String>,
    /// Commands entered (this run; between runs only when the setting is
    /// on): the newest last.
    pub history: Vec<String>,
    /// The phone whose saved history was asked for (its hash).
    history_for: Option<String>,
    /// Privacy mode: no history at all.
    pub privacy: bool,
    pub notice: Option<(String, bool)>,
    pub show_display: bool,
    /// The display window edits this tab's own settings.
    display_tab_only: bool,
    pub show_snippets: bool,
    pub show_history: bool,
    /// The recording's question: (tab id, the path typed).
    pub record_ask: Option<(u64, String)>,
    snippet_name: String,
    snippet_text: String,
    /// The terminal takes the focus next frame.
    focus_term: bool,
    /// The tab bar takes the focus next frame (Ctrl+Shift+E).
    focus_bar: bool,
    /// Pushes of dropped files going on.
    pub dropping: usize,
}

/// How long a search runs per frame (it goes on over the next ones).
pub const SEARCH_BUDGET: std::time::Duration = std::time::Duration::from_millis(3);

/// How long the shell's tabs are fed per frame, all phones together.
pub const FEED_BUDGET: std::time::Duration = std::time::Duration::from_millis(3);

impl ShellPane {
    /// Takes in every tab's output until `deadline`; true when more waits.
    pub fn pump(&mut self, deadline: Instant) -> bool {
        // privacy mode stops every recording of the phone's terminals, shown
        // or not (App::sync_privacy sets it on every phone - review N1)
        if self.privacy {
            for t in &mut self.tabs {
                if t.recording.take().is_some() {
                    self.notice = Some((
                        "Privacy mode is on: the terminal's recording stopped.".into(),
                        false,
                    ));
                }
            }
        }
        let mut more = false;
        for t in &mut self.tabs {
            more |= t.pump(deadline);
        }
        more
    }

    /// The phone went or is reopened: every session ends; the live ones
    /// start again if the same phone comes back ([`ShellPane::carry_view`]).
    pub fn stop(&mut self) {
        self.run.stop();
        for t in &mut self.tabs {
            // (live, or its connection just went with the phone: it starts
            // again when the same phone is back - not one that ended)
            let lost = matches!(t.state, TabState::Ended(EndReason::Lost(_)));
            if t.handle.is_some() || t.state == TabState::Starting || lost {
                // a root shell never starts su again by itself: it waits
                // for a click (review H4)
                if t.kind == ShellKind::Root {
                    t.root_wait = true;
                } else {
                    t.reconnect = true;
                }
                t.ended(EndReason::Lost("the phone went away".into()));
            }
            // (a recording ends with its session)
            t.recording = None;
        }
    }

    /// The tabs, history and run mode of the same phone come back (chaos
    /// BUG-10: its identity checked by the caller, never another phone's);
    /// the sessions that were live start again when it is shown.
    pub fn carry_view(&mut self, old: &mut ShellPane) {
        self.run.carry_view(&old.run);
        self.mode = old.mode;
        self.history = std::mem::take(&mut old.history);
        self.history_for = old.history_for.take();
        self.tabs = std::mem::take(&mut old.tabs);
        self.active = old.active;
        self.split = old.split;
        self.next_id = old.next_id;
        for t in &mut self.tabs {
            t.handle = None;
            if t.reconnect {
                t.term.advance(
                    b"\r\n\x1b[0m\x1b[2m-- the phone is back: a new session --\x1b[0m\r\n",
                );
            }
            if t.root_wait {
                t.term.advance(
                    b"\r\n\x1b[0m\x1b[2m-- the phone is back; the root session ended --\x1b[0m\r\n",
                );
            }
        }
    }

    fn add_tab(
        &mut self,
        jobs: &Jobs,
        dev: &Device,
        kind: ShellKind,
        settings: &crate::settings::Settings,
    ) {
        if self.tabs.len() >= MAX_TABS {
            self.notice = Some((format!("At most {MAX_TABS} terminals per phone."), true));
            return;
        }
        self.next_id += 1;
        let (rows, cols) = self
            .tabs
            .get(self.active)
            .map(|t| (t.term.rows(), t.term.cols()))
            .unwrap_or((24, 80));
        let mut t = TermTab::new(
            self.next_id,
            kind,
            rows,
            cols,
            tab::scrollback_of(settings.shell_scrollback),
        );
        start_tab(&mut t, jobs, dev);
        self.tabs.push(t);
        self.active = self.tabs.len() - 1;
        self.focus_term = true;
        self.mode = Mode::Terminal;
    }

    /// Opens a terminal of this kind (the tests, the Apps tab).
    pub fn open(
        &mut self,
        jobs: &Jobs,
        dev: &Device,
        kind: ShellKind,
        settings: &crate::settings::Settings,
    ) {
        self.add_tab(jobs, dev, kind, settings);
    }

    fn close_tab(&mut self, i: usize) {
        if i < self.tabs.len() {
            let t = self.tabs.remove(i);
            if self.split == Some(t.id) {
                self.split = None;
            }
            drop(t);
            if self.active >= self.tabs.len() {
                self.active = self.tabs.len().saturating_sub(1);
            }
        }
    }

    /// A terminal has the keyboard (the window's keys are then its).
    pub fn has_focus(&self) -> bool {
        // (the tabs shown only: a hidden tab's last state is stale)
        self.mode == Mode::Terminal
            && self
                .tabs
                .iter()
                .enumerate()
                .any(|(i, t)| (i == self.active || self.split == Some(t.id)) && t.had_focus)
    }

    /// The active tab.
    pub fn tab(&mut self) -> Option<&mut TermTab> {
        self.tabs.get_mut(self.active)
    }

    fn tab_by_id(&mut self, id: u64) -> Option<&mut TermTab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    /// A command into the history (none in privacy mode; saved when the
    /// setting is on).
    pub fn remember(&mut self, jobs: &Jobs, cmd: String, cx: &Cx<'_>, _key: &DeviceKey) {
        if self.privacy || cmd.is_empty() || cmd.len() > term_session::MAX_COMMAND {
            return;
        }
        if self.history.last() != Some(&cmd) {
            self.history.push(cmd);
        }
        let over = self.history.len().saturating_sub(term_session::MAX_HISTORY);
        self.history.drain(..over);
        if cx.settings.shell_history {
            term_session::save_history(
                jobs,
                term_session::history_path(cx.settings_file),
                cx.history_key.clone(),
                self.history.clone(),
            );
        }
    }

    /// Clears this phone's history, here and in the file.
    pub fn clear_history(&mut self, jobs: &Jobs, cx: &Cx<'_>, _key: &DeviceKey) {
        self.history.clear();
        term_session::save_history(
            jobs,
            term_session::history_path(cx.settings_file),
            cx.history_key.clone(),
            Vec::new(),
        );
        self.notice = Some(("This phone's shell history was cleared.".into(), false));
    }

    /// What a shell job answered.
    pub fn event(&mut self, ev: ShellEv) {
        match ev {
            ShellEv::Root(r) => {
                self.root = match r {
                    Ok(i) => RootState::Known(i),
                    Err(e) => RootState::Failed(e),
                };
            }
            ShellEv::Dropped { tab, result } => {
                self.dropping = self.dropping.saturating_sub(1);
                match result {
                    Ok(path) => match tab::quoted_path(&path) {
                        Some(q) => {
                            if tab == 0 {
                                if !self.run.input.is_empty() && !self.run.input.ends_with(' ') {
                                    self.run.input.push(' ');
                                }
                                self.run.input.push_str(&q);
                            } else if let Some(t) = self.tab_by_id(tab) {
                                // typed, never run: no Enter - and never into
                                // a full-screen program (vi would take it as
                                // commands - review L4)
                                if t.term.modes().alt_screen {
                                    let path = buddy_adb::text::show_bytes(&path, 200);
                                    self.notice = Some((
                                        format!("Copied to the phone as {path}; not typed: a full-screen program has the terminal."),
                                        false,
                                    ));
                                    return;
                                }
                                t.send(q.into_bytes());
                            }
                            self.notice = Some((
                                format!(
                                    "Copied to the phone: {}",
                                    buddy_adb::text::show_bytes(&path, 200)
                                ),
                                false,
                            ));
                        }
                        None => {
                            self.notice = Some((
                                "Copied to the phone; its name has a control character, so it was not typed.".into(),
                                true,
                            ))
                        }
                    },
                    Err(e) => {
                        self.notice = Some((format!("The dropped file was not copied: {e}"), true))
                    }
                }
            }
            ShellEv::History { hash, list } => {
                if self.history_for.as_deref() == Some(hash.as_str()) && !self.privacy {
                    let mut all = list;
                    for c in std::mem::take(&mut self.history) {
                        if all.last() != Some(&c) {
                            all.push(c);
                        }
                    }
                    let over = all.len().saturating_sub(term_session::MAX_HISTORY);
                    all.drain(..over);
                    self.history = all;
                }
            }
            ShellEv::LogOpened { tab, result } => {
                let mut note = None;
                if let Some(t) = self.tab_by_id(tab) {
                    match result {
                        Ok(p) => {
                            if let Some(Recording::Opening(_, w)) = t.recording.take() {
                                t.recording = Some(Recording::On(p.clone(), w));
                            }
                            note = Some((
                                format!("Recording this terminal to {}", p.display()),
                                false,
                            ));
                        }
                        Err(e) => {
                            t.recording = None;
                            note = Some((format!("The recording did not start: {e}"), true));
                        }
                    }
                }
                if note.is_some() {
                    self.notice = note;
                }
            }
            ShellEv::LogFailed { tab, why } => {
                if let Some(t) = self.tab_by_id(tab) {
                    t.recording = None;
                }
                self.notice = Some((format!("The recording stopped: {why}"), true));
            }
        }
    }

    /// Files dropped on the Shell tab: each pushed to the drop folder, its
    /// path typed into the terminal shown (or the command's line).
    pub fn drop_files(
        &mut self,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        files: Vec<PathBuf>,
        folder: &str,
    ) {
        let dir = folder_ok(folder)
            .unwrap_or(DEFAULT_DROP)
            .as_bytes()
            .to_vec();
        let tab = match self.mode {
            Mode::Run => 0,
            Mode::Terminal => match self.tabs.get(self.active) {
                Some(t) if t.handle.is_some() && t.term.modes().alt_screen => {
                    self.notice = Some((
                        "A full-screen program has the terminal: leave it first, then drop the file (its path is typed at the prompt)."
                            .into(),
                        true,
                    ));
                    return;
                }
                Some(t) if t.handle.is_some() => t.id,
                _ => {
                    self.notice = Some((
                        "Open a terminal first: a dropped file is copied to the phone and its path typed there."
                            .into(),
                        true,
                    ));
                    return;
                }
            },
        };
        for f in files.into_iter().take(16) {
            self.dropping += 1;
            term_session::push_drop(jobs, key.clone(), dev.clone(), tab, f, dir.clone());
        }
        self.notice = Some(("Copying the dropped file to the phone…".into(), false));
    }

    pub fn ui(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device, cx: &mut Cx<'_>) {
        if self.privacy {
            // (privacy mode keeps no history - not even this run's - and no
            // recording: one going on stops)
            self.history.clear();
            for t in &mut self.tabs {
                if t.recording.take().is_some() {
                    self.notice = Some((
                        "Privacy mode is on: the terminal's recording stopped.".into(),
                        false,
                    ));
                }
            }
        }
        // the saved history, once per phone (when kept)
        let hash = cx.history_key.clone();
        if cx.settings.shell_history && !self.privacy && self.history_for.as_deref() != Some(&hash)
        {
            self.history_for = Some(hash.clone());
            term_session::load_history(
                jobs,
                key.clone(),
                term_session::history_path(cx.settings_file),
                hash,
            );
        }
        if self.root == RootState::Unknown {
            self.root = RootState::Reading;
            term_session::probe_root(jobs, key.clone(), dev.clone());
        }
        if let Some(pkg) = self.open_app.take() {
            self.add_tab(jobs, dev, ShellKind::App(pkg), cx.settings);
        }
        // the sessions of a phone that came back start again
        // (a root shell waits for its click: status_line)
        for t in &mut self.tabs {
            if t.reconnect && t.handle.is_none() && t.kind != ShellKind::Root {
                t.reconnect = false;
                start_tab(t, jobs, dev);
            }
        }
        self.keys(ui, jobs, dev, cx);
        ui.horizontal(|ui| {
            kit::segmented(
                ui,
                "shell-mode",
                &mut self.mode,
                &[(Mode::Terminal, "Terminal"), (Mode::Run, "Run command")],
            );
            ui.add_space(8.0);
            self.root_chip(ui);
            if self.privacy {
                kit::chip(ui, kit::Chip::Warn, "privacy mode: no history kept");
            }
        });
        if let Some((t, bad)) = &self.notice {
            let k = if *bad {
                kit::Banner::Bad
            } else {
                kit::Banner::Cool
            };
            if kit::banner(ui, k, t, &[], true).is_some() {
                self.notice = None;
            }
        }
        match self.mode {
            Mode::Run => {
                let keep = !self.privacy;
                if let Some(cmd) = self.run.ui(ui, jobs, key, dev, &mut self.history, keep) {
                    self.remember(jobs, cmd, cx, key);
                }
            }
            Mode::Terminal => self.terminal_ui(ui, jobs, key, dev, cx),
        }
        self.windows(ui, jobs, key, dev, cx);
    }

    fn root_chip(&self, ui: &mut Ui) {
        match &self.root {
            RootState::Known(i) if i.rooted() => {
                kit::tip(
                    kit::chip(ui, kit::Chip::Bad, "rooted"),
                    &format!(
                        "Root found ({}). A root shell opens only when you ask for it: + → Root shell (su). Magisk asks on the phone.",
                        i.how()
                    ),
                );
            }
            RootState::Reading => {
                ui.label(kit::meta(ui, "checking for root…"));
            }
            _ => {}
        }
    }

    /// The pane's keys: Ctrl+Shift+T a new terminal, Ctrl+Shift+W closes
    /// it, Ctrl+PgUp / Ctrl+PgDn move between them, Ctrl+Shift+E leaves
    /// the terminal (to the tab bar).
    fn keys(&mut self, ui: &mut Ui, jobs: &Jobs, dev: &Device, cx: &mut Cx<'_>) {
        if self.mode != Mode::Terminal {
            return;
        }
        let cs = Modifiers::CTRL | Modifiers::SHIFT;
        let (new, close, prev, next, leave) = ui.input_mut(|i| {
            (
                i.consume_key(cs, Key::T),
                i.consume_key(cs, Key::W),
                i.consume_key(Modifiers::CTRL, Key::PageUp),
                i.consume_key(Modifiers::CTRL, Key::PageDown),
                i.consume_key(cs, Key::E),
            )
        });
        if new {
            self.add_tab(jobs, dev, ShellKind::Plain, cx.settings);
        }
        if close {
            self.close_tab(self.active);
        }
        let n = self.tabs.len();
        if n > 0 && prev {
            self.active = (self.active + n - 1) % n;
            self.focus_term = true;
        }
        if n > 0 && next {
            self.active = (self.active + 1) % n;
            self.focus_term = true;
        }
        if leave {
            self.focus_bar = true;
        }
    }

    fn terminal_ui(
        &mut self,
        ui: &mut Ui,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        cx: &mut Cx<'_>,
    ) {
        self.tab_bar(ui, jobs, key, dev, cx);
        if self.tabs.is_empty() {
            if kit::empty_state(
                ui,
                kit::Icon::Info,
                "No terminal open",
                "A terminal runs the phone's shell with a PTY: interactive programs (top, vi, less, su) work. Ctrl+Shift+T opens one.",
                Some("Open a terminal"),
            ) {
                self.add_tab(jobs, dev, ShellKind::Plain, cx.settings);
            }
            return;
        }
        self.active = self.active.min(self.tabs.len() - 1);
        self.status_line(ui, jobs, dev);
        self.search_bar(ui);
        let pal = crate::theme::palette(ui.ctx());
        let split = self
            .split
            .and_then(|id| self.tabs.iter().position(|t| t.id == id))
            .filter(|&i| i != self.active);
        let area = ui.available_rect_before_wrap();
        let area = egui::Rect::from_min_max(
            area.min,
            egui::pos2(area.max.x, area.max.y.max(area.min.y + 80.0)),
        );
        ui.allocate_rect(area, egui::Sense::hover());
        let rects = match split {
            Some(_) => {
                let mid = area.center().x;
                vec![
                    egui::Rect::from_min_max(area.min, egui::pos2(mid - 3.0, area.max.y)),
                    egui::Rect::from_min_max(egui::pos2(mid + 3.0, area.min.y), area.max),
                ]
            }
            None => vec![area],
        };
        let order: Vec<usize> = std::iter::once(self.active).chain(split).collect();
        let focus = std::mem::take(&mut self.focus_term);
        // files hovering over the terminal: what a drop does
        let hovering = ui.input(|i| !i.raw.hovered_files.is_empty());
        for (n, (&i, rect)) in order.iter().zip(rects).enumerate() {
            let defaults = Display::of_settings(cx.settings);
            let t = &mut self.tabs[i];
            let disp = t.own.clone().unwrap_or(defaults);
            let sch = scheme::scheme(&disp.scheme, &pal);
            let label = format!("{} · {}", cx.phone, t.label());
            let opts = view::KeyOpts {
                ctrl_v_literal: cx.settings.shell_ctrl_v_literal,
                option_meta: cx.settings.shell_option_meta,
            };
            let out = view::show(ui, rect, t, &disp, &sch, &label, focus && n == 0, opts);
            if out.focused && n == 1 {
                // (the split's other side was clicked: it is the active one now)
                self.split = Some(self.tabs[self.active].id);
                self.active = i;
            }
            if let Some(e) = out.notice {
                self.notice = Some((e, true));
            }
            if let Some(cmd) = out.entered {
                self.remember(jobs, cmd, cx, key);
            }
            if hovering && n == 0 {
                let folder = folder_ok(&cx.settings.shell_drop_folder).unwrap_or(DEFAULT_DROP);
                ui.painter()
                    .rect_filled(rect, 4.0, pal.accent_soft.gamma_multiply(0.6));
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    format!("Drop: copied to {folder} on the phone, its path typed (no Enter)"),
                    egui::FontId::proportional(15.0),
                    pal.ink,
                );
            }
        }
        // a tab no longer shown has no focus (its program is told, 1004)
        for (i, t) in self.tabs.iter_mut().enumerate() {
            if t.had_focus && !order.contains(&i) {
                t.had_focus = false;
                if let (Some(b), Some(h)) = (
                    buddy_term::input::encode_focus(false, t.term.modes()),
                    &t.handle,
                ) {
                    h.input(b);
                }
            }
        }
        // a paste of several lines: asked first
        self.paste_question(ui);
    }

    fn tab_bar(
        &mut self,
        ui: &mut Ui,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        cx: &mut Cx<'_>,
    ) {
        let pal = crate::theme::palette(ui.ctx());
        let mut close = None;
        let focus_bar = std::mem::take(&mut self.focus_bar);
        ui.horizontal_wrapped(|ui| {
            for (i, t) in self.tabs.iter().enumerate() {
                let picked = i == self.active;
                let mut text = RichText::new(format!("● {} · {}", cx.phone, t.label()));
                if picked {
                    text = text.strong();
                }
                let r = ui.selectable_label(picked, text.color(if picked { pal.ink } else { pal.ink_2 }));
                // (the phone's colour on its dot)
                ui.painter().circle_filled(
                    egui::pos2(r.rect.left() + 9.0, r.rect.center().y),
                    4.0,
                    cx.colour,
                );
                if focus_bar && picked {
                    r.request_focus();
                }
                if r.clicked() {
                    self.active = i;
                    self.focus_term = true;
                }
                let r = r.on_hover_text(format!(
                    "{} - {}. Ctrl+PgUp / Ctrl+PgDn: the tab before or after; Ctrl+Shift+E leaves the terminal.",
                    cx.phone,
                    t.kind.label()
                ));
                let _ = r;
                // (the ADB shell itself as root: every plain tab is - review M2)
                let adbd_root = t.kind == ShellKind::Plain
                    && matches!(&self.root, RootState::Known(i) if i.shell_root);
                if t.is_root() || adbd_root {
                    kit::tip(
                        kit::chip(ui, kit::Chip::Bad, "ROOT"),
                        if t.kind == ShellKind::Root {
                            "A root shell (su): every command runs as root."
                        } else if adbd_root {
                            "The phone's ADB shell runs as root (id -u is 0: adb root, a userdebug build or an emulator): every command here runs as root."
                        } else {
                            "Probably root: su was entered here and a root prompt (#) - or one of no known kind - followed. It stays marked until exit is entered and a user prompt ($) follows; a prompt alone never sets or clears it."
                        },
                    );
                }
                if t.recording.is_some() {
                    kit::tip(
                        kit::chip(ui, kit::Chip::Bad, "● REC"),
                        "This terminal's output is recorded to a file.",
                    );
                }
                if matches!(t.state, TabState::Ended(_)) {
                    ui.label(kit::meta(ui, "ended"));
                }
                if ui
                    .small_button("×")
                    .on_hover_text("Close this terminal (Ctrl+Shift+W): its session ends")
                    .clicked()
                {
                    close = Some(i);
                }
                ui.add_space(6.0);
            }
            ui.menu_button("+", |ui| {
                if ui.button("Shell").on_hover_text("Ctrl+Shift+T").clicked() {
                    self.add_tab(jobs, dev, ShellKind::Plain, cx.settings);
                    ui.close();
                }
                let rooted = matches!(&self.root, RootState::Known(i) if i.rooted());
                let r = ui.add_enabled(
                    rooted,
                    egui::Button::new(RichText::new("Root shell (su)").color(pal.bad)),
                );
                let r = if rooted {
                    r.on_hover_text("Runs su in a new terminal: every command there runs as root. Magisk asks on the phone.")
                } else {
                    r.on_disabled_hover_text(match &self.root {
                        RootState::Failed(e) => format!("Root could not be checked: {e}"),
                        RootState::Reading | RootState::Unknown => "Checking whether the phone is rooted…".into(),
                        _ => "This phone shows no root (no su, no Magisk or KernelSU).".into(),
                    })
                };
                if r.clicked() {
                    self.add_tab(jobs, dev, ShellKind::Root, cx.settings);
                    ui.close();
                }
                ui.separator();
                ui.label("App shell (run-as, a debuggable app):");
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.app_pkg)
                            .hint_text("org.example.app")
                            .desired_width(180.0),
                    );
                    let ok = buddy_device::cmd::is_package(self.app_pkg.trim());
                    if ui.add_enabled(ok, egui::Button::new("Open")).clicked() {
                        let p = self.app_pkg.trim().to_owned();
                        self.add_tab(jobs, dev, ShellKind::App(p), cx.settings);
                        ui.close();
                    }
                });
            });
            if self.tabs.len() > 1 {
                let on = self.split.is_some();
                if ui
                    .selectable_label(on, "Split")
                    .on_hover_text("Two terminals side by side: this one and the next")
                    .clicked()
                {
                    self.split = if on {
                        None
                    } else {
                        let next = (self.active + 1) % self.tabs.len();
                        Some(self.tabs[next].id)
                    };
                }
            }
            ui.menu_button("More", |ui| {
                if ui.button("Display…").clicked() {
                    self.show_display = true;
                    ui.close();
                }
                if ui.button("Snippets…").clicked() {
                    self.show_snippets = true;
                    ui.close();
                }
                if ui.button("History…").clicked() {
                    self.show_history = true;
                    ui.close();
                }
                if let Some(t) = self.tabs.get(self.active) {
                    if t.recording.is_some() {
                        if ui.button("Stop recording").clicked() {
                            if let Some(t) = self.tabs.get_mut(self.active) {
                                t.recording = None;
                            }
                            self.notice = Some(("The recording stopped.".into(), false));
                            ui.close();
                        }
                    } else if ui
                        .add_enabled(
                            t.handle.is_some() && !self.privacy,
                            egui::Button::new("Record to a file…"),
                        )
                        .on_disabled_hover_text("Not in privacy mode, and only while the session runs")
                        .clicked()
                    {
                        let stamp = crate::logfile::timestamp(std::time::SystemTime::now())
                            .replace([':', '.'], "-");
                        let name = format!(
                            "shell-{}-{}.log",
                            cx.phone.replace(|c: char| !c.is_ascii_alphanumeric(), "_"),
                            stamp
                        );
                        self.record_ask = Some((t.id, cx.pc_folder.join(name).display().to_string()));
                        ui.close();
                    }
                }
                if ui.button("Search… (Ctrl+Shift+F)").clicked() {
                    if let Some(t) = self.tabs.get_mut(self.active) {
                        t.search.open = true;
                        t.search.focus = true;
                    }
                    ui.close();
                }
            });
        });
        if let Some(i) = close {
            self.close_tab(i);
        }
        let _ = key;
    }

    /// The active session's state: starting, ended (and Restart), legacy.
    fn status_line(&mut self, ui: &mut Ui, jobs: &Jobs, dev: &Device) {
        let Some(t) = self.tabs.get_mut(self.active) else {
            return;
        };
        if t.root_wait && t.handle.is_none() {
            // (review H4: su runs again only on this click)
            if kit::banner(
                ui,
                kit::Banner::Warn,
                "The root session ended (the phone went away and came back). su runs again only when you ask.",
                &["Open root shell again"],
                false,
            ) == Some(0)
            {
                t.root_wait = false;
                t.reconnect = false;
                t.term
                    .advance(b"\r\n\x1b[0m\x1b[2m-- root shell opened again --\x1b[0m\r\n");
                start_tab(t, jobs, dev);
                self.focus_term = true;
            }
            return;
        }
        match &t.state {
            TabState::Starting => {
                kit::spinner(ui, None, "Opening the shell…");
            }
            TabState::Ended(why) => {
                let text = why.text();
                if kit::banner(ui, kit::Banner::Warn, &text, &["Restart"], false) == Some(0) {
                    t.term
                        .advance(b"\r\n\x1b[0m\x1b[2m-- restarted --\x1b[0m\r\n");
                    start_tab(t, jobs, dev);
                    self.focus_term = true;
                }
            }
            TabState::Live => {
                let dropped =
                    t.term.responses_dropped() + t.handle.as_ref().map_or(0, |h| h.answers_dropped);
                if dropped > 0 {
                    ui.label(kit::meta(
                        ui,
                        format!("{dropped} answers to the program's terminal queries were dropped (it asked faster than it read)."),
                    ));
                }
                if let Some(f) = &t.fallback {
                    ui.label(kit::meta(
                        ui,
                        format!("Legacy shell: {f} - no resize, no exit status."),
                    ));
                }
            }
        }
    }

    fn search_bar(&mut self, ui: &mut Ui) {
        let Some(t) = self.tabs.get_mut(self.active) else {
            return;
        };
        if !t.search.open {
            return;
        }
        let mut close = false;
        ui.horizontal(|ui| {
            ui.label("Find:");
            let r = ui.add(
                egui::TextEdit::singleline(&mut t.search.query)
                    .char_limit(buddy_term::MAX_QUERY)
                    .desired_width(240.0)
                    .hint_text("in the scrollback and the screen"),
            );
            if std::mem::take(&mut t.search.focus) {
                r.request_focus();
            }
            let mut go: Option<bool> = None;
            if r.changed() {
                t.search.current = None;
                go = Some(true);
            }
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                go = Some(ui.input(|i| i.modifiers.shift));
                r.request_focus();
            }
            if ui.input(|i| i.key_pressed(Key::Escape)) && r.has_focus() {
                close = true;
            }
            if ui.checkbox(&mut t.search.case, "Match case").changed() {
                t.search.current = None;
                go = Some(true);
            }
            if ui
                .button("↑")
                .on_hover_text("The match before (Shift+Enter)")
                .clicked()
            {
                go = Some(true);
            }
            if ui
                .button("↓")
                .on_hover_text("The match after (Enter)")
                .clicked()
            {
                go = Some(false);
            }
            if let Some(back) = go {
                // a new search, run a few rows a frame (review H2): from
                // the end, backwards - the newest match first
                let from = t.search.current.map(|m| if back { m.start } else { m.end });
                t.search.job = Some(t.term.searcher(&t.search.query, t.search.case, from, back));
                t.search.none = false;
            }
            if t.search.job.is_some() {
                ui.label(kit::meta(ui, "searching…"));
            } else if t.search.none {
                ui.label(kit::meta(ui, "no match"));
            }
            if ui.button("Close").clicked() {
                close = true;
            }
        });
        // the search's next rows, within this frame's share
        if let Some(job) = t.search.job.as_mut() {
            let end = Instant::now() + SEARCH_BUDGET;
            loop {
                match t.term.search_step(job, 64) {
                    buddy_term::Step::More if Instant::now() < end => continue,
                    buddy_term::Step::More => {
                        ui.ctx().request_repaint();
                        break;
                    }
                    buddy_term::Step::NotFound => {
                        t.search.job = None;
                        t.search.none = !t.search.query.is_empty();
                        break;
                    }
                    buddy_term::Step::Found(m) => {
                        t.search.job = None;
                        t.search.current = Some(m);
                        // the match in view
                        let top = t.term.view_top();
                        let rows = t.term.rows() as u64;
                        if m.start.line < top || m.start.line >= top + rows {
                            let want = t.term.screen_top().saturating_sub(
                                m.start
                                    .line
                                    .saturating_sub(rows / 2)
                                    .max(t.term.first_line())
                                    .min(t.term.screen_top()),
                            );
                            let now = t.term.display_offset() as isize;
                            t.term.scroll_view(want as isize - now);
                        }
                        break;
                    }
                }
            }
        }
        if close {
            t.search = Default::default();
            self.focus_term = true;
        }
    }

    /// The paste question (review H3, M1): how many lines and how many run,
    /// the control characters named, every line whole in a list that
    /// scrolls (only the rows in view are drawn).
    fn paste_question(&mut self, ui: &mut Ui) {
        let Some(t) = self.tabs.get_mut(self.active) else {
            return;
        };
        let Some(ask) = t.paste_ask.as_ref() else {
            return;
        };
        let mut answer = None;
        let pal = crate::theme::palette(ui.ctx());
        egui::Modal::new(egui::Id::unique(("shell-paste", t.id))).show(ui.ctx(), |ui| {
            ui.set_max_width(760.0);
            let title = if ask.lines > 1 {
                format!("Paste {} lines into the shell?", ask.lines)
            } else if ask.runs > 0 {
                "Paste a line that runs?".to_owned()
            } else {
                "Paste text with control characters?".to_owned()
            };
            ui.heading(title);
            if ask.runs > 0 {
                ui.label(format!(
                    "{} of them end in a line break: each of those runs as a command on the phone.",
                    ask.runs
                ));
            }
            if !ask.controls.is_empty() {
                ui.label(
                    RichText::new(format!(
                        "It holds control characters: {} - a shell can run or change a line with them (^O runs it in mksh and bash).",
                        ask.controls.join(" ")
                    ))
                    .color(pal.bad),
                );
            }
            egui::Frame::new()
                .fill(pal.sunken)
                .inner_margin(6.0)
                .show(ui, |ui| {
                    let row_h = ui.text_style_height(&egui::TextStyle::Monospace);
                    egui::ScrollArea::both()
                        .id_salt("paste-rows")
                        .max_height(320.0)
                        .auto_shrink([false, true])
                        .show_rows(ui, row_h, ask.rows.len(), |ui, range| {
                            for r in &ask.rows[range] {
                                ui.add(
                                    egui::Label::new(RichText::new(r).monospace()).extend(),
                                );
                            }
                        });
                });
            if t.term.modes().bracketed_paste {
                ui.label(kit::meta(
                    ui,
                    "The program asked for bracketed paste: it gets the text as one paste.",
                ));
            }
            ui.horizontal(|ui| {
                if kit::primary_button(ui, "Paste").clicked() {
                    answer = Some(true);
                }
                if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                    answer = Some(false);
                }
            });
        });
        match answer {
            Some(true) => {
                if let Some(a) = t.paste_ask.take() {
                    t.paste_now(&a.text);
                }
                self.focus_term = true;
            }
            Some(false) => {
                t.paste_ask = None;
                self.focus_term = true;
            }
            None => {}
        }
    }

    fn windows(
        &mut self,
        ui: &mut Ui,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        cx: &mut Cx<'_>,
    ) {
        let _ = dev;
        let ctx = ui.ctx().clone();
        if self.show_display {
            let mut open = true;
            egui::Window::new("Terminal display")
                .open(&mut open)
                .resizable(false)
                .show(&ctx, |ui| self.display_window(ui, cx));
            self.show_display = open;
        }
        if self.show_snippets {
            let mut open = true;
            egui::Window::new("Snippets")
                .open(&mut open)
                .show(&ctx, |ui| self.snippets_window(ui, cx));
            self.show_snippets = open;
        }
        if self.show_history {
            let mut open = true;
            egui::Window::new("Shell history")
                .open(&mut open)
                .show(&ctx, |ui| self.history_window(ui, jobs, key, cx));
            self.show_history = open;
        }
        if let Some((id, mut path)) = self.record_ask.take() {
            let mut keep = true;
            let mut start = false;
            egui::Modal::new(egui::Id::unique("shell-record")).show(&ctx, |ui| {
                ui.heading("Record this terminal to a file");
                ui.label("Everything the phone's shell shows from now on is written to the file, as it comes (with its control sequences). A file that is there already is never overwritten.");
                ui.add(egui::TextEdit::singleline(&mut path).desired_width(420.0));
                ui.horizontal(|ui| {
                    let ok = Path::new(path.trim()).is_absolute();
                    if kit::primary_button_enabled(ui, ok, "Start recording").clicked() {
                        start = true;
                    }
                    if ui.button("Cancel").clicked() {
                        keep = false;
                        self.focus_term = true;
                    }
                });
            });
            if start {
                let p = PathBuf::from(path.trim());
                let phone = cx.phone.clone();
                if let Some(t) = self.tab_by_id(id) {
                    let header = format!(
                        "Script started on {} - {} ({})\n",
                        crate::logfile::timestamp(std::time::SystemTime::now()),
                        phone,
                        t.kind.label()
                    );
                    let w = term_session::open_log(
                        jobs,
                        key.clone(),
                        id,
                        p.clone(),
                        header,
                        cx.privacy.clone(),
                    );
                    t.recording = Some(Recording::Opening(p, w));
                }
                self.focus_term = true;
            } else if keep {
                self.record_ask = Some((id, path));
            }
        }
    }

    fn display_window(&mut self, ui: &mut Ui, cx: &mut Cx<'_>) {
        let has_tab = !self.tabs.is_empty();
        ui.horizontal(|ui| {
            ui.radio_value(
                &mut self.display_tab_only,
                false,
                "Default for new terminals",
            );
            ui.add_enabled_ui(has_tab, |ui| {
                ui.radio_value(&mut self.display_tab_only, true, "This terminal only");
            });
        });
        let defaults = Display::of_settings(cx.settings);
        let mut d = if self.display_tab_only {
            self.tabs
                .get(self.active)
                .and_then(|t| t.own.clone())
                .unwrap_or_else(|| defaults.clone())
        } else {
            defaults.clone()
        };
        let before = d.clone();
        egui::Grid::new("shell-display")
            .num_columns(2)
            .show(ui, |ui| {
                ui.label("Font");
                egui::ComboBox::from_id_salt("shell-font")
                    .selected_text(if d.font == "hack" {
                        "Hack"
                    } else {
                        "Atkinson Hyperlegible Mono"
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut d.font,
                            "atkinson".into(),
                            "Atkinson Hyperlegible Mono",
                        );
                        ui.selectable_value(&mut d.font, "hack".into(), "Hack");
                    });
                ui.end_row();
                ui.label("Size");
                ui.add(egui::Slider::new(&mut d.size, 8.0..=32.0).step_by(1.0));
                ui.end_row();
                ui.label("Colours");
                let all = scheme::all();
                let name = all
                    .iter()
                    .find(|(id, _)| *id == d.scheme)
                    .map(|(_, n)| n.clone())
                    .unwrap_or_else(|| "Follow the window's theme".into());
                egui::ComboBox::from_id_salt("shell-scheme")
                    .selected_text(name)
                    .show_ui(ui, |ui| {
                        for (id, n) in &all {
                            ui.selectable_value(&mut d.scheme, id.clone(), n);
                        }
                    });
                ui.end_row();
                ui.label("Cursor");
                ui.horizontal(|ui| {
                    for (id, n) in [
                        ("block", "Block"),
                        ("underline", "Underline"),
                        ("bar", "Bar"),
                    ] {
                        ui.radio_value(&mut d.cursor, id.to_owned(), n);
                    }
                    ui.checkbox(&mut d.blink, "Blinks");
                });
                ui.end_row();
            });
        if d != before {
            if self.display_tab_only {
                if let Some(t) = self.tabs.get_mut(self.active) {
                    t.own = Some(d);
                }
            } else {
                cx.settings.shell_font = d.font;
                cx.settings.shell_font_size = d.size;
                cx.settings.shell_scheme = d.scheme;
                cx.settings.shell_cursor = d.cursor;
                cx.settings.shell_cursor_blink = d.blink;
            }
        }
        if self.display_tab_only
            && self.tabs.get(self.active).is_some_and(|t| t.own.is_some())
            && ui.button("Use the defaults again").clicked()
            && let Some(t) = self.tabs.get_mut(self.active)
        {
            t.own = None;
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.label("Scrollback (lines)");
            let mut n = tab::scrollback_of(cx.settings.shell_scrollback) as u32;
            if ui
                .add(
                    egui::DragValue::new(&mut n)
                        .range(100..=buddy_term::Term::MAX_SCROLLBACK as u32),
                )
                .changed()
            {
                cx.settings.shell_scrollback = n;
                for t in &mut self.tabs {
                    t.term.set_scrollback_limit(n as usize);
                }
            }
        });
        ui.separator();
        ui.checkbox(
            &mut cx.settings.shell_ctrl_v_literal,
            "Ctrl+V sends ^V to the phone (Ctrl+Shift+V and Shift+Insert paste)",
        );
        if cfg!(target_os = "macos") {
            ui.checkbox(
                &mut cx.settings.shell_option_meta,
                "Option is Meta (Esc and the key, for the shell's Alt keys)",
            );
        }
        ui.label(kit::meta(
            ui,
            format!(
                "A terminal keeps at most {} lines and {} MiB of scrollback (whichever is reached first), at most {} terminals a phone.",
                buddy_term::Term::MAX_SCROLLBACK,
                (buddy_term::term::MAX_HISTORY_CELLS * 16) >> 20,
                MAX_TABS
            ),
        ));
        ui.horizontal(|ui| {
            ui.label("Dropped files go to");
            ui.add(
                egui::TextEdit::singleline(&mut cx.settings.shell_drop_folder).desired_width(220.0),
            );
        });
        if folder_ok(&cx.settings.shell_drop_folder).is_none() {
            ui.label(kit::meta(
                ui,
                format!("Not a folder path: {DEFAULT_DROP} is used."),
            ));
        }
    }

    fn snippets_window(&mut self, ui: &mut Ui, cx: &mut Cx<'_>) {
        ui.label("Saved commands: inserted into the terminal without Enter.");
        let mut insert = None;
        let mut remove = None;
        egui::ScrollArea::vertical()
            .max_height(260.0)
            .show(ui, |ui| {
                for (i, s) in cx.settings.shell_snippets.iter().enumerate() {
                    ui.horizontal(|ui| {
                        if ui.button("Insert").clicked() {
                            insert = Some(s.text.clone());
                        }
                        ui.label(RichText::new(&s.name).strong());
                        ui.label(
                            RichText::new(buddy_adb::text::clean_line(&s.text, 60)).monospace(),
                        );
                        if ui.small_button("Delete").clicked() {
                            remove = Some(i);
                        }
                    });
                }
            });
        if let Some(i) = remove {
            cx.settings.shell_snippets.remove(i);
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.label("Name");
            ui.add(egui::TextEdit::singleline(&mut self.snippet_name).desired_width(160.0));
        });
        ui.add(
            egui::TextEdit::multiline(&mut self.snippet_text)
                .font(egui::TextStyle::Monospace)
                .desired_rows(3)
                .hint_text("the command"),
        );
        let ok = !self.snippet_name.trim().is_empty()
            && !self.snippet_text.trim().is_empty()
            && self.snippet_text.len() <= crate::settings::MAX_SNIPPET
            && cx.settings.shell_snippets.len() < crate::settings::MAX_SNIPPETS;
        if ui
            .add_enabled(ok, egui::Button::new("Save the snippet"))
            .clicked()
        {
            cx.settings.shell_snippets.push(crate::settings::Snippet {
                name: self.snippet_name.trim().to_owned(),
                text: std::mem::take(&mut self.snippet_text),
            });
            self.snippet_name.clear();
        }
        if let Some(text) = insert {
            self.insert(&text);
        }
    }

    /// Text into the terminal shown (or the command line): never with
    /// Enter - a trailing line break is left out; several lines ask first.
    pub fn insert(&mut self, text: &str) {
        let text = text.trim_end_matches(['\n', '\r']);
        match self.mode {
            Mode::Run => self.run.input = text.replace(['\n', '\r'], " "),
            Mode::Terminal => {
                let r = match self.tabs.get_mut(self.active) {
                    Some(t) if t.handle.is_some() => t.paste(text),
                    _ => Err("Open a terminal first.".into()),
                };
                if let Err(e) = r {
                    self.notice = Some((e, true));
                }
                self.focus_term = true;
            }
        }
    }

    fn history_window(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, cx: &mut Cx<'_>) {
        if self.privacy {
            ui.label("Privacy mode is on: no history is kept.");
        } else {
            kit::switch(
                ui,
                &mut cx.settings.shell_history,
                "Keep this phone's history between runs",
            );
            ui.label(kit::meta(
                ui,
                if cx.settings.shell_history {
                    "Kept in shell-history.json beside the settings, per phone (by a hash, not its serial)."
                } else {
                    "Kept for this run only."
                },
            ));
        }
        let mut insert = None;
        egui::ScrollArea::vertical()
            .max_height(320.0)
            .show(ui, |ui| {
                for c in self.history.iter().rev() {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(buddy_adb::text::clean_line(c, 120)).monospace(),
                            )
                            .frame(false),
                        )
                        .on_hover_text("Insert it (no Enter)")
                        .clicked()
                    {
                        insert = Some(c.clone());
                    }
                }
            });
        if ui.button("Clear history").clicked() {
            self.clear_history(jobs, cx, key);
        }
        if let Some(c) = insert {
            self.insert(&c);
        }
    }
}

/// Where dropped files go when the setting is not a folder path.
pub const DEFAULT_DROP: &str = "/sdcard/Download";

/// The drop folder, when it is an absolute path without control
/// characters or `..`.
pub fn folder_ok(f: &str) -> Option<&str> {
    let f = f.trim();
    (f.starts_with('/')
        && f.len() <= 1024
        && !f.chars().any(|c| c.is_control())
        && !f.split('/').any(|p| p == ".."))
    .then_some(f)
}

/// (Re)starts a tab's session at its size.
fn start_tab(t: &mut TermTab, jobs: &Jobs, dev: &Device) {
    t.handle = Some(term_session::start(
        jobs,
        dev.clone(),
        Start {
            kind: t.kind.clone(),
            rows: t.term.rows(),
            cols: t.term.cols(),
            width_px: 0,
            height_px: 0,
            force_legacy: t.force_legacy,
        },
    ));
    t.sent_size = (t.term.rows(), t.term.cols());
    // (a new session starts with no root state of the last one - review N5)
    t.reset_root();
    t.state = TabState::Starting;
    t.proto = None;
    t.fallback = None;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drop_folders() {
        assert_eq!(folder_ok("/sdcard/Download"), Some("/sdcard/Download"));
        assert_eq!(folder_ok(" /data/local/tmp "), Some("/data/local/tmp"));
        assert_eq!(folder_ok("Download"), None);
        assert_eq!(folder_ok("/sdcard/../data"), None);
        assert_eq!(folder_ok("/sdcard/a\nb"), None);
    }
}
