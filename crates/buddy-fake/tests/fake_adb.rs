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
    let dir = buddy_fake::scratch::shared(format!("buddy-fake-adb-{}", std::process::id()));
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

/// Behind a relay the answer to `tcpip:` has a way to go when adbd restarts:
/// the restart waits until it has arrived (the slow link makes it late here,
/// as a busy computer does).
#[test]
fn the_answer_to_tcpip_arrives_over_a_slow_relay() {
    let f = buddy_fake::FakeServer::start()
        .with_link(std::time::Duration::ZERO, 400)
        .over_relay(true);
    let id = f.add_phone("R58M12345", buddy_fake::Phone::default());
    let adb = buddy_adb::Adb::new(buddy_adb::Server::new(f.addr).unwrap());
    let t = buddy_adb::Transport {
        serial: "R58M12345".into(),
        transport_id: Some(id),
    };
    let ctl = buddy_adb::Ctl::timeout(std::time::Duration::from_secs(60));
    let said = adb.tcpip(&t, 5555, &ctl).expect("the answer");
    assert!(said.starts_with("restarting"), "{said}");
}
