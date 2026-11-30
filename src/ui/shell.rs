//! The shell: one command at a time, each on a stream of its own (output
//! and errors apart, the exit status, Cancel ends the stream).

use std::collections::VecDeque;

use buddy_adb::Cancel;
use buddy_device::Device;
use egui::{Color32, Key, RichText, Ui};

use crate::jobs::{DeviceKey, Jobs};
use crate::ops;

/// Lines kept.
pub const MAX_LINES: usize = 20_000;

#[derive(Default)]
pub struct ShellPane {
    input: String,
    history: Vec<String>,
    hist_pos: Option<usize>,
    /// (text, is stderr, is the command line)
    pub lines: VecDeque<(String, bool, bool)>,
    /// The last line is still being written to.
    open_line: bool,
    run: u64,
    running: Option<Cancel>,
}

impl ShellPane {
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
                if l.0.len() < 8000 {
                    l.0.push_str(part);
                }
            } else if !(is_last && part.is_empty()) {
                self.lines.push_back(((*part).to_owned(), stderr, false));
            }
        }
        self.open_line = parts.last().is_some_and(|p| !p.is_empty());
        while self.lines.len() > MAX_LINES {
            self.lines.pop_front();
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
            Ok(-1) => "(ended without a status)".to_owned(),
            Ok(s) => format!("(exit status {s})"),
            Err(e) => format!("({e})"),
        };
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
        self.lines.push_back((format!("$ {cmd}"), false, true));
        self.open_line = false;
        let cancel = Cancel::new();
        self.running = Some(cancel.clone());
        ops::shell_run(jobs, key.clone(), dev.clone(), self.run, cmd, cancel);
    }

    pub fn ui(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        let input_h = 36.0;
        let row_h = ui.text_style_height(&egui::TextStyle::Monospace) + 2.0;
        egui::ScrollArea::both()
            .id_salt("shell")
            .max_height((ui.available_height() - input_h).max(80.0))
            .stick_to_bottom(true)
            .auto_shrink([false, false])
            .show_rows(ui, row_h, self.lines.len(), |ui, range| {
                for i in range {
                    let (t, err, cmd) = &self.lines[i];
                    let mut rt = RichText::new(t).monospace();
                    if *err {
                        rt = rt.color(Color32::from_rgb(0xe0, 0x70, 0x50));
                    } else if *cmd {
                        rt = rt.strong();
                    }
                    ui.add(egui::Label::new(rt).extend());
                }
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
