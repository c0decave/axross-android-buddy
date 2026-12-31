//! The Screen tab: the phone's screen live, and control of it. Pictures
//! come from crate::link (decoded there); here only the newest is put into
//! the texture, once per frame. Flash safety: the last picture stays until
//! a new one has decoded - across reconnects, rotations and restarts - and
//! states are a small label over it, never a blank or a colour change of
//! the view.

pub mod audio_row;
pub mod screen_off;
pub mod switch_card;

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use buddy_device::Device;
use egui::{Pos2, Rect, RichText, Sense, Ui, Vec2};

use super::error_label;
use crate::jobs::{DeviceKey, Jobs, Pane};
use crate::link::{
    self, Cmd2, HidCmd, LinkEvent, LinkHandle, LinkInfo, LinkOptions, LinkState, ModeInfo,
    TouchPhase, Way,
};
use crate::ops;

/// A press held this long without moving is a long press.
pub const LONG_PRESS_MS: u128 = 500;
/// Movement (in fractions of the picture) under which a press is a tap.
pub const TAP_SLOP: f32 = 0.015;

struct Press {
    since: Instant,
    points: Vec<(f32, f32)>,
    /// Sent as a touch stream (down went at the press).
    streamed: bool,
}

pub struct ScreenPane {
    pub link: Option<LinkHandle>,
    /// The phone's own link (set every frame by ui::netlink): on a slow
    /// one the view starts small, unless the user wants it whole.
    pub net: Option<crate::netlink::LinkNote>,
    /// "Full quality anyway" on a slow link.
    pub full_quality: bool,
    texture: Option<egui::TextureHandle>,
    /// The picture shown: its sequence number (only ever grows).
    pub shown_seq: u64,
    /// The slot's version last taken.
    slot_seen: u64,
    /// The link's number of the picture in the texture (its bands are
    /// against it; 0 after a start).
    media_seq: u64,
    /// Input sent, waiting for the next picture: tap-to-photon, roughly
    /// (the time from the input to the first picture shown after it).
    input_at: std::cell::Cell<Option<Instant>>,
    /// The last tap-to-photon, in ms.
    pub tap_to_photon: Option<u32>,
    /// ... and by stage, where the link said the input's way.
    pub input_stages: Option<crate::media::InputStages>,
    /// The ADB fast mode's notice is open (it starts only from there).
    fast_ask: bool,
    /// The way the picture comes now, and why not a faster one.
    pub mode: Option<ModeInfo>,
    /// The user allowed the fast mode for this phone (remembered per
    /// phone in the settings, withdrawn in the side panel).
    pub fast_ok: bool,
    /// "Remember it for this phone" in the fast mode's notice.
    fast_remember: bool,
    /// The view's button asked for the Companion tab.
    pub goto_companion: bool,
    /// The OpenH264 notice is open (the download starts only from there).
    h264_ask: bool,
    /// The view runs in the fast mode.
    pub fast: bool,
    /// The user's H.264 switch (settings): the companion streams H.264 when
    /// OpenH264 is loaded.
    pub h264: bool,
    pub frames_shown: u64,
    /// The picture shown (the benchmark reads it: examples/bench_stream.rs).
    pub shown_image: Option<Arc<egui::ColorImage>>,
    pub size: [u32; 2],
    last_jpeg: Option<Arc<Vec<u8>>>,
    pub state: LinkState,
    pub detail: String,
    pub info: Option<LinkInfo>,
    pub use_companion: bool,
    /// Screenshots over ADB chosen for the running view only ("Mirror with
    /// ADB screenshots"): ends with the view, never saved, and leaves
    /// `use_companion` - every phone's setting - alone.
    pub adb_once: bool,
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
    /// A clipboard button pressed while there is no companion session: taken
    /// by the app, which does it through the Clipboard page's way (the
    /// helper over ADB).
    pub clip_want: Option<super::clipboard::Want>,
    /// "Clipboard page" was pressed: taken by the app.
    pub clip_page_wanted: bool,
    /// The companion is missing or older than needed (why): the tab
    /// offers to install it (ui::companion).
    pub companion: Option<String>,
    pub recording: Option<String>,
    pub phone_recording: bool,
    pub notice: Option<(String, bool)>,
    /// Privacy mode (global, the Messages tab's switch): the notification
    /// mirror's titles and texts masked, the text fields as passwords
    /// (012-privacy L2, SPEC 4.4).
    pub privacy: bool,
    // --- messenger apps ---
    /// The known messengers installed on the phone (packages).
    pub messengers: Vec<String>,
    /// The app in front (as the companion said).
    pub foreground: String,
    /// Why the picture is black (a protected screen), while it is.
    pub secure: Option<String>,
    /// The phone's clipboard text, to go into this computer's (once).
    copy_out: Option<String>,
    /// The notification mirror (memory only; off by default).
    pub mirror: bool,
    pub notes: Vec<buddy_companion::remote::Note>,
    reply_to: Option<String>,
    reply_text: String,
    /// Files dropped on the view, waiting for the app to share them into.
    pub pending_share: Vec<std::path::PathBuf>,
    /// A path typed for "Send to app…".
    share_path: String,
    /// Typed text gathered for a moment and sent as one piece.
    batch: crate::messenger::TextBatch,
    /// Whether Enter sends, per app (settings).
    pub enter_sends: std::collections::BTreeMap<String, bool>,
    enter_sent: Option<std::collections::BTreeMap<String, bool>>,
    /// A right click is a long press (settings).
    pub right_click_long_press: bool,
    /// The phone's screen stays on while the view runs (settings).
    pub keep_awake: bool,
    /// Something was refused because this switch is off on the phone: the
    /// card offering to open it there (one at a time; gone once it is on).
    pub switch_card: Option<&'static str>,
    /// The card's switch was opened on the phone (its button was used).
    pub switch_opened: bool,
    /// Phone audio here (off by default; goes with the live view).
    pub audio: audio_row::AudioPane,
    /// The phone's own display off while the view runs (crate::display).
    pub screen_off: screen_off::ScreenOff,
    /// The fast mode: the keyboard and the gamepad as real HID devices
    /// (asked for; open on the phone), and the keys held.
    pub hid_keyboard: bool,
    pub hid_gamepad: bool,
    pub hid_open: (bool, bool),
    keyboard: crate::hid::Keyboard,
    /// Input the link's queue had no room for: kept here, in order, each
    /// with when it was made, and sent first as soon as there is room -
    /// never dropped on the way (the user's report after 0.2.1).
    pending: std::cell::RefCell<std::collections::VecDeque<(Instant, Cmd2)>>,
    /// Typing's state as the link said it: how far behind (ms), held.
    pub typing_behind: u32,
    pub typing_held: bool,
    /// The live view's id (fixed for the pane: the focus stays on the view
    /// whatever is shown around it - the window's width included).
    pub view_id: Option<egui::Id>,
}

impl Default for ScreenPane {
    fn default() -> Self {
        ScreenPane {
            link: None,
            net: None,
            full_quality: false,
            texture: None,
            shown_seq: 0,
            slot_seen: 0,
            media_seq: 0,
            input_at: std::cell::Cell::new(None),
            tap_to_photon: None,
            input_stages: None,
            fast_ask: false,
            mode: None,
            fast_ok: false,
            fast_remember: false,
            goto_companion: false,
            h264_ask: false,
            fast: false,
            h264: true,
            frames_shown: 0,
            shown_image: None,
            size: [0, 0],
            last_jpeg: None,
            state: LinkState::Stopped,
            detail: String::new(),
            info: None,
            use_companion: true,
            adb_once: false,
            allow_unpinned: buddy_companion::setup::test_unpinned(),
            accept: None,
            untrusted: None,
            adb_control: false,
            press: None,
            scroll_acc: 0.0,
            view_rect: None,
            clip_text: String::new(),
            clip_want: None,
            clip_page_wanted: false,
            companion: None,
            recording: None,
            phone_recording: false,
            notice: None,
            privacy: false,
            messengers: Vec::new(),
            foreground: String::new(),
            secure: None,
            copy_out: None,
            mirror: false,
            notes: Vec::new(),
            reply_to: None,
            reply_text: String::new(),
            pending_share: Vec::new(),
            share_path: String::new(),
            batch: crate::messenger::TextBatch::default(),
            enter_sends: std::collections::BTreeMap::new(),
            enter_sent: None,
            right_click_long_press: false,
            keep_awake: false,
            switch_card: None,
            switch_opened: false,
            audio: audio_row::AudioPane::default(),
            screen_off: Default::default(),
            hid_keyboard: false,
            hid_gamepad: false,
            hid_open: (false, false),
            keyboard: crate::hid::Keyboard::default(),
            pending: Default::default(),
            typing_behind: 0,
            typing_held: false,
            view_id: None,
        }
    }
}

impl ScreenPane {
    pub fn has_picture(&self) -> bool {
        self.texture.is_some()
    }

    /// The options as the phone's link allows: on a slow one - Bluetooth,
    /// or measured so - a small picture, a few frames a second, a low bit
    /// rate; whole where the user asked for it.
    pub fn for_link(&self, opts: LinkOptions) -> LinkOptions {
        if self.net.is_some_and(|n| n.slow()) && !self.full_quality {
            crate::netlink::slow_options(opts)
        } else {
            opts
        }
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
        opts.use_companion = self.use_companion && !self.adb_once;
        opts.keep_awake = self.keep_awake;
        opts.fast = self.fast;
        // (screenshots asked for by name are screenshots: a remembered fast
        // mode does not take their place)
        opts.fast_ok = self.fast_ok && !self.adb_once;
        opts.h264 = self.h264;
        opts.trust.allow_unpinned |= self.allow_unpinned;
        opts.trust.accept = self.accept;
        let opts = self.for_link(opts);
        self.state = LinkState::Starting;
        self.slot_seen = 0;
        self.media_seq = 0;
        self.link = Some(link::start(jobs, key.clone(), dev.clone(), opts));
        self.enter_sent = None;
    }

    pub fn stop(&mut self) {
        if let Some(l) = self.link.take() {
            l.stop();
        }
        // (the phone audio goes with the view)
        self.audio.stop();
        self.adb_control = false;
        // (the fast mode is chosen anew each time: never kept)
        self.fast = false;
        self.adb_once = false;
        self.mode = None;
        // (what the ended session could do says nothing about the next one:
        // kept, a view of screenshots after the fast mode still said the fast
        // mode runs, and its own notice never came up)
        self.info = None;
        self.state = LinkState::Stopped;
        // (the mirror's notifications are memory only: gone with the view)
        self.mirror = false;
        self.notes.clear();
        self.secure = None;
        self.switch_card = None;
        self.switch_opened = false;
        // (the helper's devices go with its session; chosen anew each time)
        self.hid_keyboard = false;
        self.hid_gamepad = false;
        self.hid_open = (false, false);
        self.keyboard = crate::hid::Keyboard::default();
        // (input not sent yet goes with the view: it was the user's stop)
        self.pending.get_mut().clear();
        self.typing_behind = 0;
        self.typing_held = false;
        // (the phone's display back on: the helper ends with the view)
        self.screen_off.stop();
    }

    /// The screen-off helper started or ended as the toggle and the view
    /// say (every frame, whichever tab shows: ui::App::logic).
    pub fn tick_screen_off(&mut self, jobs: &Jobs, dev: Option<&Device>) {
        let link = self.link.as_ref().map(|l| l.id);
        self.screen_off.tick(jobs, dev, link, self.state);
    }

    pub fn event(&mut self, ev: LinkEvent) {
        match ev {
            LinkEvent::State(s, d) => {
                self.state = s;
                self.detail = d;
            }
            LinkEvent::Mode(m) => self.mode = Some(m),
            LinkEvent::Info(i) => {
                // (the switch turned on on the phone: the card goes, and
                // nothing refused is done now - the user does it again)
                if let Some(sw) = self.switch_card
                    && switch_card::is_on(&i, sw)
                {
                    self.switch_card = None;
                    self.switch_opened = false;
                    let t = if sw == "screen" {
                        // (the view goes on by itself: the user asked to see it)
                        "Screen sharing is on now: the view goes on (allow the capture on the phone if it asks).".to_owned()
                    } else {
                        format!(
                            "{} is on now. What was refused was not done: do it again.",
                            switch_card::names(sw).0
                        )
                    };
                    self.notice = Some((t, false));
                }
                self.info = Some(i);
            }
            LinkEvent::SwitchOff(sw) => {
                if self.switch_card != Some(sw) {
                    self.switch_opened = false;
                }
                self.switch_card = Some(sw);
            }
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
            LinkEvent::Messengers(m) => self.messengers = m,
            LinkEvent::Foreground(p) => self.foreground = p,
            LinkEvent::Secure(n) => self.secure = n,
            LinkEvent::PhoneClipboard(t) => self.copy_out = Some(t),
            LinkEvent::Companion(c) => self.companion = c,
            LinkEvent::Typing { behind_ms, held } => {
                self.typing_behind = behind_ms;
                self.typing_held = held;
            }
            LinkEvent::Hid { keyboard, gamepad } => {
                if !keyboard {
                    self.keyboard = crate::hid::Keyboard::default();
                }
                self.hid_open = (keyboard, gamepad);
            }
            LinkEvent::Notes(n) => {
                if self
                    .reply_to
                    .as_ref()
                    .is_some_and(|k| !n.iter().any(|x| &x.key == k))
                {
                    self.reply_to = None;
                }
                self.notes = n;
            }
        }
    }

    pub fn send(&self, c: Cmd2) {
        let Some(l) = &self.link else { return };
        let at = Instant::now();
        if c.input_name().is_some() && self.input_at.get().is_none() {
            self.input_at.set(Some(at));
        }
        // input (and the HID keyboard's reports) keeps its order: behind
        // what waits here already, and kept here when the link's queue is
        // full - sent as soon as there is room, never dropped on the way
        if c.input_name().is_some() || matches!(c, Cmd2::Hid(_)) {
            let mut q = self.pending.borrow_mut();
            if q.is_empty() {
                match l.try_send_at(at, c) {
                    Ok(()) => {}
                    Err(c) => q.push_back((at, c)),
                }
            } else {
                q.push_back((at, c));
            }
            return;
        }
        l.send(c);
    }

    /// Input kept here (the link's queue was full) sent, in order, as far
    /// as there is room now (every frame: ui::App::logic).
    pub fn flush_input(&self) {
        let Some(l) = &self.link else { return };
        let mut q = self.pending.borrow_mut();
        while let Some((at, c)) = q.pop_front() {
            if let Err(c) = l.try_send_at(at, c) {
                q.push_front((at, c));
                break;
            }
        }
    }

    /// Keys typed here that wait for room in the link's queue (a piece of
    /// text counts its characters).
    pub fn input_waiting(&self) -> usize {
        self.pending
            .borrow()
            .iter()
            .map(|(_, c)| match c {
                Cmd2::Text(t) => t.chars().count(),
                _ => 1,
            })
            .sum()
    }

    /// The newest picture into the texture (the upload only: decoded on
    /// the worker, in the texture's own layout). The texture is kept and
    /// written in place; a picture that changed in a band of rows since
    /// the one shown writes only those rows. The old one stays until then.
    fn take_frame(&mut self, ctx: &egui::Context) {
        let Some(l) = &self.link else { return };
        // (later pictures wake the window again)
        l.repaint.frame_start();
        let Some(f) = l.media.slot.take_if_newer(&mut self.slot_seen) else {
            return;
        };
        // (the shared picture as it is: never copied here, also while a
        // recording holds it too)
        if !crate::texture::fits(ctx, &f.image) {
            // (a picture the GPU can't take: skipped, never a panic)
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
            None => self.texture = Some(ctx.load_texture("live-view", f.image.clone(), opts)),
        }
        self.shown_image = Some(f.image.clone());
        self.media_seq = f.seq;
        // (the pane's own count: it only grows, across restarts too)
        self.shown_seq += 1;
        self.frames_shown += 1;
        self.size = f.size;
        // (input to picture: to the first picture whose bytes came after
        // the phone was asked - one already on its way before says nothing
        // of the input; an input that never went is forgotten)
        if let Some(t) = self.input_at.get() {
            let shown = Instant::now();
            match l.media.input_marks.find(t) {
                Some(m) if f.arrived >= m.checked => {
                    self.input_at.set(None);
                    self.tap_to_photon =
                        Some(shown.duration_since(t).as_millis().min(60_000) as u32);
                    self.input_stages =
                        Some(crate::media::InputStages::of(&m, f.arrived, f.ready, shown));
                }
                None if t.elapsed() > std::time::Duration::from_secs(10) => self.input_at.set(None),
                _ => {}
            }
        }
        if f.jpeg.is_some() {
            self.last_jpeg = f.jpeg.clone();
        } else {
            self.last_jpeg = None;
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device, pc: &Path) {
        // (no polling: a picture wakes the window when it is ready)
        self.take_frame(ui.ctx());
        // (the view's id from the pane's own place: the same in the narrow
        // and the wide layout - the focus stays on the view)
        self.view_id = Some(ui.scope_id().with("live-view"));
        self.flush_input();
        if !self.pending.borrow().is_empty() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(30));
        }
        if let Some(t) = self.copy_out.take() {
            // (this computer's clipboard; never logged or kept)
            ui.ctx().copy_text(t);
        }
        if self.link.is_some() && self.enter_sent.as_ref() != Some(&self.enter_sends) {
            self.send(Cmd2::EnterMap(self.enter_sends.clone()));
            self.enter_sent = Some(self.enter_sends.clone());
        }
        self.flush_text(false);
        if !self.batch.is_empty() {
            ui.ctx().request_repaint_after(crate::messenger::BATCH);
        }
        self.toolbar(ui, jobs, key, dev, pc);
        // (DESIGN: the live view in the middle, its controls in a side
        // panel - typing, the clipboard, apps, audio, what runs with it;
        // a narrow window has them below the view, in the page's scroll:
        // the phone's screen first, within what is seen - review 0.2.0 UI
        // L12)
        let side_w = 400.0;
        // (the panel within what is seen of the window: a scroll area cut
        // by the page's own can't bring its rows into view)
        let h = (ui.clip_rect().bottom() - ui.cursor().top() - 8.0)
            .min(ui.available_height())
            .max(240.0);
        let narrow = ui.available_width() < 760.0;
        if narrow {
            self.banners(ui);
            self.hints(ui, jobs, key, dev);
            let view_h = (ui.clip_rect().bottom() - ui.cursor().top() - 8.0)
                .min(ui.available_height() - 8.0)
                .max(240.0);
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), view_h),
                egui::Layout::top_down(egui::Align::Center),
                |ui| {
                    ui.set_max_height(view_h);
                    self.view(ui);
                },
            );
            ui.add_space(8.0);
            crate::ui::kit::group_frame(ui).show(ui, |ui| {
                ui.set_width(ui.available_width());
                self.side_panel(ui, jobs, key, dev, pc);
            });
            return;
        }
        let main_w = (ui.available_width() - side_w - 32.0).max(240.0);
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(main_w, h),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_min_width(main_w);
                    self.banners(ui);
                    self.hints(ui, jobs, key, dev);
                    self.view(ui);
                },
            );
            ui.add_space(8.0);
            ui.allocate_ui_with_layout(
                egui::vec2(side_w, h),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    crate::ui::kit::group_frame(ui).show(ui, |ui| {
                        ui.set_width(side_w - 24.0);
                        // (rows wrap to the panel's width)
                        egui::ScrollArea::vertical()
                            .id_salt("screen-side")
                            .auto_shrink([false, false])
                            .max_height(h - 24.0)
                            .show(ui, |ui| {
                                ui.set_max_width(side_w - 56.0);
                                self.side_panel(ui, jobs, key, dev, pc)
                            });
                    });
                },
            );
        });
    }

    /// The side panel's content: typing, the audio, the codec, the
    /// screen-off row, the apps.
    fn side_panel(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device, pc: &Path) {
        crate::ui::kit::section(ui, "Type into the phone");
        self.text_row(ui);
        crate::ui::kit::hairline(ui);
        let live = self.link.is_some();
        self.audio.ui(ui, jobs, key, dev, live);
        self.fast_notice(ui, jobs, key, dev);
        self.codec_row(ui, jobs);
        self.screen_off.row(ui, jobs);
        crate::ui::kit::hairline(ui);
        crate::ui::kit::section(ui, "Open an app");
        self.messenger_bar(ui, pc);
    }

    /// The live view's notes: a protected screen, the last result, the
    /// companion's switch that is off.
    fn banners(&mut self, ui: &mut Ui) {
        let pal = crate::theme::palette(ui.ctx());
        let waiting = self.input_waiting();
        if waiting > 0 {
            ui.label(
                RichText::new(format!(
                    "Typing faster than the phone takes it: {waiting} key(s) wait here - they go in order, none is lost"
                ))
                .color(pal.warn),
            );
        }
        if self.typing_held && self.link.is_some() {
            ui.label(
                RichText::new(
                    "Typing is held: a piece could not be typed (see the note) - click into the view to type again",
                )
                .color(pal.warn),
            );
        } else if self.typing_behind > 0 && self.link.is_some() {
            ui.label(
                RichText::new(format!(
                    "Typing is {:.1} s behind: the phone is slow - every key still goes, in order",
                    self.typing_behind as f32 / 1000.0
                ))
                .weak(),
            );
        }
        if let Some(t) = &self.secure {
            crate::ui::kit::banner(ui, crate::ui::kit::Banner::Cool, t, &[], false);
        }
        if let Some((t, err)) = &self.notice {
            if *err {
                error_label(ui, t);
            } else {
                ui.label(RichText::new(t).weak());
            }
        }
        if let Some(sw) = self.switch_card {
            let can_open = self.info.as_ref().is_some_and(|i| i.show_optin);
            match switch_card::card(ui, sw, can_open, self.switch_opened) {
                Some(switch_card::Choice::Open) => {
                    // ("opened" only when it went: 012-robustness I4)
                    let sent = self
                        .link
                        .as_ref()
                        .is_some_and(|l| l.send(Cmd2::ShowSwitch(sw)));
                    self.switch_opened = sent;
                    if !sent {
                        self.notice = Some((
                            "Not sent: the live view is busy or stopped - try again".into(),
                            true,
                        ));
                    }
                }
                Some(switch_card::Choice::Hide) => self.switch_card = None,
                None => {}
            }
        }
    }

    fn toolbar(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device, pc: &Path) {
        ui.horizontal_wrapped(|ui| {
            if self.link.is_none() {
                if super::kit::primary_icon_button(
                    ui,
                    true,
                    super::kit::Icon::Play,
                    "Show the screen",
                )
                .on_hover_text("Starts the live view (the phone asks once to share its screen)")
                .clicked()
                {
                    self.start(jobs, key, dev);
                }
                if let Some(n) = self.net.filter(|n| n.slow()) {
                    ui.label(
                        RichText::new(format!("Slow link: {}", n.text()))
                            .small()
                            .color(ui.visuals().warn_fg_color),
                    )
                    .on_hover_text(
                        "The live view starts small (720 pixels, a few pictures a second, a low bit rate) so that it can keep up",
                    );
                    ui.checkbox(&mut self.full_quality, "full quality anyway")
                        .on_hover_text("Asks for the normal picture: over a slow link it will lag and may fill the link");
                }
                ui.checkbox(&mut self.use_companion, "through the companion")
                    .on_hover_text("Off: no companion - the fast mode over ADB where you allowed it for this phone, else screenshots (slow)");
                if ui
                    .button("Fast mode over ADB…")
                    .on_hover_text(
                        "Up to 60 pictures a second over ADB alone: a helper with shell rights, \
                         the companion's switches do not apply - you are asked first",
                    )
                    .clicked()
                {
                    self.fast_ask = true;
                }
            } else if super::kit::icon_text_button(ui, super::kit::Icon::Stop, "Stop")
                .on_hover_text("Stops the live view")
                .clicked()
            {
                self.stop();
            }
            let can = self.link.is_some() && screen_off::live(self.state);
            self.screen_off.toggle(ui, can);
            ui.separator();
            // (the phone's keys: the design's icons, each named and with
            // its tooltip)
            use super::kit::Icon;
            for (icon, name, hint, action) in [
                (Icon::Back, "Back", "The phone's Back", "back"),
                (Icon::Home, "Home", "The phone's Home", "home"),
                (
                    Icon::Recents,
                    "Recent apps",
                    "The phone's recent apps",
                    "recents",
                ),
                (
                    Icon::Down,
                    "Notifications",
                    "Pull down the phone's notifications",
                    "notifications",
                ),
            ] {
                if super::kit::icon_button_hint(ui, true, icon, name, hint).clicked() {
                    self.send(Cmd2::Global(action));
                }
            }
            for (icon, name, hint, code) in [
                (Icon::Power, "Power", "The phone's power button", 26u32),
                (Icon::VolDown, "Volume down", "The phone's volume down", 25),
                (Icon::VolUp, "Volume up", "The phone's volume up", 24),
            ] {
                if super::kit::icon_button_hint(ui, true, icon, name, hint).clicked() {
                    self.send(Cmd2::Key(code));
                }
            }
            ui.separator();
            if super::kit::icon_text_button_enabled(
                ui,
                self.has_picture(),
                super::kit::Icon::Camera,
                "Save picture",
            )
            .on_hover_text(format!("Into {}", pc.display()))
            .clicked()
            {
                if let Some(j) = &self.last_jpeg {
                    ops::save_new_for(
                        jobs,
                        key.clone(),
                        Pane::Screen,
                        pc.to_path_buf(),
                        ops::file_stem("screen", key),
                        "jpg",
                        j.as_ref().clone(),
                    );
                } else {
                    ops::screenshot_to(jobs, key.clone(), dev.clone(), pc.to_path_buf());
                }
            }
            match &self.recording {
                None => {
                    if super::kit::icon_text_button_enabled(
                        ui,
                        self.link.is_some(),
                        super::kit::Icon::Record,
                        "Record view",
                    )
                    .on_hover_text(format!("An MJPEG AVI into {}", pc.display()))
                    .clicked()
                    {
                        self.send(Cmd2::StartRecording(
                            pc.to_path_buf(),
                            ops::file_stem("screen", key),
                        ));
                    }
                }
                Some(path) => {
                    if super::kit::icon_text_button(ui, super::kit::Icon::Stop, "Stop recording")
                        .on_hover_text(path)
                        .clicked()
                    {
                        self.send(Cmd2::StopRecording);
                    }
                }
            }
            let (label, icon) = if self.phone_recording {
                ("Stop phone recording", super::kit::Icon::Stop)
            } else {
                ("Record on the phone", super::kit::Icon::Record)
            };
            if super::kit::icon_text_button_enabled(ui, self.link.is_some(), icon, label)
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
    }

    /// The view runs with a session of the companion.
    fn companion_session(&self) -> bool {
        self.info.as_ref().is_some_and(|i| i.companion && !i.fast)
    }

    /// Text to the phone: typed, pasted, or into its clipboard.
    fn text_row(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            let label = ui.label("Text:");
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.clip_text)
                    .password(self.privacy)
                    .desired_width(260.0)
                    .hint_text("to the phone"),
            );
            field.labelled_by(label.id);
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
                if self.companion_session() {
                    self.send(Cmd2::ClipboardSet(self.clip_text.clone()));
                } else {
                    self.clip_want = Some(super::clipboard::Want::Set(self.clip_text.clone()));
                }
            }
        });
    }

    /// The fast mode: asked for with what it means (it bypasses the
    /// companion's switches, as "Mirror with ADB screenshots" does), said
    /// while it runs.
    fn fast_notice(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        let pal = crate::theme::palette(ui.ctx());
        if self.fast_ok {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(
                        "Fast mode is allowed on this phone: it starts by itself where the \
                         companion cannot stream.",
                    )
                    .weak(),
                );
                if ui
                    .small_button("Withdraw")
                    .on_hover_text("From the next start of the view the fast mode asks again")
                    .clicked()
                {
                    self.fast_ok = false;
                }
            });
        }
        // (chosen by hand it stays chosen while it connects again: the way
        // out stays in sight)
        if (self.fast || self.info.as_ref().is_some_and(|i| i.fast)) && self.link.is_some() {
            ui.label(
                RichText::new(
                    "Fast mode: a helper with ADB's shell rights mirrors and steers this phone - \
                     the companion's switches and Android's capture consent do not apply.",
                )
                .color(pal.warn),
            );
            if ui
                .button("Leave the fast mode")
                .on_hover_text(
                    "Starts the view again without it (through the companion where that is \
                     chosen, else screenshots). The fast mode then asks again before it runs on \
                     this phone",
                )
                .clicked()
            {
                // (a remembered consent would start it again by itself)
                self.fast_ok = false;
                self.fast_ask = false;
                self.restart(jobs, key, dev);
                return;
            }
            self.hid_row(ui, jobs, dev);
            return;
        }
        let mirroring = self.state == LinkState::Mirroring;
        if !self.fast_ask || (self.link.is_some() && !mirroring) {
            return;
        }
        let h264 = crate::openh264_get::status() == crate::openh264_get::Status::Ready && self.h264;
        egui::Frame::new()
            .fill(pal.cool_soft)
            .inner_margin(egui::Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.label(
                    RichText::new(
                        "The fast mode pushes a small helper to the phone (/data/local/tmp; it \
                         removes itself, nothing is installed) and runs it with ADB's shell \
                         rights: it reads the screen and taps, swipes and types by itself. The \
                         companion's switches and Android's screen-capture consent do not apply, \
                         and the phone shows no notice that its screen is shared. Use it only on \
                         your own phone.",
                    )
                    .color(pal.ink),
                );
                ui.checkbox(
                    &mut self.fast_remember,
                    "Remember this for this phone: use the fast mode by itself where the \
                     companion cannot stream (withdraw it any time)",
                );
                if self.fast_remember && crate::settings::save_failed() {
                    ui.label(
                        RichText::new(
                            "The settings folder cannot be written: this choice will not be \
                             remembered after the program closes.",
                        )
                        .color(pal.warn),
                    );
                }
                if !h264 {
                    ui.label(
                        RichText::new("It needs H.264: turn on OpenH264 below first.")
                            .color(pal.warn),
                    );
                }
                if let Some(n) = self.net.filter(|n| n.slow()) {
                    ui.label(
                        RichText::new(format!(
                            "This phone is on a slow link ({}). The fast mode asks for far more than it carries: it will lag and fill the link. It adapts down by itself, but the normal live view (small, on this link) is the better choice.",
                            n.text()
                        ))
                        .color(pal.warn),
                    );
                }
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            h264,
                            egui::Button::new("Start the fast mode (shell rights)"),
                        )
                        .clicked()
                    {
                        self.fast_ask = false;
                        if self.link.is_some() {
                            self.stop();
                        }
                        if self.fast_remember {
                            self.fast_ok = true;
                        }
                        self.fast = true;
                        self.start(jobs, key, dev);
                    }
                    if ui.button("Cancel").clicked() {
                        self.fast_ask = false;
                    }
                    if ui
                        .small_button("Get the helper")
                        .on_hover_text(format!(
                            "{} from the companion's GitHub release (pinned SHA-256); \
                             a release of this program carries it already",
                            crate::fastmode::jar_name(crate::fastmode::MIRROR_RELEASE)
                        ))
                        .clicked()
                    {
                        let key = key.clone();
                        jobs.spawn("fast-helper", move |jobs| {
                            let r = crate::fastmode::download()
                                .map(|p| format!("kept in {}", p.display()));
                            jobs.send(
                                crate::jobs::Event::Link {
                                    key,
                                    link: 0,
                                    ev: LinkEvent::Done("Fast mode's helper".into(), r),
                                },
                                None,
                            );
                        });
                    }
                });
            });
    }

    /// The fast mode's keyboard and gamepad as real HID devices on the
    /// phone (its own keyboard layout, its own key repeat).
    fn hid_row(&mut self, ui: &mut Ui, jobs: &Jobs, dev: &Device) {
        if !self.info.as_ref().is_some_and(|i| i.hid) {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            if ui
                .checkbox(&mut self.hid_keyboard, "Keyboard as a real keyboard (HID)")
                .on_hover_text(super::views::HID_KEYBOARD_HINT)
                .changed()
            {
                if !self.hid_keyboard
                    && let Some(r) = self.keyboard.release_all()
                {
                    self.send(Cmd2::Hid(HidCmd::Report(r)));
                }
                self.send(Cmd2::Hid(HidCmd::Keyboard(self.hid_keyboard)));
            }
            if crate::gamepad::SUPPORTED
                && ui
                    .checkbox(&mut self.hid_gamepad, "Gamepad (HID)")
                    .on_hover_text(super::views::HID_GAMEPAD_HINT)
                    .changed()
            {
                self.send(Cmd2::Hid(HidCmd::Gamepad(self.hid_gamepad)));
            }
            let (k, g) = self.hid_open;
            if k || g {
                ui.label(
                    RichText::new(match (k, g) {
                        (true, true) => "keyboard and gamepad on the phone",
                        (true, false) => "keyboard on the phone",
                        _ => "gamepad on the phone",
                    })
                    .weak(),
                );
            }
            if k && ui
                .small_button("Keyboard layout on the phone…")
                .on_hover_text("Opens Android's physical keyboard settings on the phone")
                .clicked()
            {
                super::views::open_keyboard_settings(jobs, dev.clone());
            }
        });
    }

    /// The picture's codec: JPEG, or H.264 through Cisco's OpenH264 once the
    /// user downloaded it (asked first, Cisco's licence shown; a switch to
    /// turn it off and on again; Cisco's line where the switch is).
    fn codec_row(&mut self, ui: &mut Ui, jobs: &Jobs) {
        use crate::openh264_get::{LICENCE, Status, status};
        use buddy_media::openh264::{PROVIDED_BY, VERSION_TEXT};
        static CHECKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let st = status();
        if st == Status::Unknown && !CHECKED.swap(true, std::sync::atomic::Ordering::AcqRel) {
            jobs.spawn("openh264-check", |_| crate::openh264_get::check_and_load());
        }
        let pal = crate::theme::palette(ui.ctx());
        ui.horizontal_wrapped(|ui| {
            match &st {
                Status::Ready => {
                    ui.checkbox(&mut self.h264, "H.264")
                        .on_hover_text("From the next start of the view; off: JPEG");
                    ui.label(RichText::new(PROVIDED_BY).weak());
                }
                Status::NotPinned => {
                    ui.label(
                        RichText::new("JPEG (this build has no pinned OpenH264 for this computer)")
                            .weak(),
                    );
                }
                Status::Downloading | Status::Loading | Status::Unknown => {
                    ui.label(RichText::new("H.264: getting OpenH264 ready…").weak());
                }
                Status::Absent | Status::Failed(_) => {
                    if ui
                        .button("H.264 with Cisco's OpenH264…")
                        .on_hover_text("Smoother and lighter than JPEG; asks first")
                        .clicked()
                    {
                        self.h264_ask = true;
                    }
                    if let Status::Failed(e) = &st {
                        error_label(ui, &format!("OpenH264: {e}"));
                    }
                }
            }
            if let Some(l) = &self.link {
                let s = l.media.stats.get();
                if !s.codec.is_empty() {
                    let mut t = format!(
                        "{} · {:.0} pictures/s · {:.0} kbit/s · decoding {:.1} ms",
                        s.codec, s.fps, s.kbps, s.decode_ms
                    );
                    if let Some(lat) = s.latency_ms {
                        t.push_str(&format!(" · phone to picture {lat:.0} ms"));
                    }
                    if let Some(tp) = self.tap_to_photon {
                        t.push_str(&format!(" · input to picture {tp} ms"));
                        if let Some(st) = &self.input_stages {
                            t.push_str(&format!(" ({})", st.text()));
                        }
                    }
                    if s.dropped > 0 {
                        t.push_str(&format!(" · {} let go", s.dropped));
                    }
                    ui.label(RichText::new(t).weak().small());
                }
            }
        });
        if self.h264_ask && matches!(st, Status::Absent | Status::Failed(_)) {
            egui::Frame::new()
                .fill(pal.cool_soft)
                .inner_margin(egui::Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(format!(
                            "H.264 needs Cisco's OpenH264 decoder. On your click this program \
                             downloads Cisco's own build of OpenH264 {VERSION_TEXT} for this \
                             computer from ciscobinary.openh264.org - and from nowhere else - \
                             checks it against the SHA-256 built into this program, and keeps it \
                             in its cache folder. It is used only for the live view, and you can \
                             turn it off here at any time. {PROVIDED_BY}"
                        ))
                        .color(pal.ink),
                    );
                    egui::CollapsingHeader::new("Cisco's licence for the OpenH264 binary").show(
                        ui,
                        |ui| {
                            egui::ScrollArea::vertical()
                                .max_height(220.0)
                                .show(ui, |ui| ui.label(RichText::new(LICENCE).small()));
                        },
                    );
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(
                                crate::companion_get::CAN_DOWNLOAD,
                                egui::Button::new("Download from ciscobinary.openh264.org"),
                            )
                            .clicked()
                        {
                            self.h264_ask = false;
                            jobs.spawn("openh264-download", |_| {
                                crate::openh264_get::download_and_load()
                            });
                        }
                        if ui.button("Not now").clicked() {
                            self.h264_ask = false;
                        }
                    });
                });
        }
    }

    /// Screenshots as the last resort: what can be done about it, one click
    /// each - the fast mode (its notice asks first), the companion's tab.
    fn fallback_row(&mut self, ui: &mut Ui) {
        let Some(m) = self.mode.clone() else { return };
        if self.state != LinkState::Mirroring || m.way != Way::Screenshots {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            if m.can_fast
                && ui
                    .button("Use fast mode")
                    .on_hover_text(
                        "Up to 60 pictures a second over ADB alone (a helper with shell rights): \
                         asks first, and can be remembered for this phone",
                    )
                    .clicked()
            {
                self.fast_ask = true;
            }
            let label = match m.fix {
                Some(link::Fix::InstallCompanion) => Some("Install the companion"),
                Some(link::Fix::UpdateCompanion) => Some("Update the companion"),
                // (the warning below has the accept button: it is read first)
                Some(link::Fix::TrustCompanion) | None => None,
            };
            if let Some(l) = label
                && ui.button(l).clicked()
            {
                self.goto_companion = true;
            }
        });
    }

    /// The view runs without the companion because buddy was told so: said
    /// where it is missed (the clipboard needs it), with the way back.
    fn companion_off_row(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        if self.link.is_none() || (self.use_companion && !self.adb_once) {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(
                    "The companion app is not used for this view: that is switched off here in \
                     buddy, not on the phone. A picture for the phone's clipboard needs it.",
                )
                .color(crate::theme::palette(ui.ctx()).warn),
            );
            if ui
                .button("Use the companion")
                .on_hover_text("Turns \"through the companion\" on and starts the view again")
                .clicked()
            {
                self.use_companion = true;
                self.fast_ask = false;
                self.restart(jobs, key, dev);
            }
        });
    }

    fn restart(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        self.stop();
        self.start(jobs, key, dev);
    }

    fn hints(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        let stats = self.link.as_ref().map(|l| l.media.stats.get());
        let state = status_line(
            self.state,
            self.mode.as_ref(),
            stats.as_ref().map_or(0.0, |s| s.fps),
            stats.as_ref().and_then(|s| s.latency_ms),
        );
        // (the way and its reason are in the line: a detail that says the
        // same is not said twice)
        let shown = matches!(self.state, LinkState::Streaming | LinkState::Mirroring)
            && self.mode.is_some();
        let mirroring = self.state == LinkState::Mirroring;
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(state).strong());
            let same = shown
                && (!mirroring
                    || self
                        .mode
                        .as_ref()
                        .is_some_and(|m| self.detail.starts_with(&m.why))
                        && !self.detail.starts_with("screenshot:"));
            if !self.detail.is_empty() && !same {
                ui.label(RichText::new(&self.detail).weak());
            }
        });
        self.fallback_row(ui);
        self.companion_off_row(ui, jobs, key, dev);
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
                    // (this view only: it once turned the companion off
                    // for good and for every phone, unsaid)
                    self.stop();
                    self.adb_once = true;
                    self.start(jobs, key, dev);
                }
                if ui
                    .button("Fast mode over ADB…")
                    .on_hover_text(
                        "A helper with shell rights: the companion's switches do not apply",
                    )
                    .clicked()
                {
                    self.stop();
                    self.fast_ask = true;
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
        // (a fixed id: the focus stays on the view when a notice or a row
        // appears above it - typed text never goes nowhere)
        let (rect, _) = ui.allocate_exact_size(shown, Sense::hover());
        let id = *self
            .view_id
            .get_or_insert_with(|| ui.scope_id().with("live-view"));
        let response = ui.interact(rect, id, Sense::click_and_drag());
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
            egui::Stroke::new(1.0, pal.rule_strong),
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
            let galley =
                painter.layout_no_wrap(words.to_owned(), egui::FontId::proportional(13.0), pal.ink);
            // (a raised plate behind the words: readable over any picture;
            // the phone's state in ink, never the accent - that is you)
            painter.rect_filled(
                Rect::from_min_size(galley_pos, galley.size()).expand(4.0),
                4.0,
                pal.raised,
            );
            painter.galley(galley_pos, galley, pal.ink);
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

    /// Press, move, release: a tap, a long press or a swipe - or, where
    /// the link takes it ([`LinkInfo::touch`]: the fast mode, the
    /// companion's input.touch), the touch itself as it happens (down,
    /// the moves - at most one a frame, the link sends only the newest of
    /// those waiting - up).
    fn pointer(&mut self, ui: &Ui, response: &egui::Response, rect: Rect) {
        let down = response.is_pointer_button_down_on();
        let pos = ui.input(|i| i.pointer.interact_pos());
        let stream = self.info.as_ref().is_some_and(|i| i.touch);
        if down {
            response.request_focus();
            if let Some(p) = pos {
                let f = Self::frac(rect, p);
                let mut send = None;
                match &mut self.press {
                    None => {
                        self.press = Some(Press {
                            since: Instant::now(),
                            points: vec![f],
                            streamed: stream,
                        });
                        if stream {
                            send = Some(Cmd2::Touch(TouchPhase::Down, f.0, f.1));
                        }
                    }
                    Some(pr) => {
                        let last = *pr.points.last().unwrap();
                        let moved = (f.0 - last.0).abs() + (f.1 - last.1).abs();
                        if pr.streamed && moved > 0.001 {
                            pr.points.push(f);
                            if pr.points.len() > 256 {
                                pr.points.remove(1);
                            }
                            send = Some(Cmd2::Touch(TouchPhase::Move, f.0, f.1));
                        } else if moved > 0.004 && pr.points.len() < 256 {
                            pr.points.push(f);
                        }
                    }
                }
                if let Some(c) = send {
                    self.send(c);
                }
            }
        } else if let Some(pr) = self.press.take() {
            let ms = pr.since.elapsed().as_millis();
            let first = pr.points[0];
            let last = *pr.points.last().unwrap();
            let moved = (last.0 - first.0).abs().max((last.1 - first.1).abs());
            let cmd = if pr.streamed {
                Cmd2::Touch(TouchPhase::Up, last.0, last.1)
            } else if moved < TAP_SLOP {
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
        // a right click as a long press (an option: reactions, menus)
        if self.right_click_long_press
            && response.secondary_clicked()
            && let Some(p) = pos
        {
            let (x, y) = Self::frac(rect, p);
            self.send(Cmd2::LongPress(x, y, 700));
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

    /// Typing into the view (it has the focus once clicked). With the HID
    /// keyboard open, keys go as key positions - the phone types them with
    /// its own layout - and nothing as text.
    fn keys(&mut self, ui: &Ui, response: &egui::Response) {
        let hid = self.hid_open.0;
        if !response.has_focus() {
            // (a key held when the focus went is let go on the phone)
            if hid && let Some(r) = self.keyboard.release_all() {
                self.send(Cmd2::Hid(HidCmd::Report(r)));
            }
            return;
        }
        super::keys_lock::keep_keys(ui, response.id);
        if hid {
            for r in super::views::hid_reports(ui, &mut self.keyboard) {
                self.send(Cmd2::Hid(HidCmd::Report(r)));
            }
            return;
        }
        let events = ui.input(|i| i.events.clone());
        for e in events {
            match e {
                egui::Event::Text(t) => self.batch.push(&t),
                // (text an input method composed - a dead key's accent, a
                // CJK word: as typed text, in its place)
                egui::Event::Ime(egui::ImeEvent::Commit(t)) => self.batch.push(&t),
                egui::Event::Paste(t) => {
                    self.flush_text(true);
                    self.send(Cmd2::Paste(t));
                }
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    // the phone's own keys: Esc is Back, Ctrl+Shift+H Home,
                    // Ctrl+Shift+R Recents; Enter as the app takes it
                    let cmd = if key == egui::Key::Escape {
                        Some(Cmd2::Global("back"))
                    } else if modifiers.command && modifiers.shift && key == egui::Key::H {
                        Some(Cmd2::Global("home"))
                    } else if modifiers.command && modifiers.shift && key == egui::Key::R {
                        Some(Cmd2::Global("recents"))
                    } else if key == egui::Key::Enter && !modifiers.command {
                        Some(Cmd2::Enter {
                            shift: modifiers.shift,
                        })
                    } else if !modifiers.command {
                        link::keycode(key).map(Cmd2::Key)
                    } else {
                        None
                    };
                    if let Some(c) = cmd {
                        // (what was typed before the key goes first)
                        self.flush_text(true);
                        self.send(c);
                    }
                }
                _ => {}
            }
        }
    }

    /// Typed text that is due (or all of it, `now`) as one piece.
    fn flush_text(&mut self, now: bool) {
        if let Some(t) = self.batch.take(now) {
            self.send(Cmd2::Text(t));
        }
    }

    /// Messenger apps: the launcher row, sharing files into one, the
    /// phone's clipboard, Enter per app, the notification mirror.
    fn messenger_bar(&mut self, ui: &mut Ui, pc: &Path) {
        if self.link.is_none() {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            if !self.messengers.is_empty() {
                ui.label("Open:");
                for p in self.messengers.clone() {
                    let name = crate::messenger::known(&p).map(|m| m.name).unwrap_or("app");
                    if ui.small_button(name).on_hover_text(&p).clicked() {
                        self.send(Cmd2::Launch(p));
                    }
                }
                ui.separator();
            }
            ui.menu_button("Send to app…", |ui| {
                if self.pending_share.is_empty() {
                    let l = ui.label("A file on this computer (or drop files on the view):");
                    ui.add(egui::TextEdit::singleline(&mut self.share_path).desired_width(320.0))
                        .labelled_by(l.id);
                } else {
                    ui.label(format!("{} file(s) dropped", self.pending_share.len()));
                }
                ui.label("Share into:");
                let apps: Vec<String> = if self.messengers.is_empty() {
                    crate::messenger::KNOWN.iter().map(|m| m.package.to_owned()).collect()
                } else {
                    self.messengers.clone()
                };
                for p in apps {
                    let name = crate::messenger::known(&p).map(|m| m.name).unwrap_or("app");
                    if ui.button(name).clicked() {
                        let files = if self.pending_share.is_empty() {
                            let t = self.share_path.trim();
                            if t.is_empty() {
                                Vec::new()
                            } else {
                                vec![std::path::PathBuf::from(t)]
                            }
                        } else {
                            std::mem::take(&mut self.pending_share)
                        };
                        if !files.is_empty() {
                            self.send(Cmd2::Share(files, p));
                        }
                        ui.close();
                    }
                }
            });
            if ui
                .button("Phone clipboard → here")
                .on_hover_text(if self.companion_session() {
                    "Text into this computer's clipboard; an image into the folder on the left"
                } else {
                    "Text or a picture into this computer's clipboard"
                })
                .clicked()
            {
                if self.companion_session() {
                    self.send(Cmd2::ClipboardGet(pc.to_path_buf()));
                } else {
                    self.clip_want = Some(super::clipboard::Want::Get);
                }
            }
            if ui
                .button("Clipboard page")
                .on_hover_text("Both clipboards side by side, pictures too")
                .clicked()
            {
                self.clip_page_wanted = true;
            }
            if !self.foreground.is_empty() {
                let def = crate::messenger::known(&self.foreground)
                    .map(|m| m.enter_sends)
                    .unwrap_or(true);
                let mut sends = self
                    .enter_sends
                    .get(&self.foreground)
                    .copied()
                    .unwrap_or(def);
                let name = crate::messenger::known(&self.foreground)
                    .map(|m| m.name.to_owned())
                    .unwrap_or_else(|| self.foreground.clone());
                if ui
                    .checkbox(&mut sends, format!("Enter sends in {name}"))
                    .on_hover_text("On: Enter sends and Shift+Enter is a new line; off: the other way round. Turn on the app's own setting too (WhatsApp: Settings → Chats → \"Enter is send\"; Telegram: Settings → Chat Settings → \"Send by Enter\"): both are off as the apps ship, and so is this.")
                    .changed()
                {
                    self.enter_sends.insert(self.foreground.clone(), sends);
                }
            }
            ui.checkbox(&mut self.right_click_long_press, "Right click = long press");
            if ui
                .checkbox(&mut self.keep_awake, "Keep the screen on")
                .on_hover_text("While the view runs - only if allowed on the phone too (the companion's \"Keep the screen on\" switch); it ends with the connection, and at once when unticked")
                .changed()
            {
                self.send(Cmd2::KeepAwake(self.keep_awake));
            }
            let mut m = self.mirror;
            if ui
                .checkbox(&mut m, "Mirror messenger notifications")
                .on_hover_text("Off by default. Only the apps ticked in the companion app, title and text only, kept in memory while shown here, stored nowhere")
                .changed()
            {
                self.mirror = m;
                if !m {
                    self.notes.clear();
                    self.reply_to = None;
                }
                self.send(Cmd2::Mirror(m));
            }
        });
        if !self.pending_share.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!(
                    "{} file(s) to share - pick the app:",
                    self.pending_share.len()
                ));
                let apps: Vec<String> = if self.messengers.is_empty() {
                    crate::messenger::KNOWN
                        .iter()
                        .map(|m| m.package.to_owned())
                        .collect()
                } else {
                    self.messengers.clone()
                };
                for p in apps {
                    let name = crate::messenger::known(&p).map(|m| m.name).unwrap_or("app");
                    if ui.button(format!("Share into {name}")).clicked() {
                        let files = std::mem::take(&mut self.pending_share);
                        self.send(Cmd2::Share(files, p));
                    }
                }
                if ui.button("Cancel").clicked() {
                    self.pending_share.clear();
                }
            });
        }
        if self.mirror && !self.notes.is_empty() {
            egui::CollapsingHeader::new(format!("Notifications ({})", self.notes.len()))
                .default_open(true)
                .show(ui, |ui| {
                    // (what the dots are, and the switch: MR-M4)
                    super::messages::privacy_banner(ui, &mut self.privacy);
                    egui::ScrollArea::vertical()
                        .id_salt("notes")
                        .max_height(160.0)
                        .show(ui, |ui| {
                            for n in self.notes.clone().iter().rev() {
                                ui.horizontal_wrapped(|ui| {
                                    let app = crate::messenger::known(&n.package)
                                        .map(|m| m.name.to_owned())
                                        .unwrap_or_else(|| n.package.clone());
                                    ui.label(RichText::new(app).weak());
                                    // (privacy mode covers the mirror too:
                                    // the app's name stays - 012-privacy L2)
                                    if self.privacy {
                                        ui.strong("•••");
                                        ui.label("•••");
                                    } else {
                                        ui.strong(&n.title);
                                        ui.label(&n.text);
                                    }
                                    if ui.small_button("Open").clicked() {
                                        self.send(Cmd2::NoteOpen(n.key.clone()));
                                    }
                                    if n.can_reply && ui.small_button("Reply").clicked() {
                                        self.reply_to = Some(n.key.clone());
                                        self.reply_text.clear();
                                    }
                                });
                            }
                        });
                    if let Some(k) = self.reply_to.clone() {
                        ui.horizontal(|ui| {
                            let l = ui.label("Reply:");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.reply_text)
                                    .password(self.privacy)
                                    .desired_width(320.0),
                            )
                            .labelled_by(l.id);
                            if ui
                                .add_enabled(
                                    !self.reply_text.trim().is_empty(),
                                    egui::Button::new("Send reply"),
                                )
                                .clicked()
                            {
                                let t = std::mem::take(&mut self.reply_text);
                                self.send(Cmd2::NoteReply(k, t));
                                self.reply_to = None;
                            }
                            if ui.button("Cancel").clicked() {
                                self.reply_to = None;
                            }
                        });
                    }
                });
        }
    }
}

/// The status line: the way the picture comes and its live numbers -
/// "live - companion H.264, 58 fps", "fast mode (ADB H.264), 60 fps",
/// "screenshots (slow, 3 fps) - because ...". "(slow)" is said only of the
/// screenshots.
pub fn status_line(
    state: LinkState,
    mode: Option<&ModeInfo>,
    fps: f32,
    latency_ms: Option<f32>,
) -> String {
    let nums = |slow: bool| -> String {
        let f = if !fps.is_finite() || fps <= 0.0 {
            String::new()
        } else if fps < 10.0 {
            format!("{fps:.1}").trim_end_matches(".0").to_owned()
        } else {
            format!("{fps:.0}")
        };
        let mut t = String::new();
        if !f.is_empty() {
            t.push_str(&format!("{f} fps"));
        }
        if let Some(l) = latency_ms.filter(|l| l.is_finite() && *l >= 0.0 && !slow) {
            if !t.is_empty() {
                t.push_str(", ");
            }
            t.push_str(&format!("{l:.0} ms"));
        }
        t
    };
    match (state, mode) {
        (LinkState::Streaming, Some(m)) => {
            let n = nums(false);
            let (name, lead) = match m.way {
                Way::CompanionH264 => ("companion H.264", "live \u{2013} "),
                Way::CompanionJpeg => ("companion JPEG", "live \u{2013} "),
                Way::FastH264 => ("fast mode (ADB H.264)", ""),
                Way::Screenshots => ("screenshots", ""),
            };
            if m.way == Way::FastH264 {
                if n.is_empty() {
                    "fast mode (ADB H.264)".into()
                } else {
                    format!("fast mode (ADB H.264), {n}")
                }
            } else if n.is_empty() {
                format!("{lead}{name}")
            } else {
                format!("{lead}{name}, {n}")
            }
        }
        (LinkState::Mirroring, m) => {
            let n = nums(true);
            let mut t = if n.is_empty() {
                "screenshots (slow)".to_owned()
            } else {
                format!("screenshots (slow, {n})")
            };
            if let Some(m) = m.filter(|m| !m.why.is_empty()) {
                t.push_str(&format!(" \u{2013} because {}", m.why));
            }
            t
        }
        (LinkState::Streaming, None) => "live".into(),
        (LinkState::Starting, _) => "connecting\u{2026}".into(),
        (LinkState::WaitingConsent, _) => "allow the screen capture on the phone\u{2026}".into(),
        (LinkState::Reconnecting, _) => "connecting again\u{2026}".into(),
        (LinkState::Declined, _) => "not allowed on the phone".into(),
        (LinkState::Stopped, _) => "stopped".into(),
        (LinkState::Failed, _) => "failed".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// "Remember this" in the fast mode's notice starts unticked, and the
    /// consent starts off: nothing is allowed by itself.
    #[test]
    fn the_fast_mode_consent_defaults_to_off() {
        let p = ScreenPane::default();
        assert!(!p.fast_remember);
        assert!(!p.fast_ok);
        assert!(!p.fast_ask);
    }

    /// The fast mode does not outlive its view: after a stop nothing says it
    /// still runs, so the next view's own notice can come up.
    #[test]
    fn a_stop_forgets_that_the_fast_mode_ran() {
        let (mut p, _rx) = pane(4);
        p.fast = true;
        p.event(LinkEvent::Info(link::LinkInfo {
            fast: true,
            touch: true,
            ..Default::default()
        }));
        assert!(p.info.as_ref().is_some_and(|i| i.fast));
        p.stop();
        assert!(!p.fast);
        assert!(p.info.is_none());
    }

    /// A view whose link's queue holds `cap` commands (nobody takes them
    /// until the test does).
    fn pane(cap: usize) -> (ScreenPane, crossbeam_channel::Receiver<(Instant, Cmd2)>) {
        let (tx, rx) = crossbeam_channel::bounded(cap);
        let p = ScreenPane {
            link: Some(LinkHandle {
                id: 1,
                cmds: tx,
                media: crate::media::Media::new(None),
                repaint: buddy_rt::Repaint::none(),
                cancel: buddy_adb::Cancel::new(),
            }),
            ..Default::default()
        };
        (p, rx)
    }

    /// The link's queue full: keys wait here, in order, are counted for
    /// the view's note, and go first as soon as there is room - none
    /// dropped, none overtaken by a later one.
    #[test]
    fn input_waits_here_in_order_when_the_link_is_full() {
        let (p, rx) = pane(2);
        let typed: Vec<Cmd2> = vec![
            Cmd2::Text("ab".into()),
            Cmd2::Key(67),
            Cmd2::Text("c".into()),
            Cmd2::Enter { shift: false },
            Cmd2::Hid(HidCmd::Report([0; crate::hid::KEYBOARD_REPORT])),
            Cmd2::Text("äö".into()),
        ];
        for c in typed.clone() {
            p.send(c);
        }
        // (two went; the rest wait here: "c", Enter, the report, "äö")
        assert_eq!(p.input_waiting(), 1 + 1 + 1 + 2);
        let mut got: Vec<Cmd2> = Vec::new();
        for _ in 0..10 {
            got.extend(rx.try_iter().map(|x| x.1));
            p.flush_input();
        }
        assert_eq!(got, typed);
        assert_eq!(p.input_waiting(), 0);
        // (what is not input goes as before: never held behind keys)
        p.send(Cmd2::EnterMap(Default::default()));
        assert!(matches!(rx.try_recv(), Ok((_, Cmd2::EnterMap(_)))));
    }

    /// A key kept here goes with the time it was typed: the link's limits
    /// count the wait here too.
    #[test]
    fn input_kept_here_keeps_its_time() {
        let (p, rx) = pane(1);
        p.send(Cmd2::Text("a".into()));
        let t = Instant::now();
        p.send(Cmd2::Text("b".into()));
        std::thread::sleep(std::time::Duration::from_millis(30));
        let _ = rx.try_recv();
        p.flush_input();
        let (at, c) = rx.try_recv().unwrap();
        assert_eq!(c, Cmd2::Text("b".into()));
        assert!(at <= t + std::time::Duration::from_millis(5));
    }

    /// Stopped: what waited here goes with the view.
    #[test]
    fn stop_lets_waiting_input_go() {
        let (mut p, _rx) = pane(1);
        p.send(Cmd2::Text("a".into()));
        p.send(Cmd2::Text("b".into()));
        assert_eq!(p.input_waiting(), 1);
        p.stop();
        assert_eq!(p.input_waiting(), 0);
    }
}
