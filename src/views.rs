//! scrcpy-style views of their own, each in a window of its own (SPEC
//! roadmap 13): a phone's **camera** (Android 12+, as scrcpy's
//! `--video-source=camera`) and **one app on a display of its own**
//! (Android 10+, as scrcpy's `--new-display --start-app`). Each view is one
//! session of the ADB fast mode's helper (crate::fastmode: pushed, pinned,
//! run with the shell's rights - the user's explicit choice, said before it
//! starts and while it runs) with its own H.264 stream, decoder and input;
//! a HID keyboard and gamepad (crate::hid) go through the same session.
//!
//! The worker here owns the session: the window only sends commands
//! (never waiting) and reads what the worker publishes. Closing the
//! window, a lost connection or the program's end ends the session: the
//! helper closes the camera, removes the app's display and the HID
//! devices, and exits.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use buddy_adb::Cancel;
use buddy_device::Device;
use buddy_rt::{Repaint, Watch};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, bounded};

use crate::fastmode::{FastParams, FastSession, Source, wire};
use crate::jobs::Jobs;
use crate::link::TouchPhase;
use crate::media::Media;

/// What a view shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewKind {
    Camera,
    App,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Starting,
    Live,
    /// Ended, and why ("" when the user closed it).
    Ended(String),
}

/// What the worker publishes for the window.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ViewInfo {
    pub phase: Phase,
    /// HELLO's capabilities (crate::fastmode::wire::CAP_*).
    pub caps: u16,
    /// The phone's cameras (a camera's view).
    pub cameras: Vec<wire::Camera>,
    /// What is shown: the camera's id, or the app's display id and package.
    pub source: Option<wire::Source>,
    /// The stream's size.
    pub size: Option<(u32, u32)>,
    /// The HID keyboard and gamepad are open on the phone.
    pub keyboard: bool,
    pub gamepad: bool,
    /// The last thing the helper could not do (said, never logged).
    pub notice: Option<String>,
    /// How the helper got onto the phone (crate::helper_source).
    pub helper: Option<crate::helper_source::HelperWay>,
}

impl ViewInfo {
    pub fn has(&self, cap: u16) -> bool {
        self.caps & cap != 0
    }
}

/// What the window asks for (never waits: a full queue drops it).
#[derive(Clone, Debug, PartialEq)]
pub enum ViewCmd {
    /// A touch as it happens; x, y fractions of the picture.
    Touch(TouchPhase, f32, f32),
    /// The wheel at x, y: amounts in Android's units times 128.
    Scroll(f32, f32, i16, i16),
    /// An Android key code, pressed and let go.
    Key(u32),
    Text(String),
    /// Another camera, another size (0, 0: the helper picks by max_size).
    Camera(String, u16, u16),
    /// The HID keyboard on or off, and its reports.
    Keyboard(bool),
    KeyReport([u8; crate::hid::KEYBOARD_REPORT]),
    /// This computer's gamepad as the phone's, on or off.
    Gamepad(bool),
}

/// A running view: its commands, pictures and state.
pub struct ViewHandle {
    pub kind: ViewKind,
    pub cmds: Sender<ViewCmd>,
    pub media: Media,
    pub info: Watch<ViewInfo>,
    pub repaint: Repaint,
    pub cancel: Cancel,
}

impl ViewHandle {
    pub fn send(&self, c: ViewCmd) -> bool {
        self.cmds.try_send(c).is_ok()
    }

    pub fn stop(&self) {
        self.cancel.cancel();
    }
}

impl Drop for ViewHandle {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// Starts a view on a worker: the fast mode's helper with `params` (its
/// source a camera or an app).
pub fn start(jobs: &Jobs, dev: Device, params: FastParams) -> ViewHandle {
    let kind = match params.source {
        Source::Camera { .. } => ViewKind::Camera,
        _ => ViewKind::App,
    };
    let (tx, rx) = bounded(512);
    let cancel = Cancel::new();
    let j = jobs.clone();
    let repaint = Repaint::new(move || j.repaint_once());
    let media = Media::new(Some(repaint.clone()));
    let info = Watch::new(ViewInfo::default(), Some(repaint.clone()));
    let (m2, i2, c2) = (media.clone(), info.clone(), cancel.clone());
    jobs.spawn("view", move |_| {
        let why = run(&dev, params, &m2, &i2, &rx, &c2);
        i2.update(|v| ViewInfo {
            phase: Phase::Ended(why.clone()),
            keyboard: false,
            gamepad: false,
            ..v.clone()
        });
    });
    ViewHandle {
        kind,
        cmds: tx,
        media,
        info,
        repaint,
        cancel,
    }
}

/// The view's session, until it ends: why ("" when it was closed).
// gui-worker: the view's own worker (start() spawns it)
fn run(
    dev: &Device,
    params: FastParams,
    media: &Media,
    info: &Watch<ViewInfo>,
    cmds: &Receiver<ViewCmd>,
    cancel: &Cancel,
) -> String {
    if !buddy_media::h264_ready() {
        return "this view needs H.264: turn on OpenH264 in the Screen tab first".into();
    }
    // (from the companion's APK when it checks out; the jar only when it is
    // pushed: crate::helper_source)
    let jar = || {
        crate::companion_update::phone_jar(dev, "mirror", cancel).or_else(crate::fastmode::find_jar)
    };
    let fs = match crate::fastmode::start(dev, &jar, params, cancel) {
        Ok(f) => f,
        Err(e) => return e.msg,
    };
    let on = Arc::new(AtomicBool::new(true));
    if let Err(e) =
        crate::media::spawn_decoder(media.clone(), fs.media.clone(), fs.gate.clone(), on.clone())
    {
        return format!("no decoder thread: {e}");
    }
    info.update(|v| ViewInfo {
        phase: Phase::Live,
        caps: fs.hello.caps,
        helper: Some(fs.way.clone()),
        ..v.clone()
    });
    let mut s = Session {
        fs,
        info,
        touch_down: false,
        pad_stop: None,
        want_pad: false,
        stale: false,
        alive_at: None,
        said_silent: 0,
        said_late: false,
        serial: dev.t.serial.clone(),
    };
    let why = s.run(media, cmds, cancel);
    on.store(false, Ordering::Release);
    s.stop_pad();
    // (the session ends when it goes: BYE, the socket shut, the jar gone)
    drop(s);
    why
}

/// What the helper said last: its cameras, its source, the stream's size.
type Seen = (
    Option<Vec<wire::Camera>>,
    Option<wire::Source>,
    Option<(u32, u32)>,
);

struct Session<'a> {
    fs: FastSession,
    info: &'a Watch<ViewInfo>,
    touch_down: bool,
    /// The gamepad's pump runs (its stop).
    pad_stop: Option<Arc<AtomicBool>>,
    want_pad: bool,
    /// The helper went quiet (the heartbeat, review 020-robustness M1):
    /// the picture is stale, input is dropped and said.
    stale: bool,
    /// When the heartbeat's last PING went.
    alive_at: Option<Instant>,
    /// The silence last said (whole seconds).
    said_silent: u64,
    /// Said that input reaches the phone too late.
    said_late: bool,
    /// The phone's transport: its link's factor stretches the heartbeat's
    /// times (review net-1 N5).
    serial: String,
}

impl Session<'_> {
    // gui-worker: the view's worker
    fn run(&mut self, media: &Media, cmds: &Receiver<ViewCmd>, cancel: &Cancel) -> String {
        let mut seen: Seen = (None, None, None);
        loop {
            if cancel.is_cancelled() {
                return String::new();
            }
            match cmds.recv_timeout(Duration::from_millis(30)) {
                Ok(c) => {
                    self.cmd(c);
                    // (what else waits, without waiting again)
                    while let Ok(c) = cmds.try_recv() {
                        self.cmd(c);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return String::new(),
            }
            if !self.fs.is_open() {
                return self.fs.reason();
            }
            if let Some(why) = media.h264_broken.get().as_ref().clone() {
                return format!("H.264 could not be decoded here ({why})");
            }
            if self.fs.gate.take_key_request() && !self.fs.send(&wire::Control::Keyframe) {
                log::debug!(
                    "view: a key frame asked for, not sent (the helper is behind): asked again"
                );
            }
            if let Some(why) = self.heartbeat() {
                return why;
            }
            self.clock();
            // what the helper said, published when it changed
            let cams = self.fs.cameras.lock().unwrap().clone();
            let src = self.fs.source.lock().unwrap().clone();
            let size = self.fs.format.lock().unwrap().map(|f| (f.width, f.height));
            if (&cams, &src, &size) != (&seen.0, &seen.1, &seen.2) {
                seen = (cams.clone(), src.clone(), size);
                self.info.update(|v| ViewInfo {
                    cameras: cams.clone().unwrap_or_default(),
                    source: src.clone(),
                    size,
                    ..v.clone()
                });
            }
            let hid: Vec<(u16, bool)> = self.fs.hid.try_iter().collect();
            for (id, open) in hid {
                if id == crate::hid::GAMEPAD_ID {
                    if open && self.want_pad && self.pad_stop.is_none() {
                        self.start_pad();
                    } else if !open {
                        self.stop_pad();
                    }
                }
                let pad_on = self.pad_stop.is_some();
                self.info.update(|v| {
                    let mut v = v.clone();
                    match id {
                        crate::hid::KEYBOARD_ID => v.keyboard = open,
                        crate::hid::GAMEPAD_ID => v.gamepad = open && pad_on,
                        _ => {}
                    }
                    v
                });
            }
            let errors: Vec<String> = self.fs.errors.try_iter().collect();
            if let Some(e) = errors.last() {
                let e = e.clone();
                self.info.update(|v| ViewInfo {
                    notice: Some(e.clone()),
                    ..v.clone()
                });
            }
        }
    }

    /// Keeps the helper's clock measured (input deadlines are written in
    /// it) and says when input reaches the phone too late.
    // gui-worker: the view's worker
    fn clock(&mut self) {
        self.fs.keep_clock();
        if self.fs.input_late() == self.said_late {
            return;
        }
        self.said_late = !self.said_late;
        let said = crate::nextstep::Msg::InputLate.with_next();
        let late = self.said_late;
        self.info.update(|v| ViewInfo {
            notice: match late {
                true => Some(said.clone()),
                // (only this notice is taken back)
                false => v.notice.clone().filter(|n| *n != said),
            },
            ..v.clone()
        });
    }

    /// The heartbeat (review 020-robustness M1), as the fast mode's (and
    /// the companion's live view's, chaos BUG-06/BUG-15): a quiet helper
    /// is asked; unanswered, the picture is stale (said in the window,
    /// input dropped and what was queued for the phone too); still quiet,
    /// the view ends (Some: why).
    // gui-worker: the view's worker
    fn heartbeat(&mut self) -> Option<String> {
        use crate::link::{HELPER_GIVE_UP, HELPER_PING_AFTER, HELPER_STALE_AFTER};
        if !self.fs.has(wire::CAP_CLOCK) {
            // (a helper that answers no PING: a still picture is no sign)
            return None;
        }
        let silent = self.fs.silent_for();
        let f = buddy_adb::ctl::link_factor(&self.serial);
        let (ping_after, give_up, stale_after) = (
            buddy_adb::ctl::stretch(HELPER_PING_AFTER, f),
            buddy_adb::ctl::stretch(HELPER_GIVE_UP, f),
            buddy_adb::ctl::stretch(HELPER_STALE_AFTER, f),
        );
        if silent >= ping_after && self.alive_at.is_none_or(|t| t.elapsed() >= ping_after) {
            self.alive_at = Some(Instant::now());
            self.fs
                .send(&wire::Control::Ping(crate::fastmode::PING_ALIVE));
        }
        if silent >= give_up {
            self.fs.drop_queued();
            log::info!(
                "view: no answer from the helper for {} s: ended",
                silent.as_secs()
            );
            return Some("no answer from the phone".into());
        }
        if silent >= stale_after {
            self.fs.drop_queued();
            let secs = silent.as_secs();
            if !self.stale || secs != self.said_silent {
                if !self.stale {
                    log::info!("view: the heartbeat went unanswered ({secs} s silent)");
                }
                self.stale = true;
                self.said_silent = secs;
                let n = format!(
                    "no answer from the phone for {secs} s: the picture is stale, input is paused"
                );
                self.info.update(|v| ViewInfo {
                    notice: Some(n.clone()),
                    ..v.clone()
                });
            }
        } else if self.stale {
            log::info!("view: the phone answers again");
            self.stale = false;
            self.info.update(|v| ViewInfo {
                notice: None,
                ..v.clone()
            });
        }
        None
    }

    // gui-worker: the view's worker
    fn cmd(&mut self, c: ViewCmd) {
        // (input made while the phone does not answer is never done late,
        // on whatever the phone shows by then - review 020-robustness M1)
        if self.stale
            && matches!(
                c,
                ViewCmd::Touch(..)
                    | ViewCmd::Scroll(..)
                    | ViewCmd::Key(_)
                    | ViewCmd::Text(_)
                    | ViewCmd::KeyReport(_)
            )
        {
            self.info.update(|v| ViewInfo {
                notice: Some("input paused: the phone does not answer - not done".into()),
                ..v.clone()
            });
            return;
        }
        use wire::{Control, Touch, frac};
        let fs = &self.fs;
        match c {
            ViewCmd::Touch(phase, x, y) => {
                let action = match phase {
                    TouchPhase::Down => Touch::Down,
                    TouchPhase::Move => Touch::Move,
                    TouchPhase::Up => Touch::Up,
                    TouchPhase::Cancel => Touch::Cancel,
                };
                if phase == TouchPhase::Down {
                    self.touch_down = true;
                } else if !self.touch_down {
                    return;
                }
                if matches!(phase, TouchPhase::Up | TouchPhase::Cancel) {
                    self.touch_down = false;
                }
                fs.send(&Control::Touch {
                    action,
                    pointer: 0,
                    x: frac(x),
                    y: frac(y),
                    pressure: if action == Touch::Up { 0 } else { u16::MAX },
                });
            }
            ViewCmd::Scroll(x, y, h, v) => {
                fs.send(&Control::Scroll {
                    x: frac(x),
                    y: frac(y),
                    h,
                    v,
                });
            }
            ViewCmd::Key(code) => {
                for down in [true, false] {
                    fs.send(&Control::Key {
                        down,
                        code,
                        repeat: 0,
                        meta: 0,
                    });
                }
            }
            ViewCmd::Text(t) => {
                fs.send(&Control::Text(t));
            }
            ViewCmd::Camera(id, width, height) => {
                if wire::camera_id_ok(&id) {
                    fs.send(&Control::Camera { id, width, height });
                }
            }
            ViewCmd::Keyboard(on) => {
                fs.send(&if on {
                    Control::HidOpen {
                        id: crate::hid::KEYBOARD_ID,
                        kind: crate::hid::KEYBOARD,
                    }
                } else {
                    Control::HidClose(crate::hid::KEYBOARD_ID)
                });
            }
            ViewCmd::KeyReport(r) => {
                fs.send(&Control::HidInput {
                    id: crate::hid::KEYBOARD_ID,
                    report: r.to_vec(),
                });
            }
            ViewCmd::Gamepad(on) => {
                self.want_pad = on;
                if on {
                    fs.send(&Control::HidOpen {
                        id: crate::hid::GAMEPAD_ID,
                        kind: crate::hid::GAMEPAD,
                    });
                } else {
                    self.stop_pad();
                    self.fs.send(&Control::HidClose(crate::hid::GAMEPAD_ID));
                }
            }
        }
    }

    fn start_pad(&mut self) {
        let stop = Arc::new(AtomicBool::new(false));
        match crate::gamepad::pump(self.fs.sender(), crate::hid::GAMEPAD_ID, stop.clone()) {
            Ok(()) => self.pad_stop = Some(stop),
            Err(e) => {
                self.fs
                    .send(&wire::Control::HidClose(crate::hid::GAMEPAD_ID));
                self.info.update(|v| ViewInfo {
                    notice: Some(e.clone()),
                    ..v.clone()
                });
            }
        }
    }

    fn stop_pad(&mut self) {
        if let Some(s) = self.pad_stop.take() {
            s.store(true, Ordering::Release);
        }
    }
}

/// How long a view's start may take before the window says so (the helper
/// is pushed, checked and started: a few seconds over USB).
pub const START_SLOW: Duration = Duration::from_secs(8);

/// The time a view started (for the window's "still starting" line).
pub fn slow(since: Instant) -> bool {
    since.elapsed() > START_SLOW
}
