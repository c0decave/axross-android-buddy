//! Starting the ADB server (src/adbstart.rs) against the fake adb program
//! (crates/buddy-fake's fake-adb: `start-server` starts a fake server on
//! ANDROID_ADB_SERVER_PORT) - a process of its own: these tests set
//! process-wide variables, so they run one after the other.
//!
//! Every case: a server already running, none running and an adb found, a
//! program that hangs, none found, an older server, the setting off, no
//! shell - and the window's time budget while the start runs.

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::adbstart::{self, Config, Note, Outcome, Shared, Starter};
use buddy_adb::{Adb, Cancel, Server};
use buddy_fake::FakeServer;

static SERIAL: Mutex<()> = Mutex::new(());

fn fake_adb_binary() -> PathBuf {
    static BIN: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    BIN.get_or_init(|| {
        // build it here, so `cargo test --test adb_autostart` works alone
        // (a test binary cannot name another package's binary); cargo says
        // where the program is
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let mut c = std::process::Command::new(cargo);
        c.args([
            "build",
            "-q",
            "-p",
            "buddy-fake",
            "--bin",
            "fake-adb",
            "--message-format=json",
        ]);
        let exe = std::env::current_exe().unwrap();
        if exe.components().any(|p| p.as_os_str() == "release") {
            c.arg("--release");
        }
        let out = c.output().expect("cargo build of the fake adb");
        assert!(
            out.status.success(),
            "building buddy-fake's fake-adb failed"
        );
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .filter_map(|v| v["executable"].as_str().map(PathBuf::from))
            .find(|p| p.file_stem().is_some_and(|n| n == "fake-adb"))
            .expect("cargo did not name the fake adb")
    })
    .clone()
}

/// A folder of its own with a copy of the fake adb in it.
struct Fake {
    dir: PathBuf,
    adb: PathBuf,
}

impl Fake {
    fn new(tag: &str, mode: &str) -> Fake {
        let dir =
            buddy_fake::scratch::shared(format!("buddy-adbstart-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = fake_adb_binary();
        let adb = dir.join(src.file_name().unwrap());
        std::fs::copy(&src, &adb).unwrap();
        std::fs::write(dir.join("fake-adb.mode"), mode).unwrap();
        Fake { dir, adb }
    }

    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.join("fake-adb.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        // (the server it started ends; then the folder goes)
        let _ = std::fs::write(self.dir.join("fake-adb.stop"), "");
        std::thread::sleep(Duration::from_millis(400));
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn free_port() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

fn server_on(port: u16) -> Server {
    Server::new(format!("127.0.0.1:{port}").parse().unwrap()).unwrap()
}

/// No adb anywhere but where a test puts it; takes the lock.
fn clean_env() -> std::sync::MutexGuard<'static, ()> {
    let g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    // (before PATH is emptied: the build needs the toolchain)
    let _ = fake_adb_binary();
    let empty = buddy_fake::scratch::shared(format!("buddy-adbstart-empty-{}", std::process::id()));
    std::fs::create_dir_all(&empty).unwrap();
    // SAFETY: tests of this file run one at a time (the lock above), and
    // nothing else of this process reads the environment meanwhile
    unsafe {
        std::env::set_var("PATH", &empty);
        std::env::set_var("HOME", &empty);
        std::env::set_var("USERPROFILE", &empty);
        for v in [
            "ANDROID_HOME",
            "ANDROID_SDK_ROOT",
            "BUDDY_ADB",
            "ADB_SERVER_SOCKET",
            "ANDROID_ADB_SERVER_PORT",
        ] {
            std::env::remove_var(v);
        }
    }
    g
}

fn cfg(path: Option<&Path>) -> Config {
    Config {
        enabled: true,
        path: path.map(Path::to_path_buf),
        generation: 0,
    }
}

const SHORT: Duration = Duration::from_secs(5);

#[test]
fn a_running_server_is_left_alone() {
    let _g = clean_env();
    let f = Fake::new("running", "");
    let s = FakeServer::start();
    let out = adbstart::ensure(
        &Server::new(s.addr).unwrap(),
        &cfg(Some(&f.adb)),
        &Cancel::new(),
        SHORT,
    );
    assert_eq!(out, Outcome::Running(0x29));
    assert!(f.calls().is_empty(), "adb was run: {:?}", f.calls());
}

#[test]
fn none_running_adb_found_is_started_once_and_answers() {
    let _g = clean_env();
    // noisy: its own output must not matter
    let f = Fake::new("start", "noisy");
    let port = free_port();
    let server = server_on(port);
    let out = adbstart::ensure(&server, &cfg(Some(&f.adb)), &Cancel::new(), SHORT);
    assert!(matches!(out, Outcome::Started(0x29)), "{out:?}");
    assert_eq!(f.calls(), vec![format!("start-server port={port}")]);
    // buddy connects as usual
    let adb = Adb::new(server.clone());
    assert_eq!(
        adb.version(&buddy_adb::Ctl::timeout(Duration::from_secs(2)))
            .unwrap(),
        0x29
    );
    // a second look finds it running: not started again
    let out = adbstart::ensure(&server, &cfg(Some(&f.adb)), &Cancel::new(), SHORT);
    assert_eq!(out, Outcome::Running(0x29));
    assert_eq!(f.calls().len(), 1);
}

#[test]
fn found_by_the_environment_not_only_the_setting() {
    let _g = clean_env();
    let f = Fake::new("env", "");
    // SAFETY: see clean_env
    unsafe { std::env::set_var("BUDDY_ADB", &f.adb) };
    let port = free_port();
    let out = adbstart::ensure(&server_on(port), &cfg(None), &Cancel::new(), SHORT);
    assert!(matches!(out, Outcome::Started(_)), "{out:?}");
    assert_eq!(f.calls().len(), 1);
}

#[test]
fn a_hanging_adb_hits_the_deadline_and_is_stopped() {
    let _g = clean_env();
    let f = Fake::new("hang", "hang");
    let t = Instant::now();
    let out = adbstart::ensure(
        &server_on(free_port()),
        &cfg(Some(&f.adb)),
        &Cancel::new(),
        Duration::from_secs(1),
    );
    let took = t.elapsed();
    match out {
        Outcome::Failed(why) => assert!(why.contains("did not finish"), "{why}"),
        o => panic!("{o:?}"),
    }
    assert!(took < Duration::from_secs(8), "{took:?}");
    assert_eq!(f.calls().len(), 1);
}

#[test]
fn cancel_ends_the_wait_at_once() {
    let _g = clean_env();
    let f = Fake::new("cancel", "hang");
    let cancel = Cancel::new();
    let c2 = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        c2.cancel();
    });
    let t = Instant::now();
    let out = adbstart::ensure(&server_on(free_port()), &cfg(Some(&f.adb)), &cancel, SHORT);
    assert_eq!(out, Outcome::Cancelled);
    // (a refused connect takes about 2 s on Windows: the probe comes first)
    assert!(t.elapsed() < Duration::from_secs(8), "{:?}", t.elapsed());
}

#[test]
fn a_failing_adb_says_so_and_a_silent_one_too() {
    let _g = clean_env();
    let f = Fake::new("fail", "fail");
    let out = adbstart::ensure(
        &server_on(free_port()),
        &cfg(Some(&f.adb)),
        &Cancel::new(),
        SHORT,
    );
    assert!(
        matches!(&out, Outcome::Failed(w) if w.contains("code 1")),
        "{out:?}"
    );
    let f = Fake::new("silent", "silent");
    let out = adbstart::ensure(
        &server_on(free_port()),
        &cfg(Some(&f.adb)),
        &Cancel::new(),
        Duration::from_secs(3),
    );
    assert!(
        matches!(&out, Outcome::Failed(w) if w.contains("nothing answers")),
        "{out:?}"
    );
}

#[test]
fn no_adb_found_says_where_it_looked_and_how_to_install() {
    let _g = clean_env();
    if adbstart::locate(None).is_some() {
        eprintln!("an adb is installed in a fixed place of this system: skipped");
        return;
    }
    // (a path that is no file is no adb either)
    let gone = buddy_fake::scratch::shared("buddy-no-such-adb");
    let out = adbstart::ensure(
        &server_on(free_port()),
        &cfg(Some(&gone)),
        &Cancel::new(),
        SHORT,
    );
    assert_eq!(out, Outcome::NotFound);
    let t = adbstart::not_found_text();
    for w in [
        "PATH",
        "platform-tools",
        "apt install adb",
        "dnf install android-tools",
        "pacman -S android-tools",
        "brew install android-platform-tools",
        "winget install Google.PlatformTools",
        "Nothing is downloaded",
    ] {
        assert!(t.contains(w), "{w}: {t}");
    }
    // a relative path is never taken
    let out = adbstart::ensure(
        &server_on(free_port()),
        &cfg(Some(Path::new("adb"))),
        &Cancel::new(),
        SHORT,
    );
    assert_eq!(out, Outcome::NotFound);
}

#[test]
fn an_older_server_is_used_not_restarted() {
    let _g = clean_env();
    let f = Fake::new("older", "");
    let s = FakeServer::start();
    s.set_version(0x1f);
    let server = Server::new(s.addr).unwrap();
    let out = adbstart::ensure(&server, &cfg(Some(&f.adb)), &Cancel::new(), SHORT);
    assert_eq!(out, Outcome::Running(0x1f));
    let mut said = Vec::new();
    let mut st = Starter::new(Shared::new(true, Some(f.adb.clone())), server);
    st.running(0x1f, &mut |n| said.push(n));
    st.running(0x1f, &mut |n| said.push(n));
    assert_eq!(said, vec![Note::Older(0x1f)], "said once");
    assert!(f.calls().is_empty());
    assert_eq!(
        s.requests().iter().filter(|r| r.contains("kill")).count(),
        0
    );
}

#[test]
fn the_setting_off_starts_nothing() {
    let _g = clean_env();
    let f = Fake::new("off", "");
    let mut c = cfg(Some(&f.adb));
    c.enabled = false;
    let out = adbstart::ensure(&server_on(free_port()), &c, &Cancel::new(), SHORT);
    assert_eq!(out, Outcome::Disabled);
    assert!(f.calls().is_empty());
    // the Starter too
    let mut said = Vec::new();
    let mut st = Starter::new(
        Shared::new(false, Some(f.adb.clone())),
        server_on(free_port()),
    );
    st.step(&Cancel::new(), &mut |n| said.push(n));
    assert!(said.is_empty() && f.calls().is_empty());
}

#[test]
fn the_starter_says_each_thing_once_and_waits_between_tries() {
    let _g = clean_env();
    let f = Fake::new("once", "fail");
    let port = free_port();
    let shared = Shared::new(true, Some(f.adb.clone()));
    let mut st = Starter::new(shared.clone(), server_on(port));
    let mut said = Vec::new();
    for _ in 0..3 {
        st.step(&Cancel::new(), &mut |n| said.push(n));
    }
    assert_eq!(f.calls().len(), 1, "one try, then quiet");
    assert!(
        matches!(said.as_slice(), [Note::Starting, Note::Failed(_)]),
        "{said:?}"
    );
    // a new path (a change in the settings) is tried at once
    let g = Fake::new("once2", "");
    shared.set(true, Some(g.adb.clone()));
    st.step(&Cancel::new(), &mut |n| said.push(n));
    assert_eq!(g.calls().len(), 1);
    assert_eq!(said.last(), Some(&Note::Started));
}

/// Spawned through no shell, with one argument, and not with the
/// environment's server variables.
#[test]
fn no_shell_one_argument_and_a_clean_environment() {
    let _g = clean_env();
    let f = Fake::new("env2", "");
    // a name a shell would take apart: it must still be run as one program
    let weird = f.dir.join("a b;touch pwned");
    std::fs::create_dir_all(&weird).unwrap();
    let adb = weird.join(f.adb.file_name().unwrap());
    std::fs::copy(&f.adb, &adb).unwrap();
    std::fs::write(weird.join("fake-adb.mode"), "").unwrap();
    // SAFETY: see clean_env
    unsafe {
        std::env::set_var("ADB_SERVER_SOCKET", "tcp:10.9.8.7:1");
        std::env::set_var("ANDROID_ADB_SERVER_ADDRESS", "10.9.8.7");
        std::env::set_var("ADB_TRACE", "all");
    }
    let port = free_port();
    let out = adbstart::ensure(&server_on(port), &cfg(Some(&adb)), &Cancel::new(), SHORT);
    assert!(matches!(out, Outcome::Started(_)), "{out:?}");
    let log = std::fs::read_to_string(weird.join("fake-adb.log")).unwrap();
    assert_eq!(
        log.lines().collect::<Vec<_>>(),
        [format!("start-server port={port}")]
    );
    let env = std::fs::read_to_string(weird.join("fake-adb.env")).unwrap();
    assert!(
        env.contains(&format!("ANDROID_ADB_SERVER_PORT={port}")),
        "{env}"
    );
    for v in [
        "ADB_SERVER_SOCKET",
        "ANDROID_ADB_SERVER_ADDRESS",
        "ADB_TRACE",
    ] {
        assert!(
            env.contains(&format!("{v} unset")),
            "{v} reached adb: {env}"
        );
    }
    assert!(
        !f.dir.join("pwned").exists() && !std::env::current_dir().unwrap().join("pwned").exists()
    );
    let _ = std::fs::write(weird.join("fake-adb.stop"), "");
    std::thread::sleep(Duration::from_millis(400));
}

/// A relative or "." entry of PATH (and of BUDDY_ADB, ANDROID_HOME) never
/// leads to a program: the current folder is not searched.
#[test]
fn relative_entries_never_find_adb() {
    let _g = clean_env();
    // (PATH and HOME are controlled by clean_env; only a fixed system place,
    // as on macOS, could still hold an adb: the baseline says)
    let baseline = adbstart::locate(None);
    let f = Fake::new("rel", "");
    let name = f.adb.file_name().unwrap().to_owned();
    let old = std::env::current_dir().unwrap();
    std::env::set_current_dir(&f.dir).unwrap();
    let sep = if cfg!(windows) { ";" } else { ":" };
    // SAFETY: see clean_env
    unsafe {
        std::env::set_var("PATH", format!(".{sep}{sep}bin{sep}relative/dir"));
        std::env::set_var("BUDDY_ADB", &name);
        std::env::set_var("ANDROID_HOME", ".");
    }
    let found = adbstart::locate(None);
    let out = adbstart::ensure(&server_on(free_port()), &cfg(None), &Cancel::new(), SHORT);
    std::env::set_current_dir(old).unwrap();
    assert_eq!(found, baseline, "the relative entries added nothing");
    assert_ne!(found.as_deref(), Some(f.adb.as_path()));
    if baseline.is_none() {
        assert_eq!(out, Outcome::NotFound);
    }
    assert!(
        f.calls().is_empty(),
        "the fake in the current folder never ran"
    );
}

/// Something that is not an ADB server holds the port: left alone, said
/// once, and not asked again at once.
#[test]
fn a_port_held_by_another_program_is_left_alone_and_quiet() {
    let _g = clean_env();
    let f = Fake::new("busy", "");
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    // (accepts and says nothing useful)
    let h = std::thread::spawn(move || {
        l.set_nonblocking(true).unwrap();
        let end = Instant::now() + Duration::from_secs(12);
        let mut held = Vec::new();
        while Instant::now() < end {
            if let Ok((c, _)) = l.accept() {
                held.push(c);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    let mut st = Starter::new(Shared::new(true, Some(f.adb.clone())), server_on(port));
    let mut said = Vec::new();
    st.step(&Cancel::new(), &mut |n| said.push(n));
    let t = Instant::now();
    st.step(&Cancel::new(), &mut |n| said.push(n));
    assert!(
        t.elapsed() < Duration::from_millis(500),
        "quiet period: {:?}",
        t.elapsed()
    );
    assert_eq!(said, vec![Note::PortInUse]);
    assert!(f.calls().is_empty());
    drop(h);
}

/// Another tool's server that comes up between the first look and the
/// start is used, not restarted by a newer client.
#[test]
fn a_server_that_came_up_meanwhile_is_not_restarted() {
    let _g = clean_env();
    let f = Fake::new("race", "");
    let s = FakeServer::start();
    let server = Server::new(s.addr).unwrap();
    // (the look found nothing, then the server was there: ensure_at looks again)
    let out = adbstart::ensure_at(&f.adb, &server, &Cancel::new(), SHORT);
    assert_eq!(out, Outcome::Running(0x29));
    assert!(f.calls().is_empty());
}

/// The look for adb is bounded and honours cancel.
#[test]
fn the_look_for_adb_is_bounded_and_cancellable() {
    let _g = clean_env();
    let c = Cancel::new();
    c.cancel();
    assert_eq!(
        adbstart::locate_bounded(None, &c, Duration::from_secs(2)),
        adbstart::Located::Cancelled
    );
    assert_eq!(
        adbstart::locate_bounded(None, &Cancel::new(), Duration::from_secs(5)),
        match adbstart::locate(None) {
            Some(p) => adbstart::Located::Found(p),
            None => adbstart::Located::NotFound,
        }
    );
}

#[test]
fn the_window_never_waits_for_the_start() {
    let _g = clean_env();
    let f = Fake::new("gui", "hang");
    let port = free_port();
    // SAFETY: see clean_env
    unsafe {
        std::env::set_var("ANDROID_ADB_SERVER_PORT", port.to_string());
        std::env::set_var("BUDDY_ADB", &f.adb);
    }
    let ctx = egui::Context::default();
    let t = Instant::now();
    let mut app = App::new(&ctx, Adb::new(server_on(port)), std::env::temp_dir());
    assert!(
        t.elapsed() < Duration::from_millis(1500),
        "App::new {:?}",
        t.elapsed()
    );
    let raw = || egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 800.0),
        )),
        ..Default::default()
    };
    let begin = Instant::now();
    let mut worst = Duration::ZERO;
    let mut saw = false;
    // (a refused connect takes about 2 s on Windows: Starting may come late;
    // the frames are timed all along, and 2 s past it)
    let mut seen_at = None;
    while begin.elapsed() < Duration::from_secs(14)
        && seen_at.is_none_or(|t: Instant| t.elapsed() < Duration::from_secs(2))
    {
        let t = Instant::now();
        let mut out = ctx.run_ui(raw(), |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
        worst = worst.max(t.elapsed());
        if app.adb_note == Some(Note::Starting) {
            saw = true;
            seen_at.get_or_insert(Instant::now());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(saw, "\"Starting the ADB server…\" was never shown");
    assert!(
        worst < Duration::from_millis(500),
        "a frame took {worst:?} while adb start-server hung"
    );
    // (it was run once, with this port)
    let until = Instant::now() + Duration::from_secs(3);
    while f.calls().is_empty() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(f.calls(), vec![format!("start-server port={port}")]);
    let t = Instant::now();
    drop(app);
    assert!(
        t.elapsed() < Duration::from_secs(3),
        "closing waited {:?}",
        t.elapsed()
    );
}

#[test]
fn the_window_connects_after_the_start() {
    let _g = clean_env();
    let f = Fake::new("gui2", "");
    let port = free_port();
    // SAFETY: see clean_env
    unsafe {
        std::env::set_var("ANDROID_ADB_SERVER_PORT", port.to_string());
        std::env::set_var("BUDDY_ADB", &f.adb);
    }
    let ctx = egui::Context::default();
    let mut app = App::new(&ctx, Adb::new(server_on(port)), std::env::temp_dir());
    let begin = Instant::now();
    while app.server_down.is_some() || !app.have_list {
        assert!(begin.elapsed() < Duration::from_secs(12), "no list");
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 800.0),
                )),
                ..Default::default()
            },
            |ui| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
        );
        out.textures_delta.clear();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(f.calls().len(), 1);
    // the setting off for this window: the same address, nothing more
    app.settings.adb_autostart = false;
}

#[test]
fn a_window_on_another_address_never_starts_adb() {
    let _g = clean_env();
    let f = Fake::new("other", "");
    // SAFETY: see clean_env
    unsafe { std::env::set_var("BUDDY_ADB", &f.adb) };
    let ctx = egui::Context::default();
    // (nothing listens there, the setting is on - and the environment names
    // another port: a test's fake server's address is never the configured one)
    let app = App::new(&ctx, Adb::new(server_on(free_port())), std::env::temp_dir());
    std::thread::sleep(Duration::from_millis(1500));
    assert!(f.calls().is_empty());
    drop(app);
}

#[test]
fn the_window_says_where_it_looked_when_no_adb_is_found() {
    let _g = clean_env();
    if adbstart::locate(None).is_some() {
        return;
    }
    let port = free_port();
    // SAFETY: see clean_env
    unsafe { std::env::set_var("ANDROID_ADB_SERVER_PORT", port.to_string()) };
    let ctx = egui::Context::default();
    let mut app = App::new(&ctx, Adb::new(server_on(port)), std::env::temp_dir());
    let begin = Instant::now();
    while app.adb_note != Some(Note::NotFound) {
        assert!(
            begin.elapsed() < Duration::from_secs(8),
            "{:?}",
            app.adb_note
        );
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
        std::thread::sleep(Duration::from_millis(20));
    }
    // (the server's going away is said by the Hub's next word)
    let second = Instant::now();
    while app.server_down.is_none() {
        assert!(second.elapsed() < Duration::from_secs(15), "no ServerDown");
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
        std::thread::sleep(Duration::from_millis(20));
    }
}
