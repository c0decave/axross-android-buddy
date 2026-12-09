//! Quit's keys (the amp quit-menu review, L1, holds here too): exactly
//! Ctrl+Q (⌘Q on macOS) quits - asked first while a change is written.
//! egui's own Quit keys are off: they closed the window on Ctrl+Q,
//! Ctrl+Shift+Q and Ctrl+Alt+Q past that question, and Ctrl+Alt+Q is
//! also how "@" is typed on a German keyboard under Windows (Left Ctrl +
//! Left Alt + Q; a real AltGr arrives from winit with no modifiers).
//! Ctrl+Shift+Q and Ctrl+Alt+Q are neither a quit nor a question.

use axross_android_buddy::App;
use buddy_adb::{Adb, Server};
use buddy_fake::FakeServer;
use egui::{Key, Modifiers};

/// The window, frame by frame (egui's context run directly, no GPU).
struct W {
    ctx: egui::Context,
    app: App,
    _f: FakeServer,
}

impl W {
    fn new() -> W {
        let f = FakeServer::start();
        let ctx = egui::Context::default();
        let app = App::new(
            &ctx,
            Adb::new(Server::new(f.addr).unwrap()),
            std::env::temp_dir(),
        );
        let mut w = W { ctx, app, _f: f };
        for _ in 0..3 {
            w.frame(Vec::new());
        }
        w
    }

    /// One frame with `events`: whether it asked the window to close.
    fn frame(&mut self, events: Vec<egui::Event>) -> bool {
        let raw = egui::RawInput {
            events,
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        };
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
        out.viewport_output.values().any(|v| {
            v.commands
                .iter()
                .any(|c| matches!(c, egui::ViewportCommand::Close))
        })
    }

    /// Q pressed and let go with `modifiers` (a frame each, then two more):
    /// whether a frame asked the window to close.
    fn q(&mut self, modifiers: Modifiers) -> bool {
        let key = |pressed| egui::Event::Key {
            key: Key::Q,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        };
        let mut closed = self.frame(vec![key(true)]);
        closed |= self.frame(vec![key(false)]);
        closed |= self.frame(Vec::new());
        closed | self.frame(Vec::new())
    }
}

#[test]
fn ctrl_shift_q_and_ctrl_alt_q_are_not_quit() {
    let mut w = W::new();
    for (what, m) in [
        ("Ctrl+Shift+Q", Modifiers::COMMAND | Modifiers::SHIFT),
        ("Ctrl+Alt+Q", Modifiers::COMMAND | Modifiers::ALT),
        (
            "Ctrl+Alt+Shift+Q",
            Modifiers::COMMAND | Modifiers::ALT | Modifiers::SHIFT,
        ),
    ] {
        assert!(!w.q(m), "{what} closed the window");
        assert!(!w.app.quit_ask, "{what} asked to quit");
    }
    // Ctrl+Q itself: the window closes (nothing is being written)
    assert!(w.q(Modifiers::COMMAND), "Ctrl+Q closed nothing");
}

#[test]
fn ctrl_q_while_a_change_is_written_asks_first() {
    let mut w = W::new();
    // (a change that quitting would cut off: a system CA's, say)
    let guard = w.app.jobs.critical_guard();
    assert!(w.app.busy());
    for m in [
        Modifiers::COMMAND,
        Modifiers::COMMAND | Modifiers::SHIFT,
        Modifiers::COMMAND | Modifiers::ALT,
    ] {
        assert!(!w.q(m), "{m:?} closed the window while a change is written");
    }
    assert!(w.app.quit_ask, "Ctrl+Q did not ask");
    drop(guard);
}
