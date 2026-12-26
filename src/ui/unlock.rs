//! Wake, Unlock… and Lock for the phone's screen - in the live view's
//! toolbar and on the Device info tab - and the unlock dialog: a PIN or
//! password typed, or a pattern drawn on a 3×3 grid (crate::unlock does
//! the work on workers). The secret lives in the dialog's field only until
//! it is sent: then it is moved into the one attempt and the field and its
//! undo history are wiped. Never logged, never saved, no "remember".

use std::time::Instant;

use buddy_device::Device;
use egui::{RichText, Sense, Ui, vec2};

use super::{delayed_spinner, error_label};
use crate::jobs::{DeviceKey, Jobs};
use crate::secret::{Secret, wipe, wipe_bytes};
use crate::unlock::{self, Given, Keyguard, LockKind, MAX_TRIES, UnlockEvent};

/// The dialog's text field (its egui state is removed with the secret).
const FIELD: &str = "unlock-secret";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// A PIN or a password, typed.
    Text,
    Pattern,
}

pub struct Dialog {
    pub mode: Mode,
    pub kind: LockKind,
    text: String,
    pattern: Vec<u8>,
    /// The attempt is on its way.
    pub waiting: bool,
    pub error: Option<String>,
    /// The user agreed to send it over a connection that is not encrypted.
    pub plain_ok: bool,
}

impl Dialog {
    fn new(kind: LockKind) -> Dialog {
        Dialog {
            mode: if kind == LockKind::Pattern {
                Mode::Pattern
            } else {
                Mode::Text
            },
            kind,
            // (room for the longest a field takes: typing never moves the
            // text to a new buffer, leaving the old one unwiped)
            text: String::with_capacity(MAX_TEXT * 4),
            pattern: Vec::with_capacity(9),
            waiting: false,
            error: None,
            plain_ok: false,
        }
    }

    /// The tests: what a user types or draws (never read back).
    pub fn set_text(&mut self, t: &str) {
        wipe(&mut self.text);
        self.text.push_str(t);
    }

    pub fn set_pattern(&mut self, dots: &[u8]) {
        wipe_bytes(&mut self.pattern);
        self.pattern.extend_from_slice(dots);
    }

    /// Whether something is entered (the field is not read out otherwise).
    pub fn has_input(&self) -> bool {
        match self.mode {
            Mode::Text => !self.text.is_empty(),
            Mode::Pattern => !self.pattern.is_empty(),
        }
    }
}

/// The longest PIN or password the field takes (the phone's own limit is
/// lower; [`unlock::typable`] checks it).
const MAX_TEXT: usize = 64;

impl Drop for Dialog {
    fn drop(&mut self) {
        wipe(&mut self.text);
        wipe_bytes(&mut self.pattern);
    }
}

impl std::fmt::Debug for Dialog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Dialog({:?}, {:?}, <hidden>, waiting {})",
            self.mode, self.kind, self.waiting
        )
    }
}

#[derive(Default, Debug)]
pub struct UnlockPane {
    pub busy_since: Option<Instant>,
    pub keyguard: Option<Keyguard>,
    pub dialog: Option<Dialog>,
    pub note: Option<(String, bool)>,
    /// The dialog's text field was shown: its egui state (the undo
    /// history) is removed once the dialog is gone, however it went.
    field_shown: bool,
    /// Privacy mode is on: the pattern grid shows no line and no taken dot
    /// (a shared screen would show the pattern; review 0.2.0 privacy I3).
    /// Set by the caller every frame from the program's privacy mode.
    pub privacy: bool,
    /// The phone's connection is not encrypted (plaintext `ip:port`). Set every frame by the caller; a PIN or password is
    /// sent over it only after the user agreed here (review wifi F5).
    pub plaintext: bool,
}

impl UnlockPane {
    /// `failed`: the wrong attempts on this phone (its serial), this run.
    pub fn event(&mut self, ev: UnlockEvent, failed: &mut u8) {
        match ev {
            UnlockEvent::Inspected(Ok(k)) => {
                self.keyguard = Some(k);
                if !k.showing {
                    self.busy_since = None;
                    *failed = 0;
                    self.note = Some(("The phone is not locked.".into(), false));
                } else if k.secure {
                    self.busy_since = None;
                    self.note = None;
                    self.dialog = Some(Dialog::new(k.kind));
                } else {
                    // (a swipe lock: the worker dismisses it; Done follows)
                    self.note = Some((
                        "No secret needed: dismissing the lock screen…".into(),
                        false,
                    ));
                }
            }
            UnlockEvent::Inspected(Err(e)) => {
                self.busy_since = None;
                self.note = Some((format!("Unlock: {e}"), true));
            }
            UnlockEvent::Done(what, r) => {
                self.busy_since = None;
                self.note = Some(match r {
                    Ok(t) => (format!("{what}: {t}"), false),
                    Err(e) => (format!("{what}: {e}"), true),
                });
            }
            UnlockEvent::Attempt(r) => {
                self.busy_since = None;
                match r {
                    Ok(true) => {
                        *failed = 0;
                        self.dialog = None;
                        self.note = Some(("Unlocked.".into(), false));
                    }
                    Ok(false) => {
                        *failed = failed.saturating_add(1);
                        if let Some(d) = &mut self.dialog {
                            d.waiting = false;
                            d.error = Some(format!(
                                "Not accepted: the phone is still locked ({} of {MAX_TRIES} wrong tries).",
                                *failed
                            ));
                        }
                    }
                    Err(e) => {
                        if let Some(d) = &mut self.dialog {
                            d.waiting = false;
                            d.error = Some(e);
                        } else {
                            self.note = Some((format!("Unlock: {e}"), true));
                        }
                    }
                }
            }
        }
    }

    /// Wake, Unlock…, Lock - one row.
    pub fn buttons(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        ui.horizontal_wrapped(|ui| {
            ui.label("Phone screen:");
            let free = self.busy_since.is_none() && self.dialog.is_none();
            if ui
                .add_enabled(free, egui::Button::new("Wake"))
                .on_hover_text("Turns the screen on (KEYCODE_WAKEUP over ADB)")
                .clicked()
            {
                self.busy_since = Some(Instant::now());
                self.note = None;
                unlock::wake_up(jobs, key.clone(), dev.clone());
            }
            if ui
                .add_enabled(free, egui::Button::new("Unlock…"))
                .on_hover_text(
                    "Wakes the phone and reads its lock screen: a swipe lock goes at once; for a PIN, password or pattern you are asked. Through adb shell input - USB debugging, whatever the companion's switches say.",
                )
                .clicked()
            {
                self.busy_since = Some(Instant::now());
                self.note = None;
                unlock::inspect(jobs, key.clone(), dev.clone());
            }
            if ui
                .add_enabled(free, egui::Button::new("Lock"))
                .on_hover_text("Turns the screen off and locks (KEYCODE_SLEEP; the power key only if the screen stays on)")
                .clicked()
            {
                self.busy_since = Some(Instant::now());
                self.note = None;
                unlock::lock(jobs, key.clone(), dev.clone());
            }
            delayed_spinner(ui, self.busy_since);
            if let Some((t, err)) = &self.note {
                if *err {
                    error_label(ui, t);
                } else {
                    ui.label(RichText::new(t).weak());
                }
            }
        });
    }

    /// The dialog, while it is open.
    pub fn dialog(
        &mut self,
        ctx: &egui::Context,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        failed: u8,
    ) {
        let Some(d) = &mut self.dialog else {
            if self.field_shown {
                self.field_shown = false;
                forget_field(ctx);
            }
            return;
        };
        self.field_shown = true;
        let plaintext = self.plaintext;
        let mut close = false;
        let mut send = false;
        let pal = crate::theme::palette(ctx);
        let stopped = failed >= MAX_TRIES;
        egui::Modal::new(egui::Id::unique("unlock")).show(ctx, |ui| {
            ui.set_max_width(440.0);
            ui.heading("Unlock the phone");
            egui::Frame::new()
                .fill(pal.cool_soft)
                .inner_margin(egui::Margin::symmetric(6, 4))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(
                            "This types into the phone's lock screen over ADB (adb shell input): it needs USB debugging, works whatever the companion's switches say, and is a strong capability. What you enter is sent once and then wiped - never saved or logged.",
                        )
                        .color(pal.ink),
                    );
                });
            ui.add_space(4.0);
            match d.kind {
                LockKind::Unknown => {
                    ui.label("The kind of lock could not be read: choose it.");
                }
                k => {
                    ui.label(format!("The phone's lock: {}.", k.label()));
                }
            }
            ui.horizontal(|ui| {
                ui.selectable_value(&mut d.mode, Mode::Text, "PIN or password");
                ui.selectable_value(&mut d.mode, Mode::Pattern, "Pattern");
            });
            match d.mode {
                Mode::Text => {
                    let r = ui.add(
                        egui::TextEdit::singleline(&mut d.text)
                            .id(egui::Id::unique(FIELD))
                            .char_limit(MAX_TEXT)
                            .password(true)
                            .desired_width(260.0)
                            .hint_text("PIN or password"),
                    );
                    if !d.waiting && ui.memory(|m| m.focused().is_none()) {
                        r.request_focus();
                    }
                    if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        send = true;
                    }
                    ui.label(
                        RichText::new("Plain ASCII only (letters, digits, symbols): other characters can't be typed over ADB.")
                            .weak()
                            .small(),
                    );
                }
                Mode::Pattern => {
                    pattern_grid(ui, &mut d.pattern, !d.waiting, self.privacy);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("{} dots", d.pattern.len())).weak(),
                        );
                        if ui.small_button("Clear").clicked() {
                            wipe_bytes(&mut d.pattern);
                        }
                    });
                    ui.label(
                        RichText::new("Drawn on the phone as one gesture (Android 10 or later), where its pattern view is - read from the phone, never guessed.")
                            .weak()
                            .small(),
                    );
                }
            }
            ui.label(
                RichText::new("Fingerprint and face unlock can't be given from a computer.")
                    .weak()
                    .small(),
            );
            if plaintext {
                ui.label(
                    RichText::new(
                        "This phone's connection is not encrypted (adb tcpip, or an address nothing shows to be wireless debugging). Anyone on this network can read what is sent now - your PIN, password or pattern - or take over the connection.",
                    )
                    .color(pal.bad),
                );
                ui.checkbox(&mut d.plain_ok, "Send it anyway");
            }
            if let Some(e) = &d.error {
                error_label(ui, e);
            }
            if stopped {
                error_label(
                    ui,
                    &format!(
                        "Stopped after {MAX_TRIES} wrong tries: Android locks the phone out for a while after repeated wrong tries, and some phones are wiped after a set number. Unlock it on the phone itself."
                    ),
                );
            } else if failed > 0 {
                ui.label(
                    RichText::new(format!(
                        "Wrong tries: {failed} of {MAX_TRIES}. Android counts them too (lockout, and on some phones a wipe after a set number)."
                    ))
                    .color(pal.warn),
                );
            }
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    close = true;
                }
                let ok = !stopped
                    && !d.waiting
                    && d.has_input()
                    && (!plaintext || d.plain_ok);
                if ui.add_enabled(ok, egui::Button::new("Unlock")).clicked() {
                    send = true;
                }
                if d.waiting {
                    ui.spinner();
                }
            });
        });
        if send && !stopped && !d.waiting && d.has_input() && (!plaintext || d.plain_ok) {
            let given = match d.mode {
                Mode::Text => match unlock::typable(&d.text) {
                    Ok(()) => Some(Given::Text(Secret::new(std::mem::take(&mut d.text)))),
                    Err(e) => {
                        d.error = Some(e.to_owned());
                        None
                    }
                },
                Mode::Pattern => {
                    if unlock::valid_pattern(&d.pattern) {
                        let digits: String =
                            d.pattern.iter().map(|b| char::from(b'0' + b)).collect();
                        wipe_bytes(&mut d.pattern);
                        Some(Given::Pattern(Secret::new(digits)))
                    } else {
                        d.error = Some("A pattern joins at least four dots.".into());
                        None
                    }
                }
            };
            forget_field(ctx);
            if let Some(g) = given {
                d.waiting = true;
                d.error = None;
                self.busy_since = Some(Instant::now());
                unlock::attempt(jobs, key.clone(), dev.clone(), g);
            }
        }
        if close {
            // (wiped here, not left to whenever the dialog is dropped)
            if let Some(mut d) = self.dialog.take() {
                wipe(&mut d.text);
                wipe_bytes(&mut d.pattern);
            }
            forget_field(ctx);
        }
    }

    /// The tests: the dialog's Unlock as its button would (one attempt).
    pub fn submit(
        &mut self,
        ctx: &egui::Context,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        failed: u8,
    ) {
        let Some(d) = &mut self.dialog else { return };
        if failed >= MAX_TRIES || d.waiting || !d.has_input() || (self.plaintext && !d.plain_ok) {
            return;
        }
        let given = match d.mode {
            Mode::Text => {
                if unlock::typable(&d.text).is_err() {
                    return;
                }
                Given::Text(Secret::new(std::mem::take(&mut d.text)))
            }
            Mode::Pattern => {
                let digits: String = d.pattern.iter().map(|b| char::from(b'0' + b)).collect();
                wipe_bytes(&mut d.pattern);
                Given::Pattern(Secret::new(digits))
            }
        };
        forget_field(ctx);
        d.waiting = true;
        d.error = None;
        self.busy_since = Some(Instant::now());
        unlock::attempt(jobs, key.clone(), dev.clone(), given);
    }
}

/// The text field's egui state (its undo history holds what was typed)
/// removed.
fn forget_field(ctx: &egui::Context) {
    ctx.data_mut(|d| d.remove::<egui::text_edit::TextEditState>(egui::Id::unique(FIELD)));
}

/// The 3×3 grid a pattern is drawn on: a drag over the dots; a line over a
/// dot between two takes it too (as Android does).
/// In privacy mode (`hide`) nothing drawn is shown: only the dots' count
/// under it says a pattern is there.
fn pattern_grid(ui: &mut Ui, dots: &mut Vec<u8>, enabled: bool, hide: bool) {
    let pal = crate::theme::palette(ui.ctx());
    let side = 180.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(side, side), Sense::drag());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Canvas, enabled, "Pattern grid"));
    let cell = side / 3.0;
    let centre = |d: u8| {
        let (r, c) = (f32::from((d - 1) / 3), f32::from((d - 1) % 3));
        rect.min + vec2((c + 0.5) * cell, (r + 0.5) * cell)
    };
    if enabled {
        if resp.drag_started() {
            wipe_bytes(dots);
        }
        if (resp.dragged() || resp.drag_started())
            && let Some(p) = resp.interact_pointer_pos()
        {
            for d in 1..=9u8 {
                if !dots.contains(&d) && centre(d).distance(p) < cell * 0.3 {
                    if let Some(&last) = dots.last()
                        && let Some(m) = unlock::between(last, d)
                        && !dots.contains(&m)
                    {
                        dots.push(m);
                    }
                    dots.push(d);
                }
            }
        }
    }
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, pal.raised);
    let shown: &[u8] = if hide { &[] } else { dots };
    for w in shown.windows(2) {
        painter.line_segment(
            [centre(w[0]), centre(w[1])],
            egui::Stroke::new(4.0, pal.accent),
        );
    }
    for d in 1..=9u8 {
        let on = shown.contains(&d);
        painter.circle_filled(
            centre(d),
            if on { 10.0 } else { 6.0 },
            if on { pal.accent } else { pal.muted },
        );
    }
}
