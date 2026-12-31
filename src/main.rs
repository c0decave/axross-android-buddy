// (no console window beside the program on Windows)
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::time::Duration;

use axross_android_buddy::detach;
use axross_android_buddy::{App, Window};
use buddy_adb::{Adb, Server};
use buddy_rt::{Limits, Runtime};

/// On Windows the program is a GUI program: its output reaches the
/// terminal it was started from only once it is attached to that
/// terminal's console (`--help`, `--version`, an option's error printed
/// nothing in cmd or PowerShell: 012-ui L4). kernel32 is linked by std.
#[cfg(windows)]
fn attach_console() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(process_id: u32) -> i32;
    }
    // (ATTACH_PARENT_PROCESS: (DWORD)-1)
    // SAFETY: a plain Win32 call with a constant argument; a failure (no
    // parent console) changes nothing
    let _ = unsafe { AttachConsole(u32::MAX) };
}

#[cfg(not(windows))]
fn attach_console() {}

/// An option the program does not know (a typo, `--forground`): said and
/// refused, never ignored (012-ui I9). macOS's old `-psn_...` is let be.
fn unknown_option(args: &[String]) -> Option<&str> {
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "-f" | "--foreground" | "--no-adb-autostart" | "--debug" | "--log-stderr"
            | "--log-paths" | "-V" | "--version" | "-h" | "--help" => {}
            "--log-level" => i += 1,
            a if a.starts_with("--log-level=") || a.starts_with("-psn_") => {}
            a => return Some(a),
        }
        i += 1;
    }
    None
}

fn main() -> eframe::Result<()> {
    // (first, before any thread: SIGUSR1 - the thread dump - goes to diag's
    // own thread only, never to a library's: src/diag.rs)
    axross_android_buddy::diag::early();
    // (macOS: the window's event loop looked at - no menu item takes ⌘Q;
    // tests/macos_menu.rs. First: before the program leaves the terminal)
    #[cfg(target_os = "macos")]
    if std::env::var_os(axross_android_buddy::macos_menu::CHECK_ENV).is_some() {
        match axross_android_buddy::macos_menu::items_with_cmd_q() {
            Ok(n) => {
                println!("menu items with cmd-Q: {n}");
                std::process::exit(if n == 0 { 0 } else { 1 });
            }
            Err(e) => {
                println!("the menu could not be looked at: {e}");
                std::process::exit(2);
            }
        }
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    // (the command line's Fetch APK: it stays in the terminal, never
    // detaches, and has its own options and exit codes - src/fetchcli.rs)
    if args.first().map(String::as_str) == Some("fetch-apk") {
        attach_console();
        std::process::exit(axross_android_buddy::fetchcli::main(&args[1..]));
    }
    if args
        .iter()
        .any(|a| matches!(a.as_str(), "--version" | "-V" | "--help" | "-h"))
        || unknown_option(&args).is_some()
    {
        attach_console();
    }
    if let Some(a) = unknown_option(&args) {
        eprintln!("axross-android-buddy: {a}: not an option (see --help)");
        std::process::exit(2);
    }
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("axross-android-buddy {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "axross-android-buddy {}\n\nUsage: axross-android-buddy [OPTIONS]\n       axross-android-buddy fetch-apk PKG|--install-tool|--sign-in|... (fetch-apk --help)\n\n  -f, --foreground   stay in the terminal (started from one, the program\n                     leaves it and the prompt comes back at once)\n  --no-adb-autostart do not start the ADB server when none runs\n  --debug            log at debug level (stays in the terminal)\n  --log-level LEVEL  error, warn, info (default), debug or trace\n  --log-stderr       the log on standard error too (stays in the terminal)\n  --log-paths        file paths in the log (at trace level only)\n  -h, --help         this text\n  -V, --version\n\nBUDDY_LOG=LEVEL sets the level as --log-level does; BUDDY_FOREGROUND=1\nas --foreground. The log: {} - and crash.log beside it: every start and\npanic, and every thread (its own with stacks) on kill -USR1 <pid> or when the window\nstops answering for 5 s.",
            env!("CARGO_PKG_VERSION"),
            axross_android_buddy::logfile::dir()
                .join(axross_android_buddy::logfile::FILE_NAME)
                .display()
        );
        return Ok(());
    }
    // (the options checked in the terminal, before it is left)
    let log_options = match axross_android_buddy::logfile::Options::from_args(&args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("axross-android-buddy: {e}");
            std::process::exit(2);
        }
    };
    // started from a terminal: the program leaves it (src/detach.rs) - the
    // parent waits for the child's first word only
    #[cfg(unix)]
    if detach::decide(&args, &detach::Context::current()) == detach::Decision::Detach {
        match detach::spawn_and_wait(&args, detach::WAIT) {
            Ok(outcome) => match detach::message(&outcome) {
                None => return Ok(()),
                Some(m) => {
                    eprintln!("axross-android-buddy: {m}");
                    std::process::exit(1);
                }
            },
            Err(e) => {
                eprintln!("axross-android-buddy: could not leave the terminal ({e}); running in it")
            }
        }
    }
    // (the detached child: the pipe its parent waits on)
    let detached = detach::take_marker();
    if args.iter().any(|a| a == "--no-adb-autostart") {
        axross_android_buddy::adbstart::turn_off_for_run();
    }
    // (the log first: what follows is in it)
    if let Err(e) = axross_android_buddy::logfile::init(log_options) {
        eprintln!("axross-android-buddy: no log ({e})");
    }
    if detached {
        log::info!("detached from the terminal");
    }
    // (this program as it was found, for the update; what an update left)
    let install = axross_android_buddy::update::Install::current();
    if install.why_not().is_none() {
        axross_android_buddy::update::cleanup(&install.exe);
    }
    // (before the window: where the ADB server is, the home folder - no
    // I/O is left for the first frame)
    let server = match Server::from_env() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("axross-android-buddy: {e}; using 127.0.0.1:5037");
            log::warn!("{e}; using 127.0.0.1:5037");
            Server::default()
        }
    };
    // the job runtime, outside the window: its panics are reported by place
    // only (SPEC 8.6), and it is joined after the window closed (9.7)
    buddy_rt::thread::install_panic_hook(buddy_rt::thread::PanicReport::Quiet);
    // (every thread of the job runtime is one of ours: a thread dump may take
    // its stack - src/diag.rs)
    buddy_rt::thread::set_start_hook(axross_android_buddy::diag::register_thread);
    // crash.log beside the log: a line for this start, every panic (its
    // place and stack, never its text), a dump of every thread on kill
    // -USR1 and when the window stops answering (src/diag.rs; the log
    // itself stays logfile's)
    {
        let mut diag = axross_android_buddy::diag::Config::new(
            "axross-android-buddy",
            env!("CARGO_PKG_VERSION"),
        );
        diag.dir = Some(axross_android_buddy::logfile::dir());
        diag.logger = false;
        diag.panic_text = false;
        axross_android_buddy::diag::init(diag);
    }
    let rt = match Runtime::start(Limits::default(), None) {
        Ok(rt) => {
            axross_android_buddy::jobs::use_runtime(&rt);
            Some(rt)
        }
        Err(e) => {
            // (each window then starts its own, or says that work fails)
            eprintln!("axross-android-buddy: the job runtime did not start: {e}");
            log::error!("the job runtime did not start: {e}");
            None
        }
    };
    let home = dirs::home_dir().unwrap_or_else(|| std::path::PathBuf::from("/"));
    let settings = axross_android_buddy::settings::load();
    let native = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("axross-android-buddy")
            .with_app_id("axross-android-buddy")
            .with_icon(std::sync::Arc::new({
                let (rgba, width, height) = axross_android_buddy::theme::app_icon();
                egui::IconData {
                    rgba,
                    width,
                    height,
                }
            }))
            .with_inner_size(settings.window.unwrap_or([1200.0, 780.0]))
            .with_min_inner_size([
                axross_android_buddy::theme::MIN_WINDOW.x,
                axross_android_buddy::theme::MIN_WINDOW.y,
            ])
            .with_drag_and_drop(true),
        // (macOS: no default app menu - its Quit took ⌘Q past the question
        // asked while a change is written; src/macos_menu.rs)
        event_loop_builder: axross_android_buddy::macos_menu::event_loop_hook(),
        ..Default::default()
    };
    log::info!("the window opens");
    let result = eframe::run_native(
        "axross-android-buddy",
        native,
        Box::new(move |cc| {
            // (the window is made: a parent waiting in the terminal ends)
            detach::report_started();
            // (the GUI-stall watchdog asks for a frame this way)
            let ctx = cc.egui_ctx.clone();
            axross_android_buddy::diag::set_waker(move || ctx.request_repaint());
            let mut app = App::with_settings(&cc.egui_ctx, Adb::new(server), home, settings);
            app.clip.provider = Some(Box::new(
                axross_android_buddy::clipboard::host::System::default(),
            ));
            // (the local cache with the system's keyring: docs/CACHE.md -
            // nothing is opened here, the workers do)
            app.cache = axross_android_buddy::cache::system();
            // the custom themes are read by a worker (review 3, N3-L6)
            axross_android_buddy::ui::appearance::reload(&mut app);
            // the question at the first start, or the daily check (with
            // consent only)
            axross_android_buddy::ui::update::at_start(&mut app, install);
            Ok(Box::new(Window { app }))
        }),
    );
    // (the window is gone: a slow end is no stall)
    axross_android_buddy::diag::gui_closed();
    match &result {
        Ok(()) => log::info!("the window closed"),
        Err(e) => {
            log::error!("the window did not open: {e}");
            // (a parent waiting in the terminal prints it)
            detach::report_failed(&e.to_string());
        }
    }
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
    // "Restart now" after an update: the new program, with these arguments
    if let Some(exe) = axross_android_buddy::update::restart_requested()
        && let Err(e) = axross_android_buddy::update::restart(exe, &args)
    {
        log::error!("update: the new program did not start: {e}");
        eprintln!("axross-android-buddy: the new program did not start: {e}");
    }
    result
}
