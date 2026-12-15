//! The tests' `adb`: only `start-server`, as the real one does it - a
//! server on ANDROID_ADB_SERVER_PORT is started in a process of its own
//! and the command ends once that answers.
//!
//! Beside this program (a test copies it into a folder of its own):
//! `fake-adb.log` - each call appends its arguments and the port;
//! `fake-adb.env` - the environment of the last call;
//! `fake-adb.mode` - `hang` (never ends), `fail` (exit 1), `silent` (ends 0
//! but starts nothing) or `noisy` (writes to stdout and stderr first);
//! `fake-adb.stop` - the server it started ends when that file exists (and
//! after two minutes in any case).

use std::io::Write;
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn beside(name: &str) -> std::path::PathBuf {
    std::env::current_exe().unwrap().with_file_name(name)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let port: u16 = std::env::var("ANDROID_ADB_SERVER_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(5037);
    if args.first().map(String::as_str) == Some("--serve") {
        let _server = buddy_fake::FakeServer::start_on(&format!("127.0.0.1:{port}"));
        let until = Instant::now() + Duration::from_secs(120);
        while Instant::now() < until && !beside("fake-adb.stop").exists() {
            std::thread::sleep(Duration::from_millis(200));
        }
        return;
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(beside("fake-adb.log"))
    {
        let _ = writeln!(f, "{} port={port}", args.join(" "));
    }
    // (the environment it was started with, for the tests: each variable
    // buddy must not pass on, and the one it sets)
    let env: String = [
        "ANDROID_ADB_SERVER_PORT",
        "ADB_SERVER_SOCKET",
        "ANDROID_ADB_SERVER_ADDRESS",
        "ADB_TRACE",
    ]
    .iter()
    .map(|k| match std::env::var(k) {
        Ok(v) => format!("{k}={v}\n"),
        Err(_) => format!("{k} unset\n"),
    })
    .collect();
    let _ = std::fs::write(beside("fake-adb.env"), env);
    if args != ["start-server"] {
        eprintln!("fake-adb: only start-server");
        std::process::exit(2);
    }
    let mode = std::fs::read_to_string(beside("fake-adb.mode")).unwrap_or_default();
    match mode.trim() {
        "hang" => loop {
            std::thread::sleep(Duration::from_secs(3600));
        },
        "fail" => std::process::exit(1),
        "silent" => return,
        "noisy" => {
            println!("* daemon not running; starting now");
            eprintln!("* daemon started successfully");
        }
        _ => {}
    }
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.arg("--serve")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd.spawn().expect("the fake server");
    let addr = SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port);
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until {
        if TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    std::process::exit(1);
}
