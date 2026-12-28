//! Logcat: follows the phone's log into a ring of 200,000 lines. New lines
//! are taken in with a time budget per frame; a filter change is debounced
//! and run over the whole ring on a worker; only the visible rows are laid
//! out.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use buddy_adb::Cancel;
use buddy_device::Device;
use buddy_device::logcat::{Level, LogEntry};
use crossbeam_channel::Receiver;
use egui::{RichText, Ui};

use super::error_label;
use crate::jobs::{DeviceKey, Jobs};
use crate::logfilter::Filter;
use crate::ops;

pub const RING: usize = 200_000;
pub const DEBOUNCE: Duration = Duration::from_millis(200);
/// Characters of a line laid out in the list (the rest in the detail).
pub const SHOWN: usize = 300;

pub struct LogcatPane {
    running: Option<Cancel>,
    rx: Option<Receiver<Vec<LogEntry>>>,
    pub entries: VecDeque<Arc<LogEntry>>,
    first_seq: u64,
    next_seq: u64,
    /// The seqs that pass the filter, ascending.
    pub filtered: Vec<u64>,
    filter: Filter,
    generation: u64,
    filtering: bool,
    changed_at: Option<Instant>,
    level: Level,
    tag: String,
    text: String,
    regex: bool,
    filter_error: Option<String>,
    ended: Option<String>,
    detail: Option<u64>,
    /// Ctrl+F: the Find field takes the focus (DESIGN.md 4.2).
    pub focus_find: bool,
}

impl Default for LogcatPane {
    fn default() -> Self {
        LogcatPane {
            running: None,
            rx: None,
            entries: VecDeque::new(),
            first_seq: 0,
            next_seq: 0,
            filtered: Vec::new(),
            filter: Filter::default(),
            generation: 0,
            filtering: false,
            changed_at: None,
            level: Level::Verbose,
            tag: String::new(),
            text: String::new(),
            regex: false,
            filter_error: None,
            ended: None,
            detail: None,
            focus_find: false,
        }
    }
}

impl LogcatPane {
    /// The filter of a phone that came back (chaos BUG-10); the log is
    /// read anew.
    pub fn carry_view(&mut self, old: &LogcatPane) {
        self.level = old.level;
        self.tag = old.tag.clone();
        self.text = old.text.clone();
        self.regex = old.regex;
        self.filter = old.filter.clone();
    }

    pub fn start(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        if self.running.is_some() {
            return;
        }
        let cancel = Cancel::new();
        let (tx, rx) = crossbeam_channel::bounded(16);
        self.running = Some(cancel.clone());
        self.rx = Some(rx);
        self.ended = None;
        ops::logcat(jobs, key.clone(), dev.clone(), cancel, tx);
    }

    pub fn stop(&mut self) {
        if let Some(c) = self.running.take() {
            c.cancel();
        }
    }

    pub fn ended(&mut self, error: Option<String>) {
        self.running = None;
        self.ended = Some(error.unwrap_or_else(|| "stopped".into()));
    }

    /// Whether a debounced filter is waiting for its time.
    pub fn waiting(&self) -> bool {
        self.changed_at.is_some()
    }

    fn entry(&self, seq: u64) -> Option<&Arc<LogEntry>> {
        seq.checked_sub(self.first_seq)
            .and_then(|i| self.entries.get(i as usize))
    }

    /// Takes in new lines until `until`; true when more are waiting.
    pub fn ingest(&mut self, until: Instant) -> bool {
        let Some(rx) = &self.rx else { return false };
        let rx = rx.clone();
        while Instant::now() < until {
            let Ok(batch) = rx.try_recv() else {
                return false;
            };
            for e in batch {
                let seq = self.next_seq;
                self.next_seq += 1;
                let e = Arc::new(e);
                if !self.filtering && self.filter.matches(&e) {
                    self.filtered.push(seq);
                }
                self.entries.push_back(e);
            }
            if self.entries.len() > RING {
                let drop = self.entries.len() - RING;
                self.entries.drain(..drop);
                self.first_seq += drop as u64;
                let cut = self.filtered.partition_point(|&s| s < self.first_seq);
                self.filtered.drain(..cut);
            }
        }
        !rx.is_empty()
    }

    /// The debounced filter, started on a worker when its time has come.
    pub fn tick(&mut self, jobs: &Jobs, key: &DeviceKey) {
        let Some(at) = self.changed_at else { return };
        if at.elapsed() < DEBOUNCE {
            return;
        }
        self.changed_at = None;
        match Filter::new(self.level, &self.tag, &self.text, self.regex) {
            Err(e) => self.filter_error = Some(e),
            Ok(f) => {
                self.filter_error = None;
                self.filter = f;
                self.generation += 1;
                if self.filter.is_all() {
                    self.filtering = false;
                    self.filtered = (self.first_seq..self.next_seq).collect();
                } else {
                    self.filtering = true;
                    let snapshot: Vec<(u64, Arc<LogEntry>)> = self
                        .entries
                        .iter()
                        .enumerate()
                        .map(|(i, e)| (self.first_seq + i as u64, e.clone()))
                        .collect();
                    ops::log_filter(
                        jobs,
                        key.clone(),
                        self.generation,
                        snapshot,
                        self.filter.clone(),
                    );
                }
            }
        }
    }

    /// A worker's filter result; the lines that came since are filtered here.
    pub fn filtered(&mut self, generation: u64, upto: u64, seqs: Vec<u64>) {
        if generation != self.generation {
            return;
        }
        self.filtering = false;
        let first = self.first_seq;
        self.filtered = seqs.into_iter().filter(|&s| s >= first).collect();
        let from = if self.next_seq == 0 { 0 } else { upto + 1 };
        let mut add = Vec::new();
        for seq in from.max(self.first_seq)..self.next_seq {
            if let Some(e) = self.entry(seq)
                && self.filter.matches(e)
            {
                add.push(seq);
            }
        }
        if self.entries.is_empty() {
            self.filtered.clear();
        }
        self.filtered.extend(add);
    }

    pub fn ui(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device, _pc: &Path) {
        ui.horizontal_wrapped(|ui| {
            if self.running.is_some() {
                if ui.button("⏸ Stop").clicked() {
                    self.stop();
                }
            } else if ui.button("▶ Follow").clicked() {
                self.start(jobs, key, dev);
            }
            if ui.button("Clear").clicked() {
                self.entries.clear();
                self.filtered.clear();
                self.first_seq = self.next_seq;
            }
            ui.separator();
            let mut changed = false;
            let level = ui.label("Level:");
            egui::ComboBox::from_id_salt("level")
                .selected_text(format!("{:?} and up", self.level))
                .show_ui(ui, |ui| {
                    for l in Level::ALL {
                        changed |= ui
                            .selectable_value(&mut self.level, l, format!("{l:?}"))
                            .changed();
                    }
                })
                .response
                .labelled_by(level.id);
            let tag = ui.label("Tag:");
            changed |= ui
                .add(egui::TextEdit::singleline(&mut self.tag).desired_width(100.0))
                .labelled_by(tag.id)
                .changed();
            let find = ui.label("Find:");
            let r = ui
                .add(egui::TextEdit::singleline(&mut self.text).desired_width(180.0))
                .labelled_by(find.id);
            if std::mem::take(&mut self.focus_find) {
                r.request_focus();
            }
            changed |= r.changed();
            changed |= ui.checkbox(&mut self.regex, "regex").changed();
            if changed {
                self.changed_at = Some(Instant::now());
            }
            if self.filtering || self.changed_at.is_some() {
                ui.spinner();
            }
        });
        if let Some(e) = &self.filter_error {
            error_label(ui, &format!("Not a filter: {e}"));
        }
        if let Some(e) = &self.ended
            && self.running.is_none()
        {
            ui.label(RichText::new(format!("Log: {e}")).weak());
        }
        ui.label(
            RichText::new(format!(
                "{} lines shown of {} kept",
                self.filtered.len(),
                self.entries.len()
            ))
            .weak(),
        );
        let detail_h = if self.detail.is_some() { 80.0 } else { 0.0 };
        let row_h = ui.text_style_height(&egui::TextStyle::Monospace) + 2.0;
        // (only what fits the row is laid out: the rest is in the detail)
        let font = egui::TextStyle::Monospace.resolve(ui.style());
        let char_w = ui.ctx().fonts_mut(|f| f.glyph_width(&font, 'M')).max(1.0);
        let fit = ((ui.available_width() / char_w) as usize + 1).clamp(20, SHOWN);
        let mut click = None;
        let pal = crate::theme::palette(ui.ctx());
        egui::ScrollArea::both()
            .id_salt("logcat")
            .max_height((ui.available_height() - detail_h).max(80.0))
            .stick_to_bottom(true)
            .auto_shrink([false, false])
            .show_rows(ui, row_h, self.filtered.len(), |ui, range| {
                for &seq in &self.filtered[range] {
                    let Some(e) = self.entry(seq) else { continue };
                    let mut line = format!(
                        "{} {:>5} {} {}: ",
                        clock(e.sec),
                        e.pid,
                        e.level.letter(),
                        e.tag
                    );
                    let room = fit.saturating_sub(line.chars().count());
                    line.extend(e.msg.chars().take(room));
                    let r = ui.add(
                        egui::Label::new(
                            RichText::new(line).monospace().color(color(&pal, e.level)),
                        )
                        .truncate()
                        .sense(egui::Sense::click()),
                    );
                    if r.clicked() {
                        click = Some(seq);
                    }
                }
            });
        if let Some(c) = click {
            self.detail = Some(c);
        }
        if let Some(seq) = self.detail {
            ui.separator();
            match self.entry(seq) {
                Some(e) => {
                    let mut text = format!(
                        "{} pid {} tid {} {} {}\n{}",
                        clock(e.sec),
                        e.pid,
                        e.tid,
                        e.level.letter(),
                        e.tag,
                        e.msg
                    );
                    egui::ScrollArea::vertical()
                        .id_salt("detail")
                        .max_height(60.0)
                        .show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::multiline(&mut text)
                                    .font(egui::TextStyle::Monospace)
                                    .desired_width(f32::INFINITY),
                            );
                        });
                }
                None => self.detail = None,
            }
        }
    }
}

/// HH:MM:SS (UTC) of a time in seconds.
pub fn clock(sec: u32) -> String {
    let s = sec % 86_400;
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

fn color(p: &crate::theme::Palette, l: Level) -> crate::theme::Colour {
    match l {
        Level::Verbose => p.muted,
        Level::Debug => p.cool,
        Level::Info => p.ok,
        Level::Warn => p.warn,
        Level::Error | Level::Fatal => p.bad,
    }
}
