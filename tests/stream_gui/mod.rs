//! The live view's tests' window: the real App on a headless egui
//! context, every frame's GUI-thread CPU time under a budget (as
//! tests/gui.rs), and the fixture H.264 decoder in OpenH264's place.
#![allow(dead_code)]

#[path = "../common/mod.rs"]
mod common;
pub use common::thread_cpu;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_fake::{BenchScreen, FakeServer};

/// The most CPU time any frame's GUI thread may use (as tests/gui.rs).
pub const FRAME_CPU: Duration = Duration::from_millis(50);

/// This thread's kernel CPU time and its page faults that read from disk
/// so far (Linux; zero elsewhere): a frame stretched by the machine
/// (swapping) is told from one that does too much.
pub fn thread_kernel() -> (Duration, i64) {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: a zeroed rusage to write into, RUSAGE_THREAD is Linux's
        let mut u: libc::rusage = unsafe { std::mem::zeroed() };
        if unsafe { libc::getrusage(libc::RUSAGE_THREAD, &mut u) } == 0 {
            let sys = Duration::new(u.ru_stime.tv_sec as u64, u.ru_stime.tv_usec as u32 * 1000);
            return (sys, u.ru_majflt);
        }
    }
    (Duration::ZERO, 0)
}

/// The CPU time of a fixed piece of work on this thread (the least of
/// `n` tries): how fast this machine runs this thread right now.
pub fn calibration(n: usize) -> Duration {
    (0..n)
        .map(|_| {
            let c = thread_cpu();
            let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
            for i in 0..200_000u64 {
                x = x.rotate_left(5) ^ x.wrapping_mul(0x0100_0000_01b3).wrapping_add(i);
            }
            std::hint::black_box(x);
            thread_cpu().saturating_sub(c)
        })
        .min()
        .unwrap_or_default()
}

pub struct Gui {
    pub ctx: egui::Context,
    pub app: App,
    pub events: Vec<egui::Event>,
    /// [`calibration`] when the window was made.
    pub calibrated: Duration,
    /// The window's size.
    pub size: egui::Vec2,
    /// The last frame's texts that can be seen, and where.
    pub texts: Vec<(String, egui::Rect)>,
}

impl Gui {
    pub fn new(f: &FakeServer) -> Gui {
        let ctx = egui::Context::default();
        let app = App::new(
            &ctx,
            Adb::new(Server::new(f.addr).unwrap()),
            std::env::temp_dir(),
        );
        Gui {
            ctx,
            app,
            events: Vec::new(),
            calibrated: calibration(5),
            size: egui::vec2(1200.0, 800.0),
            texts: Vec::new(),
        }
    }

    pub fn frame(&mut self) {
        let raw = egui::RawInput {
            events: std::mem::take(&mut self.events),
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, self.size)),
            ..Default::default()
        };
        let cpu = thread_cpu();
        let (sys, majflt) = thread_kernel();
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
        let used = thread_cpu().saturating_sub(cpu);
        self.texts.clear();
        for s in &out.shapes {
            if let egui::Shape::Text(t) = &s.shape {
                let r = t.visual_bounding_rect();
                if s.clip_rect.contains(r.center()) {
                    self.texts.push((t.galley.text().to_owned(), r));
                }
            }
        }
        let (sys2, majflt2) = thread_kernel();
        let (kernel, swapped_in) = (sys2.saturating_sub(sys), majflt2 - majflt);
        // (a frame that had to read this thread's own pages back from disk
        // - a machine short of memory swapping it out between frames: the
        // shared sandbox at 91% of its limit took 0.4-0.8 s of kernel time
        // in a frame of 5 ms of work - is judged by the work it did itself,
        // its time outside the kernel; every other frame by all of it, as
        // ever)
        let judged = if swapped_in > 0 {
            used.saturating_sub(kernel)
        } else {
            used
        };
        if judged >= FRAME_CPU {
            // (over the budget: the same fixed work timed again now - a
            // runner that runs this thread slower for a while (macOS, CI
            // run 48631013349: 133 ms, no kernel time it could tell) has
            // its budget stretched by as much as that work is slower now;
            // on a machine running as it did, the factor is 1 and the
            // frame fails as ever)
            let now = calibration(3);
            let factor = (now.as_secs_f64() / self.calibrated.as_secs_f64().max(1e-6)).max(1.0);
            let budget = FRAME_CPU.mul_f64(factor);
            assert!(
                judged < budget,
                "a frame used {used:?} of CPU ({kernel:?} of it in the kernel, {swapped_in} page faults from disk; a fixed work took {now:?} now, {:?} at the start: budget {budget:?})",
                self.calibrated
            );
        }
        std::thread::sleep(Duration::from_millis(15));
    }

    pub fn shows(&self, text: &str) -> bool {
        self.texts.iter().any(|(t, _)| t.contains(text))
    }

    /// A click with the mouse on the button of exactly this label.
    pub fn click(&mut self, label: &str) {
        self.frame();
        self.frame();
        let at = self
            .texts
            .iter()
            .find(|(t, _)| t == label)
            .unwrap_or_else(|| panic!("no {label:?} in {:?}", self.texts))
            .1
            .center();
        self.events.push(egui::Event::PointerMoved(at));
        self.frame();
        for pressed in [true, false] {
            self.events.push(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            self.frame();
        }
    }

    pub fn until(&mut self, limit: Duration, what: &str, mut done: impl FnMut(&App) -> bool) {
        let t = Instant::now();
        while !done(&self.app) {
            assert!(t.elapsed() < limit, "not within {limit:?}: {what}");
            self.frame();
        }
    }

    pub fn for_time(&mut self, d: Duration) {
        let t = Instant::now();
        while t.elapsed() < d {
            self.frame();
        }
    }

    /// The phone opened, the Screen tab shown, the view started (`fast`:
    /// the ADB fast mode, as its notice's button does).
    pub fn start(&mut self, fast: bool) -> axross_android_buddy::jobs::DeviceKey {
        self.until(Duration::from_secs(10), "opened", |a| {
            a.sessions
                .values()
                .next()
                .is_some_and(|s| s.device.is_some())
        });
        let key = self.app.selected.clone().unwrap();
        // (a network phone's question, answered: these tests are about the
        // stream - review net-10 R10-1, the adb layer's gate)
        self.app.wifi.plain_ack.insert(key.serial.clone());
        buddy_adb::gate::set(&key.serial, true);
        let s = self.app.sessions.get_mut(&key).unwrap();
        s.tab = Tab::Screen;
        s.screen.allow_unpinned = true;
        s.screen.fast = fast;
        let dev = s.device.clone().unwrap();
        s.screen.start(&self.app.jobs, &key, &dev);
        key
    }
}

pub fn fixture_decoder() {
    axross_android_buddy::openh264_get::set_for_tests(Arc::new(|| {
        Ok(Box::new(buddy_fake::h264::TestDecoder::default())
            as Box<dyn buddy_media::FrameDecoder>)
    }));
}

pub fn shown_index(app: &App, key: &axross_android_buddy::jobs::DeviceKey) -> Option<usize> {
    let img = app.sessions[key].screen.shown_image.clone()?;
    let (w, h) = (img.size[0] as u32, img.size[1] as u32);
    BenchScreen::read_index(w, h, |x, y| img.pixels[(y * w + x) as usize].r())
}
