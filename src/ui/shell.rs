//! The shell: one command at a time, each on a stream of its own (output
//! and errors apart, the exit status, Cancel ends the stream).

use std::collections::VecDeque;

use buddy_adb::Cancel;
use buddy_device::Device;
use egui::{Key, RichText, Ui};

use crate::jobs::{DeviceKey, Jobs};
use crate::ops;

/// Lines kept.
pub const MAX_LINES: usize = 20_000;
/// The most of one line kept (the rest is said, not kept).
pub const MAX_LINE: usize = 1 << 20;
/// The most of all lines kept together.
pub const MAX_BYTES: usize = 64 << 20;
/// The most of one line shown (a longer one is cut on screen and can be
/// copied whole): laying out a 786 KB line took a 165 ms frame (buddy
/// review 1, M14).
pub const SHOW_CHARS: usize = 2000;

#[derive(Default)]
pub struct ShellPane {
    input: String,
    history: Vec<String>,
    hist_pos: Option<usize>,
    /// (text, is stderr, is the command line)
    pub lines: VecDeque<(String, bool, bool)>,
    /// The last line is still being written to.
    open_line: bool,
    /// Bytes in `lines`.
    bytes: usize,
    run: u64,
    running: Option<Cancel>,
}

/// `part` onto `line`, the line kept to [`MAX_LINE`] bytes (at a char
/// boundary; a mark says the rest was left).
fn push_capped(line: &mut String, part: &str) {
    const MARK: &str = " […]";
    if line.ends_with(MARK) && line.len() >= MAX_LINE {
        return;
    }
    let room = MAX_LINE.saturating_sub(line.len());
    if part.len() <= room {
        line.push_str(part);
        return;
    }
    let mut cut = room.saturating_sub(MARK.len());
    while cut > 0 && !part.is_char_boundary(cut) {
        cut -= 1;
    }
    line.push_str(&part[..cut]);
    line.push_str(MARK);
}

/// What of a line is shown: at most [`SHOW_CHARS`] characters; true when
/// it was cut.
pub fn shown(t: &str) -> (std::borrow::Cow<'_, str>, bool) {
    match t.char_indices().nth(SHOW_CHARS) {
        None => (std::borrow::Cow::Borrowed(t), false),
        Some((at, _)) => (
            std::borrow::Cow::Owned(format!("{}… ({} more bytes)", &t[..at], t.len() - at)),
            true,
        ),
    }
}

impl ShellPane {
    /// The history and the lines of a phone that came back (chaos BUG-10);
    /// nothing runs.
    pub fn carry_view(&mut self, old: &ShellPane) {
        self.input = old.input.clone();
        self.history = old.history.clone();
        self.lines = old.lines.clone();
        self.bytes = old.bytes;
    }

    pub fn stop(&mut self) {
        if let Some(c) = self.running.take() {
            c.cancel();
        }
    }

    pub fn output(&mut self, run: u64, text: &str, stderr: bool) {
        if run != self.run {
            return;
        }
        let parts: Vec<&str> = text.split('\n').collect();
        for (i, part) in parts.iter().enumerate() {
            let is_last = i + 1 == parts.len();
            let go_on = i == 0
                && self.open_line
                && matches!(self.lines.back(), Some(l) if l.1 == stderr && !l.2);
            if go_on {
                let l = self.lines.back_mut().unwrap();
                let before = l.0.len();
                push_capped(&mut l.0, part);
                self.bytes += l.0.len() - before;
            } else if !(is_last && part.is_empty()) {
                let mut t = String::new();
                push_capped(&mut t, part);
                self.bytes += t.len();
                self.lines.push_back((t, stderr, false));
            }
        }
        self.open_line = parts.last().is_some_and(|p| !p.is_empty());
        while self.lines.len() > MAX_LINES || (self.bytes > MAX_BYTES && self.lines.len() > 1) {
            if let Some(l) = self.lines.pop_front() {
                self.bytes -= l.0.len();
            }
        }
    }

    pub fn done(&mut self, run: u64, result: Result<i32, String>) {
        if run != self.run {
            return;
        }
        self.running = None;
        self.open_line = false;
        let text = match result {
            Ok(0) => return,
            Ok(s) => format!("(exit status {s})"),
            Err(e) => format!("({e})"),
        };
        self.bytes += text.len();
        self.lines.push_back((text, true, false));
    }

    fn run(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        let cmd = self.input.trim().to_owned();
        if cmd.is_empty() || self.running.is_some() {
            return;
        }
        if cmd.contains('\0') {
            self.lines
                .push_back(("(a NUL character cannot be sent)".into(), true, false));
            return;
        }
        if self.history.last() != Some(&cmd) {
            self.history.push(cmd.clone());
        }
        self.hist_pos = None;
        self.input.clear();
        self.run += 1;
        self.bytes += cmd.len() + 2;
        self.lines.push_back((format!("$ {cmd}"), false, true));
        self.open_line = false;
        let cancel = Cancel::new();
        self.running = Some(cancel.clone());
        ops::shell_run(jobs, key.clone(), dev.clone(), self.run, cmd, cancel);
    }

    pub fn ui(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        let input_h = 36.0;
        let row_h = ui.text_style_height(&egui::TextStyle::Monospace) + 2.0;
        let pal = crate::theme::palette(ui.ctx());
        // the shell's own surface
        egui::Frame::new()
            .fill(pal.shell_bg)
            .inner_margin(4.0)
            .show(ui, |ui| {
                egui::ScrollArea::both()
                    .id_salt("shell")
                    .max_height((ui.available_height() - input_h - 8.0).max(80.0))
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show_rows(ui, row_h, self.lines.len(), |ui, range| {
                        for i in range {
                            let (t, err, cmd) = &self.lines[i];
                            let (shown, cut) = shown(t);
                            let mut rt = RichText::new(shown).monospace();
                            if *err {
                                rt = rt.color(pal.shell_err);
                            } else if *cmd {
                                rt = rt.strong().color(pal.shell_cmd);
                            } else {
                                rt = rt.color(pal.shell_text);
                            }
                            let r = ui.add(egui::Label::new(rt).extend());
                            if cut {
                                r.on_hover_text(
                                    "A long line, cut here: right-click to copy it whole",
                                )
                                .context_menu(|ui| {
                                    if ui.button("Copy the whole line").clicked() {
                                        ui.ctx().copy_text(t.clone());
                                        ui.close();
                                    }
                                });
                            }
                        }
                    });
            });
        ui.horizontal(|ui| {
            ui.label(RichText::new("$").monospace());
            let r = ui.add(
                egui::TextEdit::singleline(&mut self.input)
                    .font(egui::TextStyle::Monospace)
                    .hint_text("a command, run on the phone as the shell user")
                    .desired_width(ui.available_width() - 150.0),
            );
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                self.run(jobs, key, dev);
                r.request_focus();
            }
            if r.has_focus() {
                let (up, down) =
                    ui.input(|i| (i.key_pressed(Key::ArrowUp), i.key_pressed(Key::ArrowDown)));
                if up && !self.history.is_empty() {
                    let p = self
                        .hist_pos
                        .map_or(self.history.len() - 1, |p| p.saturating_sub(1));
                    self.hist_pos = Some(p);
                    self.input = self.history[p].clone();
                }
                if down && let Some(p) = self.hist_pos {
                    if p + 1 < self.history.len() {
                        self.hist_pos = Some(p + 1);
                        self.input = self.history[p + 1].clone();
                    } else {
                        self.hist_pos = None;
                        self.input.clear();
                    }
                }
            }
            if self.running.is_some() {
                if ui.button("Cancel").clicked() {
                    self.stop();
                }
                ui.spinner();
            } else if ui.button("Run").clicked() {
                self.run(jobs, key, dev);
            }
            if ui.button("Clear").clicked() {
                self.lines.clear();
            }
        });
    }
}
