//! The fake adb program (src/bin/fake-adb.rs) works: `start-server` starts
//! a fake server on ANDROID_ADB_SERVER_PORT. Its being here also makes
//! `cargo test --workspace` build it for the program's own tests.

use std::net::{SocketAddr, TcpListener, TcpStream};
use std::process::Command;
use std::time::Duration;

#[test]
fn start_server_starts_a_server_on_the_port() {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let dir = std::env::temp_dir().join(format!("buddy-fake-adb-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let exe = dir.join(
        std::path::Path::new(env!("CARGO_BIN_EXE_fake-adb"))
            .file_name()
            .unwrap(),
    );
    std::fs::copy(env!("CARGO_BIN_EXE_fake-adb"), &exe).unwrap();
    let st = Command::new(&exe)
        .arg("start-server")
        .env("ANDROID_ADB_SERVER_PORT", port.to_string())
        .status()
        .unwrap();
    assert!(st.success());
    let addr: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
    assert!(TcpStream::connect_timeout(&addr, Duration::from_secs(2)).is_ok());
    std::fs::write(dir.join("fake-adb.stop"), "").unwrap();
    std::thread::sleep(Duration::from_millis(500));
    let _ = std::fs::remove_dir_all(&dir);
}
