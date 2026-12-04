//! The live view's tests' window: the real App on a headless egui
//! context, every frame's GUI-thread CPU time under a budget (as
//! tests/gui.rs), and the fixture H.264 decoder in OpenH264's place.
#![allow(dead_code)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_fake::{BenchScreen, FakeServer};

/// The most CPU time any frame's GUI thread may use (as tests/gui.rs).
pub const FRAME_CPU: Duration = Duration::from_millis(50);

pub fn thread_cpu() -> Duration {
    #[cfg(unix)]
    {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: a valid timespec to write into, a clock id libc defines
        if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) } == 0 {
            return Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32);
        }
    }
    Duration::ZERO
}

pub struct Gui {
    pub ctx: egui::Context,
    pub app: App,
    pub events: Vec<egui::Event>,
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
        }
    }

    pub fn frame(&mut self) {
        let raw = egui::RawInput {
            events: std::mem::take(&mut self.events),
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        };
        let cpu = thread_cpu();
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
        let used = thread_cpu().saturating_sub(cpu);
        assert!(used < FRAME_CPU, "a frame used {used:?} of CPU");
        std::thread::sleep(Duration::from_millis(15));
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
