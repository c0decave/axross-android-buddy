// (no console window beside the program on Windows)
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::time::Duration;

use axross_android_buddy::{App, Window};
use buddy_adb::{Adb, Server};
use buddy_rt::{Limits, Runtime};

fn main() -> eframe::Result<()> {
    if std::env::args().any(|a| a == "--version" || a == "-V") {
        println!("axross-android-buddy {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    // (before the window: where the ADB server is, the home folder - no
    // I/O is left for the first frame)
    let server = match Server::from_env() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("axross-android-buddy: {e}; using 127.0.0.1:5037");
            Server::default()
        }
    };
    // the job runtime, outside the window: its panics are reported by place
    // only (SPEC 8.6), and it is joined after the window closed (9.7)
    buddy_rt::thread::install_panic_hook(buddy_rt::thread::PanicReport::Quiet);
    let rt = match Runtime::start(Limits::default(), None) {
        Ok(rt) => {
            axross_android_buddy::jobs::use_runtime(&rt);
            Some(rt)
        }
        Err(e) => {
            // (each window then starts its own, or says that work fails)
            eprintln!("axross-android-buddy: the job runtime did not start: {e}");
            None
        }
    };
    let home = dirs::home_dir().unwrap_or_else(|| std::path::PathBuf::from("/"));
    let settings = axross_android_buddy::settings::load();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("axross-android-buddy")
            .with_app_id("axross-android-buddy")
            .with_inner_size(settings.window.unwrap_or([1200.0, 780.0]))
            .with_min_inner_size([720.0, 480.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };
    let result = eframe::run_native(
        "axross-android-buddy",
        options,
        Box::new(move |cc| {
            let mut app = App::with_settings(&cc.egui_ctx, Adb::new(server), home, settings);
            // the custom themes are read by a worker (review 3, N3-L6)
            axross_android_buddy::ui::appearance::reload(&mut app);
            Ok(Box::new(Window { app }))
        }),
    );
    if let Some(rt) = rt {
        // (the window's on_exit began the shutdown; a worker not done in
        // 2 s is left to the process exit)
        let report = rt.shutdown_and_join(Duration::from_secs(2));
        if cfg!(debug_assertions) && !report.clean() {
            eprintln!(
                "axross-android-buddy: left running at exit: {:?}",
                report.left
            );
        }
    }
    result
}
