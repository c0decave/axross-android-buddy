//! The views of their own (crate::views): a phone's camera and an app on a
//! display of its own, each in a window of its own (an egui viewport: a
//! native window where the platform has them, else a window inside the
//! main one). Started only from their notice - the fast mode's helper runs
//! with shell rights and the companion's switches do not apply - and said
//! while they run; the camera's window and the Screen tab show that the
//! camera is on. Closing a window ends its view on the phone.
//!
//! The GUI thread only sends commands (never waiting) and reads what the
//! view's worker published; the picture comes decoded.

use buddy_device::Device;
use egui::{Pos2, Rect, RichText, Sense, Ui, Vec2};

use crate::fastmode::{FastParams, Source, wire};
use crate::jobs::{DeviceKey, Jobs};
use crate::link::TouchPhase;
use crate::views::{Phase, ViewCmd, ViewHandle, ViewInfo, ViewKind};

/// At most this many views per phone (each one a helper and a stream).
pub const MAX_VIEWS: usize = 4;

pub const HID_KEYBOARD_HINT: &str = "Your keys go to the phone as a real USB keyboard (\"axross keyboard\"): \
     the phone types with its own keyboard layout setting for it - set it once on the phone - \
     and repeats a held key itself. Typing as text stops while it is on.";
pub const HID_GAMEPAD_HINT: &str = "This computer's first gamepad goes to the phone as a real one \
     (\"axross gamepad\"): sticks, triggers, buttons and the d-pad. Linux and Windows.";

/// What the notices say: the views run with the shell's rights.
const SHELL_RIGHTS: &str = "It pushes the fast mode's helper to the phone (/data/local/tmp; it \
     removes itself, nothing is installed) and runs it with ADB's shell rights. The companion's \
     switches and Android's screen-capture consent do not apply. It ends when you close its \
     window, when the phone goes, or when this program ends. Use it only on your own phone.";

/// The camera's size choices (0, 0: the largest within 1280).
const CAMERA_SIZES: [(u32, u32, &str); 4] = [
    (0, 0, "automatic (up to 1280)"),
    (1920, 1080, "1920 × 1080"),
    (1280, 720, "1280 × 720"),
    (640, 480, "640 × 480"),
];

/// The app display's size choices (None: the phone's own).
const APP_SIZES: [(Option<(u32, u32)>, &str); 4] = [
    (None, "like the phone's screen"),
    (Some((1080, 1920)), "phone, portrait (1080 × 1920)"),
    (Some((1920, 1080)), "landscape (1920 × 1080)"),
    (Some((1280, 800)), "tablet, landscape (1280 × 800)"),
];

/// A key held while the view has the focus, as the HID keyboard's reports:
/// egui's physical key (the US position, the phone's layout does the rest)
/// for each press and release, and a correction where egui says a modifier
/// is up that was not seen going up.
pub fn hid_reports(
    ui: &Ui,
    kb: &mut crate::hid::Keyboard,
) -> Vec<[u8; crate::hid::KEYBOARD_REPORT]> {
    let (events, mods) = ui.input(|i| (i.events.clone(), i.modifiers));
    let mut out = Vec::new();
    for e in events {
        if let egui::Event::Key {
            key,
            physical_key,
            pressed,
            repeat,
            ..
        } = e
        {
            // (a repeat is the phone's own: a held key stays in the report)
            if repeat {
                continue;
            }
            if let Some(r) = kb.key(physical_key.unwrap_or(key), pressed) {
                out.push(r);
            }
        }
    }
    if let Some(r) = kb.sync_modifiers(mods) {
        out.push(r);
    }
    out
}

/// Android's physical keyboard settings opened on the phone (the HID
/// keyboard's layout is chosen there), on a worker.
pub fn open_keyboard_settings(jobs: &Jobs, dev: Device) {
    jobs.spawn("keyboard-settings", move |_| {
        let c = buddy_device::Cmd::new("am")
            .lit("start")
            .lit("-a")
            .lit("android.settings.HARD_KEYBOARD_SETTINGS");
        let _ = dev.run(
            &c,
            &buddy_adb::Ctl::timeout(std::time::Duration::from_secs(5)),
        );
    });
}

/// One view's window.
pub struct ViewWindow {
    pub id: u64,
    pub kind: ViewKind,
    pub title: String,
    pub handle: ViewHandle,
    texture: Option<egui::TextureHandle>,
    slot_seen: u64,
    media_seq: u64,
    pub frames_shown: u64,
    /// The newest picture's size (the stream's).
    pub size: [u32; 2],
    /// Quarter turns clockwise the picture is shown with (a camera's).
    pub turns: u8,
    turns_set: bool,
    /// The keyboard and gamepad as HID devices: asked for.
    pub hid_keyboard: bool,
    pub hid_gamepad: bool,
    keyboard: crate::hid::Keyboard,
    pressing: bool,
    scroll_acc: Vec2,
    /// Where the picture was drawn (the tests' clicks).
    pub view_rect: Option<Rect>,
    /// What the worker published, as last read.
    pub info: ViewInfo,
    reader: buddy_rt::WatchReader<ViewInfo>,
    /// The camera's choice in the window (its index in the list, a size).
    camera_pick: Option<(usize, usize)>,
    started: std::time::Instant,
}

impl ViewWindow {
    fn new(id: u64, title: String, handle: ViewHandle) -> ViewWindow {
        let reader = handle.info.reader();
        ViewWindow {
            reader,
            id,
            kind: handle.kind,
            title,
            handle,
            texture: None,
            slot_seen: 0,
            media_seq: 0,
            frames_shown: 0,
            size: [0, 0],
            turns: 0,
            turns_set: false,
            hid_keyboard: false,
            hid_gamepad: false,
            keyboard: crate::hid::Keyboard::default(),
            pressing: false,
            scroll_acc: Vec2::ZERO,
            view_rect: None,
            info: ViewInfo::default(),
            camera_pick: None,
            started: std::time::Instant::now(),
        }
    }

    pub fn has_picture(&self) -> bool {
        self.texture.is_some()
    }

    pub fn ended(&self) -> bool {
        matches!(self.info.phase, Phase::Ended(_))
    }

    /// The camera is on (a camera view that is not over).
    pub fn camera_on(&self) -> bool {
        self.kind == ViewKind::Camera && !self.ended()
    }

    pub fn send(&self, c: ViewCmd) -> bool {
        self.handle.send(c)
    }

    /// The HID keyboard on or off; a key held is let go first.
    pub fn set_keyboard(&mut self, on: bool) {
        if !on && let Some(r) = self.keyboard.release_all() {
            self.send(ViewCmd::KeyReport(r));
        }
        self.hid_keyboard = on;
        self.send(ViewCmd::Keyboard(on));
    }

    /// The newest picture into the texture (as the Screen tab does).
    fn take_frame(&mut self, ctx: &egui::Context) {
        self.handle.repaint.frame_start();
        let Some(f) = self.handle.media.slot.take_if_newer(&mut self.slot_seen) else {
            return;
        };
        if !crate::texture::fits(ctx, &f.image) {
            return;
        }
        let opts = egui::TextureOptions::LINEAR;
        match &mut self.texture {
            Some(t) if t.size() == f.image.size => match &f.band {
                Some((y, band)) if f.prev_seq == self.media_seq && self.media_seq != 0 => {
                    t.set_partial([0, *y], band.clone(), opts)
                }
                _ => t.set_partial([0, 0], f.image.clone(), opts),
            },
            Some(t) => t.set(f.image.clone(), opts),
            None => {
                self.texture =
                    Some(ctx.load_texture(format!("view-{}", self.id), f.image.clone(), opts))
            }
        }
        self.media_seq = f.seq;
        self.frames_shown += 1;
        self.size = f.size;
    }

    /// The window's content; true when it is to be closed.
    fn ui(&mut self, ui: &mut Ui, jobs: &Jobs, dev: Option<&Device>) -> bool {
        // what the worker said (one atomic load when nothing changed)
        if let Some(i) = self.reader.changed() {
            self.info = i.as_ref().clone();
        }
        self.take_frame(ui.ctx());
        let pal = crate::theme::palette(ui.ctx());
        let mut close = false;
        egui::Panel::top(("view-bar", self.id)).show(ui, |ui| {
            if self.camera_on() {
                // (the indicator: the camera is on - Android shows its own
                // on the phone too)
                ui.label(
                    RichText::new(
                        "● The phone's camera is on. Android 12 and later show their camera indicator on the phone (older ones show none); it goes off when you close this window.",
                    )
                    .color(pal.bad)
                    .strong(),
                );
            }
            ui.label(
                RichText::new(
                    "Shell rights: the fast mode's helper runs this view; the companion's switches do not apply.",
                )
                .color(pal.warn)
                .small(),
            );
            ui.horizontal_wrapped(|ui| {
                if ui.button("Close").clicked() {
                    close = true;
                }
                match &self.info.phase {
                    Phase::Starting => {
                        ui.label(RichText::new("starting…").weak());
                        if crate::views::slow(self.started) {
                            ui.label(
                                RichText::new("(checking or pushing the helper - a moment)")
                                    .weak(),
                            );
                        }
                    }
                    Phase::Live => {
                        let s = self.handle.media.stats.get();
                        if !s.codec.is_empty() {
                            ui.label(
                                RichText::new(format!("{} · {:.0} pictures/s", s.codec, s.fps))
                                    .weak()
                                    .small(),
                            );
                        }
                        // (where the helper runs from: crate::helper_source)
                        if let Some(h) = &self.info.helper {
                            ui.label(RichText::new(h.label()).weak().small());
                        }
                    }
                    Phase::Ended(why) => {
                        let t = if why.is_empty() {
                            "ended".to_owned()
                        } else {
                            format!("ended: {why}")
                        };
                        super::error_label(ui, &t);
                    }
                }
                if self.kind == ViewKind::Camera {
                    self.camera_controls(ui);
                } else if let Some(s) = &self.info.source {
                    ui.label(
                        RichText::new(format!("display {} · {}", s.display, s.name))
                            .weak()
                            .small(),
                    );
                }
            });
            if self.kind == ViewKind::App && !self.ended() {
                self.input_controls(ui, jobs, dev);
            }
            if let Some(n) = &self.info.notice {
                ui.label(RichText::new(n).weak().small());
            }
        });
        egui::CentralPanel::default().show(ui, |ui| self.picture(ui));
        close
    }

    fn camera_controls(&mut self, ui: &mut Ui) {
        if ui
            .small_button("⟳ Turn")
            .on_hover_text(
                "Turns the picture a quarter clockwise (the camera's picture is the sensor's)",
            )
            .clicked()
        {
            self.turns = (self.turns + 1) % 4;
        }
        let cams = self.info.cameras.clone();
        if cams.is_empty() {
            return;
        }
        // the camera and size shown now, as the picker's start
        let current = self
            .info
            .source
            .as_ref()
            .and_then(|s| cams.iter().position(|c| c.id == s.name))
            .unwrap_or(0);
        if !self.turns_set
            && let Some(c) = cams.get(current)
            && self.info.source.is_some()
        {
            self.turns = ((c.orientation / 90) % 4) as u8;
            self.turns_set = true;
        }
        let (mut cam, mut size) = self.camera_pick.unwrap_or((current, 0));
        let label = |c: &wire::Camera| format!("{} ({})", c.facing.arg(), c.id);
        egui::ComboBox::from_id_salt(("view-camera", self.id))
            .selected_text(cams.get(cam).map(label).unwrap_or_default())
            .show_ui(ui, |ui| {
                for (i, c) in cams.iter().enumerate() {
                    ui.selectable_value(&mut cam, i, label(c));
                }
            });
        let sizes = cams.get(cam).map(|c| c.sizes.clone()).unwrap_or_default();
        let size_label = |i: usize| {
            if i == 0 {
                "automatic".to_owned()
            } else {
                sizes
                    .get(i - 1)
                    .map(|(w, h)| format!("{w} × {h}"))
                    .unwrap_or_default()
            }
        };
        egui::ComboBox::from_id_salt(("view-camera-size", self.id))
            .selected_text(size_label(size))
            .show_ui(ui, |ui| {
                for i in 0..=sizes.len().min(32) {
                    ui.selectable_value(&mut size, i, size_label(i));
                }
            });
        self.camera_pick = Some((cam, size));
        if ui.small_button("Switch").clicked()
            && let Some(c) = cams.get(cam)
        {
            let (w, h) = if size == 0 {
                (0, 0)
            } else {
                sizes.get(size - 1).copied().unwrap_or((0, 0))
            };
            self.turns_set = false;
            self.send(ViewCmd::Camera(c.id.clone(), w, h));
        }
    }

    fn input_controls(&mut self, ui: &mut Ui, jobs: &Jobs, dev: Option<&Device>) {
        ui.horizontal_wrapped(|ui| {
            for (label, code) in [("◀ Back", 4u32), ("🏠 Home", 3), ("▣ Apps", 187)] {
                if ui.small_button(label).clicked() {
                    self.send(ViewCmd::Key(code));
                }
            }
            if self.info.has(wire::CAP_UHID) {
                let mut on = self.hid_keyboard;
                if ui
                    .checkbox(&mut on, "Keyboard as a real keyboard (HID)")
                    .on_hover_text(HID_KEYBOARD_HINT)
                    .changed()
                {
                    self.set_keyboard(on);
                }
                if crate::gamepad::SUPPORTED
                    && ui
                        .checkbox(&mut self.hid_gamepad, "Gamepad (HID)")
                        .on_hover_text(HID_GAMEPAD_HINT)
                        .changed()
                {
                    self.send(ViewCmd::Gamepad(self.hid_gamepad));
                }
                if self.info.keyboard
                    && let Some(d) = dev
                    && ui.small_button("Keyboard layout on the phone…").clicked()
                {
                    open_keyboard_settings(jobs, d.clone());
                }
            }
        });
    }

    /// The picture, turned as asked; input on it for an app's display.
    fn picture(&mut self, ui: &mut Ui) {
        let avail = ui.available_size();
        let Some(tex) = &self.texture else {
            ui.centered_and_justified(|ui| {
                ui.label(
                    RichText::new(if self.ended() {
                        "No picture."
                    } else {
                        "waiting for the first picture…"
                    })
                    .weak(),
                );
            });
            self.view_rect = None;
            return;
        };
        let mut size = tex.size_vec2();
        if self.turns % 2 == 1 {
            size = Vec2::new(size.y, size.x);
        }
        let scale = (avail.x / size.x).min(avail.y / size.y).max(0.05);
        let (rect, _) = ui.allocate_exact_size(size * scale, Sense::hover());
        let response = ui.interact(
            rect,
            ui.scope_id().with(("view-picture", self.id)),
            Sense::click_and_drag(),
        );
        // the four corners' texture coordinates, turned
        let uv = [
            Pos2::new(0.0, 0.0),
            Pos2::new(1.0, 0.0),
            Pos2::new(1.0, 1.0),
            Pos2::new(0.0, 1.0),
        ];
        let q = self.turns as usize % 4;
        let corners = [
            rect.left_top(),
            rect.right_top(),
            rect.right_bottom(),
            rect.left_bottom(),
        ];
        let mut mesh = egui::Mesh::with_texture(tex.id());
        for (i, c) in corners.iter().enumerate() {
            mesh.vertices.push(egui::epaint::Vertex {
                pos: *c,
                uv: uv[(i + 4 - q) % 4],
                color: crate::theme::IMAGE_TINT,
            });
        }
        mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
        ui.painter().add(egui::Shape::mesh(mesh));
        let pal = crate::theme::palette(ui.ctx());
        ui.painter().rect_stroke(
            rect.expand(1.0),
            0.0,
            egui::Stroke::new(1.0, pal.rule_strong),
            egui::StrokeKind::Outside,
        );
        self.view_rect = Some(rect);
        if self.kind == ViewKind::App && !self.ended() {
            self.pointer(ui, &response, rect);
            self.keys(ui, &response);
        }
    }

    /// A point on the shown picture as a fraction of the stream's picture.
    pub fn to_stream(turns: u8, sx: f32, sy: f32) -> (f32, f32) {
        match turns % 4 {
            1 => (sy, 1.0 - sx),
            2 => (1.0 - sx, 1.0 - sy),
            3 => (1.0 - sy, sx),
            _ => (sx, sy),
        }
    }

    fn frac(&self, rect: Rect, p: Pos2) -> (f32, f32) {
        let sx = ((p.x - rect.min.x) / rect.width()).clamp(0.0, 1.0);
        let sy = ((p.y - rect.min.y) / rect.height()).clamp(0.0, 1.0);
        Self::to_stream(self.turns, sx, sy)
    }

    /// Touch as it happens (down, moves, up), and the wheel as scrolling.
    fn pointer(&mut self, ui: &Ui, response: &egui::Response, rect: Rect) {
        let down = response.is_pointer_button_down_on();
        let pos = ui.input(|i| i.pointer.interact_pos());
        if down {
            response.request_focus();
            if let Some(p) = pos {
                let (x, y) = self.frac(rect, p);
                let phase = if self.pressing {
                    TouchPhase::Move
                } else {
                    TouchPhase::Down
                };
                self.pressing = true;
                self.send(ViewCmd::Touch(phase, x, y));
            }
        } else if self.pressing {
            self.pressing = false;
            let (x, y) = pos.map(|p| self.frac(rect, p)).unwrap_or((0.5, 0.5));
            self.send(ViewCmd::Touch(TouchPhase::Up, x, y));
        }
        if response.hovered() {
            self.scroll_acc += ui.input(|i| i.smooth_scroll_delta);
            // (about one wheel notch: Android's scroll amount 1.0)
            const NOTCH: f32 = 50.0;
            if (self.scroll_acc.x.abs() >= NOTCH / 4.0 || self.scroll_acc.y.abs() >= NOTCH / 4.0)
                && let Some(p) = pos
            {
                let (x, y) = self.frac(rect, p);
                let amount = |v: f32| ((v / NOTCH) * 128.0).clamp(-32768.0, 32767.0) as i16;
                self.send(ViewCmd::Scroll(
                    x,
                    y,
                    amount(-self.scroll_acc.x),
                    amount(self.scroll_acc.y),
                ));
                self.scroll_acc = Vec2::ZERO;
            }
        } else {
            self.scroll_acc = Vec2::ZERO;
        }
    }

    /// Keys into the app: as a HID keyboard when that is open, else as
    /// text and Android key codes.
    fn keys(&mut self, ui: &Ui, response: &egui::Response) {
        if !response.has_focus() {
            if let Some(r) = self.keyboard.release_all() {
                self.send(ViewCmd::KeyReport(r));
            }
            return;
        }
        super::keys_lock::keep_keys(ui, response.id);
        if self.info.keyboard {
            for r in hid_reports(ui, &mut self.keyboard) {
                self.send(ViewCmd::KeyReport(r));
            }
            return;
        }
        let events = ui.input(|i| i.events.clone());
        for e in events {
            match e {
                egui::Event::Text(t) => {
                    self.send(ViewCmd::Text(t));
                }
                egui::Event::Paste(t) => {
                    self.send(ViewCmd::Text(t));
                }
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } if !modifiers.command => {
                    if let Some(code) = crate::link::keycode(key) {
                        self.send(ViewCmd::Key(code));
                    }
                }
                _ => {}
            }
        }
    }
}

/// A phone's views: the launcher (in the Screen tab) and their windows.
#[derive(Default)]
pub struct ViewsPane {
    /// The phone's link (set every frame by ui::netlink): on a slow one a
    /// view asks for a small picture and a few frames a second.
    pub net: Option<crate::netlink::LinkNote>,
    pub windows: Vec<ViewWindow>,
    /// The notice open: a camera's or an app's (they start only from there).
    pub ask: Option<ViewKind>,
    pub camera_facing: Option<wire::Facing>,
    pub camera_size: usize,
    pub app_package: String,
    pub app_size: usize,
    /// Why views ended that the user did not close (the phone went).
    pub notice: Option<String>,
    next_id: u64,
}

impl ViewsPane {
    /// Every view ended (the phone went, the program ends): their windows
    /// close, the helpers end on the phone.
    pub fn stop_all(&mut self, why: &str) {
        if self.windows.is_empty() {
            return;
        }
        for w in &self.windows {
            w.handle.stop();
        }
        self.windows.clear();
        if !why.is_empty() {
            self.notice = Some(why.to_owned());
        }
    }

    pub fn camera_on(&self) -> bool {
        self.windows.iter().any(ViewWindow::camera_on)
    }

    /// Closes view `id`'s window: its view ends on the phone. Whether it
    /// was open.
    pub fn close(&mut self, id: u64) -> bool {
        let Some(i) = self.windows.iter().position(|w| w.id == id) else {
            return false;
        };
        let w = self.windows.remove(i);
        w.handle.stop();
        true
    }

    /// Starts a view (from its notice's button).
    pub fn start(
        &mut self,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        source: Source,
    ) -> Result<u64, String> {
        if self.windows.len() >= MAX_VIEWS {
            return Err(format!("at most {MAX_VIEWS} views at once for a phone"));
        }
        let camera = matches!(source, Source::Camera { .. });
        if camera && self.camera_on() {
            return Err("the camera is shown already: close its window first".into());
        }
        let title = match &source {
            Source::Camera { .. } => format!("Camera - {}", key.serial),
            Source::App { package, .. } => format!("{package} - {}", key.serial),
            Source::Display => key.serial.clone(),
        };
        let mut params = FastParams {
            // (a camera: 30 pictures a second, the usual camera rate; no input)
            max_fps: if camera { 30 } else { 60 },
            control: !camera,
            source,
            ..FastParams::default()
        };
        // (a slow link: small, a few pictures a second, a low bit rate)
        if self.net.is_some_and(|n| n.slow()) {
            params.max_size = params.max_size.min(720);
            params.max_fps = params.max_fps.min(10);
            params.bit_rate = params.bit_rate.min(600_000);
        }
        crate::fastmode::source_args(&params)?;
        self.next_id += 1;
        let h = crate::views::start(jobs, dev.clone(), params);
        self.windows.push(ViewWindow::new(self.next_id, title, h));
        self.notice = None;
        Ok(self.next_id)
    }

    /// The launcher row and the notices (in the Screen tab).
    pub fn launcher(
        &mut self,
        ui: &mut Ui,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: &Device,
        apps: &[buddy_device::packages::Package],
    ) {
        let pal = crate::theme::palette(ui.ctx());
        crate::ui::netlink::slow_banner(
            ui,
            "a view of its own starts small (720 pixels, a few pictures a second)",
        );
        ui.horizontal_wrapped(|ui| {
            ui.label("Views of their own:");
            if ui
                .button("📷 Camera…")
                .on_hover_text("A camera of the phone in a window (Android 12+): asks first")
                .clicked()
            {
                self.ask = Some(ViewKind::Camera);
            }
            if ui
                .button("🗗 App in its own window…")
                .on_hover_text(
                    "One app on a display of its own, in a window here (Android 10+): asks first",
                )
                .clicked()
            {
                self.ask = Some(ViewKind::App);
            }
            if self.camera_on() {
                ui.label(RichText::new("● camera on").color(pal.bad).strong());
            }
            let apps_open = self
                .windows
                .iter()
                .filter(|w| w.kind == ViewKind::App)
                .count();
            if apps_open > 0 {
                ui.label(RichText::new(format!("{apps_open} app window(s) open")).weak());
            }
        });
        if let Some(n) = &self.notice {
            ui.label(RichText::new(n).weak());
        }
        let Some(kind) = self.ask else { return };
        let h264 = crate::openh264_get::status() == crate::openh264_get::Status::Ready;
        let mut start = None;
        egui::Frame::new()
            .fill(pal.cool_soft)
            .inner_margin(egui::Margin::symmetric(8, 6))
            .show(ui, |ui| {
                match kind {
                    ViewKind::Camera => {
                        ui.label(
                            RichText::new(format!(
                                "The camera view shows a camera of the phone here (Android 12 or newer). {SHELL_RIGHTS} \
                                 While the camera is on, Android 12 and later show their camera indicator (the green dot) on the \
                                 phone (older Android shows none), and the phone's \"Camera access\" switch still applies."
                            ))
                            .color(pal.ink),
                        );
                        ui.horizontal_wrapped(|ui| {
                            ui.label("Camera:");
                            ui.radio_value(&mut self.camera_facing, Some(wire::Facing::Back), "back");
                            ui.radio_value(&mut self.camera_facing, Some(wire::Facing::Front), "front");
                            ui.radio_value(
                                &mut self.camera_facing,
                                Some(wire::Facing::External),
                                "external",
                            );
                            ui.radio_value(&mut self.camera_facing, None, "the first one");
                            ui.label("Size:");
                            egui::ComboBox::from_id_salt("camera-size")
                                .selected_text(CAMERA_SIZES[self.camera_size.min(3)].2)
                                .show_ui(ui, |ui| {
                                    for (i, s) in CAMERA_SIZES.iter().enumerate() {
                                        ui.selectable_value(&mut self.camera_size, i, s.2);
                                    }
                                });
                        });
                    }
                    ViewKind::App => {
                        ui.label(
                            RichText::new(format!(
                                "The app window starts one app on a display of its own on the phone (Android 10 \
                                 or newer) and shows it here, with your taps and keys going there. {SHELL_RIGHTS} \
                                 Closing the window removes the display, and the app's task on it."
                            ))
                            .color(pal.ink),
                        );
                        ui.horizontal_wrapped(|ui| {
                            let l = ui.label("App (its package):");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.app_package)
                                    .desired_width(260.0)
                                    .hint_text("org.example.app"),
                            )
                            .labelled_by(l.id);
                            ui.label("Display:");
                            egui::ComboBox::from_id_salt("app-size")
                                .selected_text(APP_SIZES[self.app_size.min(3)].1)
                                .show_ui(ui, |ui| {
                                    for (i, s) in APP_SIZES.iter().enumerate() {
                                        ui.selectable_value(&mut self.app_size, i, s.1);
                                    }
                                });
                        });
                        // the phone's own apps (the Apps tab's list) matching what is typed
                        let typed = self.app_package.trim().to_lowercase();
                        let mut shown = 0;
                        ui.horizontal_wrapped(|ui| {
                            for p in apps.iter().filter(|p| !p.system && !p.disabled) {
                                if shown >= 8 {
                                    break;
                                }
                                if !typed.is_empty() && !p.name.to_lowercase().contains(&typed) {
                                    continue;
                                }
                                if p.name == self.app_package {
                                    continue;
                                }
                                shown += 1;
                                if ui.small_button(&p.name).clicked() {
                                    self.app_package = p.name.clone();
                                }
                            }
                        });
                        if apps.is_empty() {
                            ui.label(
                                RichText::new("(the Apps tab lists the phone's apps to pick from)")
                                    .weak(),
                            );
                        }
                    }
                }
                if !h264 {
                    ui.label(
                        RichText::new("It needs H.264: turn on OpenH264 in this tab first.")
                            .color(pal.warn),
                    );
                }
                let ok = h264
                    && (kind == ViewKind::Camera
                        || crate::fastmode::package_ok(self.app_package.trim()));
                ui.horizontal(|ui| {
                    let label = match kind {
                        ViewKind::Camera => "Show the camera (shell rights)",
                        ViewKind::App => "Open the app window (shell rights)",
                    };
                    if ui.add_enabled(ok, egui::Button::new(label)).clicked() {
                        start = Some(kind);
                    }
                    if ui.button("Cancel").clicked() {
                        self.ask = None;
                    }
                });
            });
        if let Some(kind) = start {
            let source = match kind {
                ViewKind::Camera => {
                    let s = CAMERA_SIZES[self.camera_size.min(3)];
                    Source::Camera {
                        id: None,
                        facing: self.camera_facing,
                        size: (s.0 > 0).then_some((s.0, s.1)),
                    }
                }
                ViewKind::App => Source::App {
                    package: self.app_package.trim().to_owned(),
                    size: APP_SIZES[self.app_size.min(3)].0,
                    dpi: None,
                },
            };
            match self.start(jobs, key, dev, source) {
                Ok(_) => self.ask = None,
                Err(e) => self.notice = Some(e),
            }
        }
    }

    /// Every view's window, each frame (whatever tab is shown). Closing one
    /// ends its view.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        jobs: &Jobs,
        key: &DeviceKey,
        dev: Option<&Device>,
    ) {
        let mut closed = Vec::new();
        for w in &mut self.windows {
            let id =
                egui::ViewportId::from_hash_of(("buddy-view", &key.serial, key.transport_id, w.id));
            let size = if w.kind == ViewKind::Camera {
                [640.0, 560.0]
            } else {
                [420.0, 820.0]
            };
            let builder = egui::ViewportBuilder::default()
                .with_title(if w.camera_on() {
                    format!("● {}", w.title)
                } else {
                    w.title.clone()
                })
                .with_inner_size(size);
            let close = ctx.show_viewport_immediate(id, builder, |ui, _class| {
                let asked = ui.input(|i| i.viewport().close_requested());
                w.ui(ui, jobs, dev) || asked
            });
            if close {
                closed.push(w.id);
            }
        }
        for id in closed {
            self.close(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ViewWindow;

    #[test]
    fn a_turned_picture_maps_back() {
        // the corners of the shown picture, a quarter turn clockwise: the
        // top left shows the stream's bottom left
        assert_eq!(ViewWindow::to_stream(1, 0.0, 0.0), (0.0, 1.0));
        assert_eq!(ViewWindow::to_stream(1, 1.0, 0.0), (0.0, 0.0));
        assert_eq!(ViewWindow::to_stream(1, 1.0, 1.0), (1.0, 0.0));
        assert_eq!(ViewWindow::to_stream(2, 0.25, 0.0), (0.75, 1.0));
        assert_eq!(ViewWindow::to_stream(3, 0.0, 0.0), (1.0, 0.0));
        assert_eq!(ViewWindow::to_stream(0, 0.3, 0.7), (0.3, 0.7));
        assert_eq!(ViewWindow::to_stream(4, 0.3, 0.7), (0.3, 0.7));
    }
}
