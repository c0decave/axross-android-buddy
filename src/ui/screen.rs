//! The Screen tab: the phone's screen live, and control of it. Pictures
//! come from crate::link (decoded there); here only the newest is put into
//! the texture, once per frame. Flash safety: the last picture stays until
//! a new one has decoded - across reconnects, rotations and restarts - and
//! states are a small label over it, never a blank or a colour change of
//! the view.

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use buddy_device::Device;
use egui::{Pos2, Rect, RichText, Sense, Ui, Vec2};

use super::error_label;
use crate::jobs::{DeviceKey, Jobs, Pane};
use crate::link::{self, Cmd2, LinkEvent, LinkHandle, LinkInfo, LinkOptions, LinkState};
use crate::ops;

/// A press held this long without moving is a long press.
pub const LONG_PRESS_MS: u128 = 500;
/// Movement (in fractions of the picture) under which a press is a tap.
pub const TAP_SLOP: f32 = 0.015;

struct Press {
    since: Instant,
    points: Vec<(f32, f32)>,
}

pub struct ScreenPane {
    pub link: Option<LinkHandle>,
    texture: Option<egui::TextureHandle>,
    /// The picture shown: its sequence number (only ever grows).
    pub shown_seq: u64,
    pub frames_shown: u64,
    pub size: [u32; 2],
    last_jpeg: Option<Arc<Vec<u8>>>,
    pub state: LinkState,
    pub detail: String,
    pub info: Option<LinkInfo>,
    pub use_companion: bool,
    /// The tests' fakes only (BUDDY_COMPANION_UNPINNED): any build.
    pub allow_unpinned: bool,
    /// A development build the user accepted for this phone (this run).
    pub accept: Option<[u8; 32]>,
    /// The installed companion's SHA-256 when it is not a release.
    pub untrusted: Option<String>,
    /// Taps and keys go through ADB by the user's choice (review 2, N-M1).
    pub adb_control: bool,
    press: Option<Press>,
    /// The wheel's movement not sent yet.
    scroll_acc: f32,
    /// Where the picture was drawn (for the tests' clicks).
    pub view_rect: Option<Rect>,
    clip_text: String,
    pub recording: Option<String>,
    pub phone_recording: bool,
    pub notice: Option<(String, bool)>,
}

impl Default for ScreenPane {
    fn default() -> Self {
        ScreenPane {
            link: None,
            texture: None,
            shown_seq: 0,
            frames_shown: 0,
            size: [0, 0],
            last_jpeg: None,
            state: LinkState::Stopped,
            detail: String::new(),
            info: None,
            use_companion: true,
            allow_unpinned: buddy_companion::setup::test_unpinned(),
            accept: None,
            untrusted: None,
            adb_control: false,
            press: None,
            scroll_acc: 0.0,
            view_rect: None,
            clip_text: String::new(),
            recording: None,
            phone_recording: false,
            notice: None,
        }
    }
}

impl ScreenPane {
    pub fn has_picture(&self) -> bool {
        self.texture.is_some()
    }

    pub fn start(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        self.start_with(jobs, key, dev, LinkOptions::default());
    }

    pub fn start_with(
        &mut self,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        mut opts: LinkOptions,
    ) {
        if self.link.is_some() {
            return;
        }
        opts.use_companion = self.use_companion;
        opts.trust.allow_unpinned |= self.allow_unpinned;
        opts.trust.accept = self.accept;
        self.state = LinkState::Starting;
        self.link = Some(link::start(jobs, key.clone(), dev.clone(), opts));
    }

    pub fn stop(&mut self) {
        if let Some(l) = self.link.take() {
            l.stop();
        }
        self.adb_control = false;
        self.state = LinkState::Stopped;
    }

    pub fn event(&mut self, ev: LinkEvent) {
        match ev {
            LinkEvent::State(s, d) => {
                self.state = s;
                self.detail = d;
            }
            LinkEvent::Info(i) => self.info = Some(i),
            LinkEvent::Done(what, r) => {
                self.notice = Some(match r {
                    Ok(t) => (format!("{what}: {t}"), false),
                    Err(e) => (format!("{what}: {e}"), true),
                })
            }
            LinkEvent::Recording(r) => self.recording = r,
            LinkEvent::PhoneRecording(on) => self.phone_recording = on,
            LinkEvent::Untrusted(d) => self.untrusted = Some(d),
            LinkEvent::AdbControl(on) => self.adb_control = on,
        }
    }

    pub fn send(&self, c: Cmd2) {
        if let Some(l) = &self.link {
            l.send(c);
        }
    }

    /// The newest picture into the texture (the upload only: decoded on
    /// the worker). The old one stays until then.
    fn take_frame(&mut self, ctx: &egui::Context) {
        let Some(l) = &self.link else { return };
        let mut newest = None;
        while let Ok(f) = l.frames.try_recv() {
            newest = Some(f);
        }
        let Some(f) = newest else { return };
        if f.seq <= self.shown_seq {
            return;
        }
        // (the shared picture as it is: never copied here, also while a
        // recording holds it too)
        let image = f.image;
        if !crate::texture::fits(ctx, &image) {
            // (a picture the GPU can't take: skipped, never a panic)
            return;
        }
        match &mut self.texture {
            Some(t) => t.set(image, egui::TextureOptions::LINEAR),
            None => {
                self.texture =
                    Some(ctx.load_texture("live-view", image, egui::TextureOptions::LINEAR))
            }
        }
        self.shown_seq = f.seq;
        self.frames_shown += 1;
        self.size = f.size;
        if f.jpeg.is_some() {
            self.last_jpeg = f.jpeg;
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device, pc: &Path) {
        self.take_frame(ui.ctx());
        if self.link.is_some() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(33));
        }
        self.toolbar(ui, jobs, key, dev, pc);
        if let Some((t, err)) = &self.notice {
            if *err {
                error_label(ui, t);
            } else {
                ui.label(RichText::new(t).weak());
            }
        }
        self.hints(ui, jobs, key, dev);
        self.view(ui);
    }

    fn toolbar(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device, pc: &Path) {
        ui.horizontal_wrapped(|ui| {
            if self.link.is_none() {
                if ui.button("▶ Show the screen").clicked() {
                    self.start(jobs, key, dev);
                }
                ui.checkbox(&mut self.use_companion, "through the companion")
                    .on_hover_text("Off: screenshots over ADB only (slow, no companion needed)");
            } else if ui.button("⏹ Stop").clicked() {
                self.stop();
            }
            ui.separator();
            for (label, action) in [
                ("◀ Back", "back"),
                ("⌂ Home", "home"),
                ("▣ Apps", "recents"),
                ("☰ Notifications", "notifications"),
            ] {
                if ui.small_button(label).clicked() {
                    self.send(Cmd2::Global(action));
                }
            }
            for (label, code) in [("Power", 26u32), ("Vol −", 25), ("Vol +", 24)] {
                if ui.small_button(label).clicked() {
                    self.send(Cmd2::Key(code));
                }
            }
            ui.separator();
            if ui
                .add_enabled(self.has_picture(), egui::Button::new("Save picture"))
                .on_hover_text(format!("Into {}", pc.display()))
                .clicked()
            {
                if let Some(j) = &self.last_jpeg {
                    ops::save_new_for(
                        jobs,
                        key.clone(),
                        Pane::Screen,
                        pc.to_path_buf(),
                        format!("screen-{}", key.serial),
                        "jpg",
                        j.as_ref().clone(),
                    );
                } else {
                    ops::screenshot_to(jobs, key.clone(), dev.clone(), pc.to_path_buf());
                }
            }
            match &self.recording {
                None => {
                    if ui
                        .add_enabled(self.link.is_some(), egui::Button::new("⏺ Record view"))
                        .on_hover_text(format!("An MJPEG AVI into {}", pc.display()))
                        .clicked()
                    {
                        self.send(Cmd2::StartRecording(
                            pc.to_path_buf(),
                            format!("screen-{}", key.serial),
                        ));
                    }
                }
                Some(path) => {
                    if ui
                        .button(
                            RichText::new("⏹ Stop recording")
                                .color(crate::theme::palette(ui.ctx()).danger),
                        )
                        .on_hover_text(path)
                        .clicked()
                    {
                        self.send(Cmd2::StopRecording);
                    }
                }
            }
            let label = if self.phone_recording {
                "⏹ Stop phone recording"
            } else {
                "Record on the phone"
            };
            if ui
                .add_enabled(self.link.is_some(), egui::Button::new(label))
                .on_hover_text(
                    "screenrecord on the phone (at most 3 minutes, H.264 MP4), then copied here",
                )
                .clicked()
            {
                self.send(Cmd2::PhoneRecording(
                    !self.phone_recording,
                    pc.to_path_buf(),
                ));
            }
        });
        ui.horizontal(|ui| {
            ui.label("Text:");
            ui.add(
                egui::TextEdit::singleline(&mut self.clip_text)
                    .desired_width(260.0)
                    .hint_text("to the phone"),
            );
            let some = !self.clip_text.is_empty() && self.link.is_some();
            if ui.add_enabled(some, egui::Button::new("Type")).clicked() {
                self.send(Cmd2::Text(self.clip_text.clone()));
            }
            if ui
                .add_enabled(some, egui::Button::new("Paste"))
                .on_hover_text("Into the phone's clipboard, then pasted")
                .clicked()
            {
                self.send(Cmd2::Paste(self.clip_text.clone()));
            }
            if ui
                .add_enabled(some, egui::Button::new("To the phone's clipboard"))
                .clicked()
            {
                self.send(Cmd2::ClipboardSet(self.clip_text.clone()));
            }
        });
    }

    fn restart(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        self.stop();
        self.start(jobs, key, dev);
    }

    fn hints(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        let state = match self.state {
            LinkState::Starting => "connecting…",
            LinkState::WaitingConsent => "allow the screen capture on the phone…",
            LinkState::Streaming => "live",
            LinkState::Mirroring => "screenshots over ADB (slow)",
            LinkState::Reconnecting => "connecting again…",
            LinkState::Declined => "not allowed on the phone",
            LinkState::Stopped => "stopped",
            LinkState::Failed => "failed",
        };
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(state).strong());
            if !self.detail.is_empty() {
                ui.label(RichText::new(&self.detail).weak());
            }
        });
        if self.state == LinkState::Declined {
            // (review 1, M2: no silent fallback - the user chooses)
            ui.horizontal_wrapped(|ui| {
                if ui.button("Try again").clicked() {
                    self.restart(jobs, key, dev);
                }
                if ui
                    .button("Mirror with ADB screenshots")
                    .on_hover_text(
                        "Screenshots over ADB instead (slow), and taps with `adb shell input`: \
                         the companion's switches do not apply to ADB.",
                    )
                    .clicked()
                {
                    self.use_companion = false;
                    self.restart(jobs, key, dev);
                }
            });
        }
        if let Some(d) = self.untrusted.clone()
            && self.accept != buddy_companion::setup::digest_bytes(&d)
        {
            // (review 1, M3: one build, one phone, this run - never saved)
            ui.label(
                RichText::new(format!(
                    "The companion on this phone is not a released build. SHA-256: {d}. \
                     Accept it only if you built it yourself or know who did: whoever made it \
                     sees this phone's screen, what you type, the clipboard and the messages it \
                     handles."
                ))
                .color(crate::theme::palette(ui.ctx()).warn),
            );
            if ui
                .button("Accept this build for this phone until the program ends")
                .clicked()
            {
                self.accept = buddy_companion::setup::digest_bytes(&d);
                self.use_companion = true;
                self.restart(jobs, key, dev);
            }
        }
        if let Some(i) = &self.info
            && i.companion
        {
            let mut missing = Vec::new();
            if !i.control {
                missing.push("\"Let the computer tap, swipe and type\"");
            }
            if !i.clipboard {
                missing.push("\"Let the computer set the clipboard\"");
            }
            if !missing.is_empty() {
                ui.label(
                    RichText::new(format!(
                        "Off in the companion app on the phone: {} (what needs it is refused: taps, keys and typing too).",
                        missing.join(", ")
                    ))
                    .weak(),
                );
            }
            if !i.control {
                // (review 2, N-M1: steering the phone over ADB is the
                // user's own, said choice - never a fallback)
                ui.horizontal(|ui| {
                    let label = if self.adb_control {
                        "Stop control over ADB"
                    } else {
                        "Control over ADB…"
                    };
                    if ui
                        .button(label)
                        .on_hover_text(
                            "Taps, keys and typing through `adb shell input`: the companion's \
                             \"control\" switch on the phone does not apply to ADB.",
                        )
                        .clicked()
                    {
                        self.send(Cmd2::AdbControl(!self.adb_control));
                    }
                    if self.adb_control {
                        ui.label(
                            RichText::new(
                                "Control over ADB is on: the phone's switch is off, and you steer it anyway.",
                            )
                            .color(crate::theme::palette(ui.ctx()).warn),
                        );
                    }
                });
            }
            if i.control && !i.accessibility {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Remote control needs the companion's accessibility service, which only you can turn on on the phone.").weak());
                    if ui.small_button("Open the settings on the phone").clicked() {
                        self.send(Cmd2::OpenAccessibility);
                    }
                });
            }
        }
    }

    fn view(&mut self, ui: &mut Ui) {
        let avail = ui.available_size();
        let Some(tex) = &self.texture else {
            ui.allocate_ui(avail, |ui| {
                ui.centered_and_justified(|ui| {
                    ui.label(
                        RichText::new(if self.link.is_some() {
                            "waiting for the first picture…"
                        } else {
                            "Show the screen to see it here."
                        })
                        .weak(),
                    );
                });
            });
            self.view_rect = None;
            return;
        };
        let size = tex.size_vec2();
        let scale = (avail.x / size.x).min(avail.y / size.y).max(0.05);
        let shown = size * scale;
        let (rect, response) = ui.allocate_exact_size(shown, Sense::click_and_drag());
        ui.painter().image(
            tex.id(),
            rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            crate::theme::IMAGE_TINT,
        );
        // the live view's frame
        let pal = crate::theme::palette(ui.ctx());
        ui.painter().rect_stroke(
            rect.expand(1.0),
            0.0,
            egui::Stroke::new(1.0, pal.view_frame),
            egui::StrokeKind::Outside,
        );
        self.view_rect = Some(rect);
        // states over the last picture, small: never a blank
        if !matches!(self.state, LinkState::Streaming | LinkState::Mirroring) {
            let galley_pos = rect.left_bottom() + Vec2::new(6.0, -22.0);
            let painter = ui.painter();
            let words = match self.state {
                LinkState::Reconnecting => "connecting again…",
                LinkState::WaitingConsent => "waiting for the phone…",
                LinkState::Stopped => "stopped",
                LinkState::Declined => "not allowed on the phone",
                _ => "…",
            };
            let galley = painter.layout_no_wrap(
                words.to_owned(),
                egui::FontId::proportional(13.0),
                pal.overlay_text,
            );
            // (a plate behind the words: readable over any picture)
            painter.rect_filled(
                Rect::from_min_size(galley_pos, galley.size()).expand(3.0),
                3.0,
                pal.overlay_bg,
            );
            painter.galley(galley_pos, galley, pal.overlay_text);
        }
        self.pointer(ui, &response, rect);
        self.keys(ui, &response);
    }

    fn frac(rect: Rect, p: Pos2) -> (f32, f32) {
        (
            ((p.x - rect.min.x) / rect.width()).clamp(0.0, 1.0),
            ((p.y - rect.min.y) / rect.height()).clamp(0.0, 1.0),
        )
    }

    /// Press, move, release: a tap, a long press or a swipe.
    fn pointer(&mut self, ui: &Ui, response: &egui::Response, rect: Rect) {
        let down = response.is_pointer_button_down_on();
        let pos = ui.input(|i| i.pointer.interact_pos());
        if down {
            response.request_focus();
            if let Some(p) = pos {
                let f = Self::frac(rect, p);
                match &mut self.press {
                    None => {
                        self.press = Some(Press {
                            since: Instant::now(),
                            points: vec![f],
                        })
                    }
                    Some(pr) => {
                        let last = *pr.points.last().unwrap();
                        if (f.0 - last.0).abs() + (f.1 - last.1).abs() > 0.004
                            && pr.points.len() < 256
                        {
                            pr.points.push(f);
                        }
                    }
                }
            }
        } else if let Some(pr) = self.press.take() {
            let ms = pr.since.elapsed().as_millis();
            let first = pr.points[0];
            let last = *pr.points.last().unwrap();
            let moved = (last.0 - first.0).abs().max((last.1 - first.1).abs());
            let cmd = if moved < TAP_SLOP {
                if ms >= LONG_PRESS_MS {
                    Cmd2::LongPress(first.0, first.1, ms as u64)
                } else {
                    Cmd2::Tap(first.0, first.1)
                }
            } else {
                Cmd2::Swipe(pr.points, (ms as u64).clamp(50, 3000))
            };
            self.send(cmd);
        }
        // the wheel: a short swipe once it has moved enough
        if response.hovered() {
            self.scroll_acc += ui.input(|i| i.smooth_scroll_delta.y);
            if self.scroll_acc.abs() > 60.0
                && let Some(p) = pos
            {
                let (x, y) = Self::frac(rect, p);
                let to = (y + (self.scroll_acc / rect.height()).clamp(-0.4, 0.4)).clamp(0.0, 1.0);
                self.scroll_acc = 0.0;
                self.send(Cmd2::Swipe(vec![(x, y), (x, to)], 150));
            }
        } else {
            self.scroll_acc = 0.0;
        }
    }

    /// Typing into the view (it has the focus once clicked).
    fn keys(&mut self, ui: &Ui, response: &egui::Response) {
        if !response.has_focus() {
            return;
        }
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                response.id,
                egui::EventFilter {
                    tab: true,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: true,
                },
            )
        });
        let events = ui.input(|i| i.events.clone());
        let mut text = String::new();
        for e in events {
            match e {
                egui::Event::Text(t) => text.push_str(&t),
                egui::Event::Paste(t) => {
                    if !text.is_empty() {
                        self.send(Cmd2::Text(std::mem::take(&mut text)));
                    }
                    self.send(Cmd2::Paste(t));
                }
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } if !modifiers.command => {
                    if let Some(code) = link::keycode(key) {
                        if !text.is_empty() {
                            self.send(Cmd2::Text(std::mem::take(&mut text)));
                        }
                        self.send(Cmd2::Key(code));
                    }
                }
                _ => {}
            }
        }
        if !text.is_empty() {
            self.send(Cmd2::Text(text));
        }
    }
}
