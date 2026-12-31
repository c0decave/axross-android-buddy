//! The companion's Java `RelayMux` as the phone's half, for the optional
//! tests (`relay_java.rs` here and the program's `relay_e2e.rs`): a TCP
//! carrier with 4-byte lengths, the peer compiled with the companion's
//! classes and run. Needs a JDK and AXROSS_COMPANION_SRC.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};

use buddy_companion::relay::host::Carrier;

pub struct TcpCarrier {
    r: Mutex<TcpStream>,
    w: Mutex<TcpStream>,
    raw: TcpStream,
}
impl TcpCarrier {
    pub fn new(s: TcpStream) -> Arc<TcpCarrier> {
        s.set_nodelay(true).unwrap();
        Arc::new(TcpCarrier {
            r: Mutex::new(s.try_clone().unwrap()),
            w: Mutex::new(s.try_clone().unwrap()),
            raw: s,
        })
    }
}
impl Carrier for TcpCarrier {
    fn send(&self, f: &[u8]) -> std::io::Result<()> {
        let mut w = self.w.lock().unwrap();
        let mut v = (f.len() as u32).to_be_bytes().to_vec();
        v.extend_from_slice(f);
        w.write_all(&v)
    }
    fn recv(&self) -> std::io::Result<Vec<u8>> {
        let mut r = self.r.lock().unwrap();
        let mut l = [0u8; 4];
        r.read_exact(&mut l)?;
        let n = u32::from_be_bytes(l) as usize;
        assert!(n < 1 << 20, "frame too large {n}");
        let mut b = vec![0u8; n];
        r.read_exact(&mut b)?;
        Ok(b)
    }
    fn close(&self) {
        let _ = self.raw.shutdown(Shutdown::Both);
    }
}

pub const NEEDS: &str = "set AXROSS_COMPANION_SRC to the companion's checkout";

/// Compiles the peer once, with the companion's classes it uses.
fn classes() -> &'static PathBuf {
    static OUT: OnceLock<PathBuf> = OnceLock::new();
    OUT.get_or_init(|| {
        let src = PathBuf::from(std::env::var_os("AXROSS_COMPANION_SRC").expect(NEEDS))
            .join("android/app/src/main/java");
        assert!(src.is_dir(), "{NEEDS}: no {}", src.display());
        let out = buddy_fake::scratch::shared(format!("relay-java-{}", std::process::id()));
        let here = PathBuf::from(file!().rsplit_once("javapeer").map_or("", |x| x.0));
        let peer = workspace_root().join(here).join("java/RelayPeer.java");
        let status = Command::new("javac")
            .arg("-d")
            .arg(&out)
            .arg("-sourcepath")
            .arg(&src)
            .arg(peer)
            .status()
            .expect("javac");
        assert!(status.success(), "javac failed");
        out
    })
}

pub fn spawn_java(mode: &str, carrier: u16, adbd: u16, window: u32) -> Child {
    Command::new("java")
        .arg("-cp")
        .arg(classes())
        .args([
            "RelayPeer",
            mode,
            &carrier.to_string(),
            &adbd.to_string(),
            &window.to_string(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("java")
}

pub fn read_line(c: &mut Child) -> String {
    let o = c.stdout.as_mut().unwrap();
    let mut s = String::new();
    let mut b = [0u8; 1];
    while o.read_exact(&mut b).is_ok() {
        if b[0] == b'\n' {
            break;
        }
        s.push(b[0] as char);
    }
    s
}

/// `file!()` is relative to the workspace's root, whichever crate compiles it.
fn workspace_root() -> PathBuf {
    let mut d = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    while !d.join("Cargo.lock").exists() && d.pop() {}
    d
}
