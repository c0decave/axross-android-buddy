//! The phone-audio helper, faked (axross-android-companion,
//! docs/ADB-AUDIO.md): `CLASSPATH=<jar> app_process / ...audio.Main k=v...`
//! checks its jar (the fake's [`JAR`]), deletes it (`cleanup=`), checks its
//! arguments against the phone's Android version, listens on the abstract
//! socket it was given, prints `READY <name>`, and serves one client:
//! HELLO, FORMAT, then a test tone (a sine) as 48 kHz stereo s16le PCM in
//! 1024-frame packets, paced in real time; PONG for PING. Its wire is
//! written here independently of the buddy's (the byte vectors in both are
//! the shared contract).
//!
//! The tests' hostile turns: the capture refused (BYE "capture"), the
//! helper dying after n packets, going quiet (no packet, the socket open),
//! being killed from the test, a late or flooding sender.

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::{Peer, Slot};

/// The fake helper's jar (what the tests' pin is).
pub const JAR: &[u8] = b"PK\x03\x04 the fake axross-adb-audio helper (classes.dex)";
pub const MAIN: &str = "io.github.c0decave.axross.audio.Main";
/// Frames a PCM packet (the phone's capture block).
pub const BLOCK: usize = 1024;
pub const RATE: u32 = 48_000;

/// The helper's state on a phone.
#[derive(Clone, Debug)]
pub struct FakeAudio {
    /// The helper's own version (the `version=` it takes).
    pub version: String,
    /// The arguments of the last start.
    pub args: BTreeMap<String, String>,
    /// Starts, and clients served.
    pub starts: u32,
    pub served: u32,
    /// The control messages received: (type, payload).
    pub controls: Vec<(u8, Vec<u8>)>,
    /// The tone's frequency.
    pub hz: f64,
    /// The capture is refused when a client comes (BYE "capture").
    pub capture_fails: bool,
    /// The helper ends (its connection closes) after this many packets.
    pub die_after: Option<u64>,
    /// It sends nothing more after this many packets (the socket open).
    pub quiet_after: Option<u64>,
    /// Packets sent, all clients together.
    pub sent: Arc<AtomicU64>,
    socket: Option<String>,
    ended: Arc<AtomicBool>,
    kill: Arc<AtomicBool>,
}

impl Default for FakeAudio {
    fn default() -> Self {
        FakeAudio {
            version: "0.5.0".into(),
            args: BTreeMap::new(),
            starts: 0,
            served: 0,
            controls: Vec::new(),
            hz: 440.0,
            capture_fails: false,
            die_after: None,
            quiet_after: None,
            sent: Arc::new(AtomicU64::new(0)),
            socket: None,
            ended: Arc::new(AtomicBool::new(false)),
            kill: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl FakeAudio {
    /// The running helper ends now (its process dies: the connection
    /// closes), as an app_process killed on the phone would.
    pub fn kill(&self) {
        self.kill.store(true, Ordering::SeqCst);
    }

    /// Whether a helper is listening or serving now.
    pub fn running(&self) -> bool {
        self.socket.is_some()
    }
}

fn sdk(slot: &Slot) -> u32 {
    slot.phone
        .lock()
        .unwrap()
        .props
        .get("ro.build.version.sdk")
        .and_then(|v| v.parse().ok())
        .unwrap_or(35)
}

fn hex16(s: &str) -> bool {
    s.len() == 16
        && s.bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

/// `CLASSPATH=<jar> app_process / <Main> k=v...` on the fake shell.
pub(crate) fn app_process(
    slot: &Slot,
    classpath: &str,
    args: &[Vec<u8>],
    out: &mut dyn FnMut(&[u8]) -> io::Result<()>,
) -> io::Result<i32> {
    let words: Vec<String> = args
        .iter()
        .map(|a| String::from_utf8_lossy(a).into_owned())
        .collect();
    // (the helper's own jar, or a companion APK with the helpers inside:
    // crate::companion::helper_code - then its version is the APK's)
    let code = {
        let mut p = slot.phone.lock().unwrap();
        let code = match p.resolve(classpath.as_bytes()) {
            Some((_, crate::Node::File { data, .. })) => crate::companion::helper_code(data, JAR),
            _ => None,
        };
        if code.is_some() {
            p.helper_runs.push((MAIN.to_owned(), classpath.to_owned()));
        }
        code
    };
    if words.first().map(String::as_str) != Some("/")
        || words.get(1).map(String::as_str) != Some(MAIN)
        || code.is_none()
    {
        out(b"Error: Could not find or load main class\n")?;
        return Ok(1);
    }
    let apk_version = code.flatten();
    let kv: BTreeMap<String, String> = words[2..]
        .iter()
        .filter_map(|w| w.split_once('=').map(|(k, v)| (k.to_owned(), v.to_owned())))
        .collect();
    // the jar goes first, also when the rest is refused
    if let Some(c) = kv.get("cleanup")
        && c == classpath
        && c.strip_prefix("/data/local/tmp/axross-adb-audio-")
            .and_then(|r| r.strip_suffix(".jar"))
            .is_some_and(hex16)
    {
        slot.phone.lock().unwrap().remove_tree(c.as_bytes());
    }
    let (version, ended, kill) = {
        let mut p = slot.phone.lock().unwrap();
        let a = &mut p.audio;
        a.starts += 1;
        a.args = kv.clone();
        (a.version.clone(), a.ended.clone(), a.kill.clone())
    };
    let version = apk_version.unwrap_or(version);
    if kv.get("version") != Some(&version) {
        out(format!("ERROR version {version}\n").as_bytes())?;
        return Ok(2);
    }
    let Some(name) = kv
        .get("socket")
        .cloned()
        .filter(|n| n.strip_prefix("axross-audio-").is_some_and(hex16))
    else {
        out(b"ERROR args socket\n")?;
        return Ok(2);
    };
    let sdk = sdk(slot);
    if sdk < 30 {
        out(format!("ERROR android {sdk}\n").as_bytes())?;
        return Ok(3);
    }
    let source = kv.get("source").map(String::as_str).unwrap_or("playback");
    let keep = kv.get("keep").map(String::as_str).unwrap_or("1");
    let ok = match (source, keep) {
        ("playback", "0" | "1") => sdk >= 33,
        ("submix", "0") => true,
        _ => false,
    };
    if !ok {
        out(b"ERROR args source\n")?;
        return Ok(2);
    }
    ended.store(false, Ordering::SeqCst);
    kill.store(false, Ordering::SeqCst);
    {
        let mut p = slot.phone.lock().unwrap();
        p.abstract_sockets.insert(name.clone());
        p.audio.socket = Some(name.clone());
    }
    // (adbd's exec: gives stderr in the same stream: a helper's
    // content-free failure line may come before READY - as on a phone
    // whose framework lacks a field the workarounds fill in)
    out(b"axross-adb-audio: configuration controller (NoSuchFieldException)\n")?;
    out(format!("READY {name}\n").as_bytes())?;
    // (alive until its client leaves or it is killed; no client within
    // 15 s: it ends)
    let start = Instant::now();
    loop {
        thread::sleep(Duration::from_millis(20));
        let served = slot.phone.lock().unwrap().audio.served;
        if ended.load(Ordering::SeqCst)
            || kill.load(Ordering::SeqCst)
            || (served == 0 && start.elapsed() > Duration::from_secs(15))
        {
            break;
        }
    }
    let mut p = slot.phone.lock().unwrap();
    p.abstract_sockets.remove(&name);
    p.audio.socket = None;
    Ok(0)
}

/// Whether `name` is the helper's socket now.
pub(crate) fn listening(slot: &Slot, name: &str) -> bool {
    slot.phone.lock().unwrap().audio.socket.as_deref() == Some(name)
}

fn packet(t: u8, flags: u8, pts: u64, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![t, flags];
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(&pts.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

fn now_us() -> u64 {
    static T0: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    T0.get_or_init(Instant::now).elapsed().as_micros() as u64
}

/// One client of the helper.
pub(crate) fn serve(peer: &mut Peer, slot: &Slot) -> io::Result<()> {
    let (version, args, ended, kill, hz, fails, die, quiet, sent) = {
        let mut p = slot.phone.lock().unwrap();
        p.audio.served += 1;
        let a = &p.audio;
        (
            a.version.clone(),
            a.args.clone(),
            a.ended.clone(),
            a.kill.clone(),
            a.hz,
            a.capture_fails,
            a.die_after,
            a.quiet_after,
            a.sent.clone(),
        )
    };
    let sdk = sdk(slot);
    let result = (|| -> io::Result<()> {
        // (run from a companion APK - no jar to delete - its protocol is
        // the phone's apk_helper_protocol)
        let protocol = if args.contains_key("cleanup") {
            1
        } else {
            slot.phone.lock().unwrap().apk_helper_protocol
        };
        let mut hello = b"AXAU".to_vec();
        hello.extend_from_slice(&protocol.to_be_bytes());
        let caps: u16 = if sdk >= 33 { 1 | 2 | 4 } else { 2 | 4 };
        hello.extend_from_slice(&caps.to_be_bytes());
        hello.extend_from_slice(version.as_bytes());
        peer.send(&packet(1, 0, 0, &hello))?;
        if fails {
            peer.send(&packet(6, 0, 0, b"capture"))?;
            return peer.stream.flush();
        }
        let source: u8 = if args.get("source").map(String::as_str) == Some("submix") {
            2
        } else {
            1
        };
        let keep: u8 = u8::from(args.get("keep").map(String::as_str) == Some("1"));
        let mut fmt = RATE.to_be_bytes().to_vec();
        fmt.extend_from_slice(&[2, 1, source, keep]);
        peer.send(&packet(2, 0, 0, &fmt))?;
        // the control messages, on a thread of their own
        let (ptx, prx) = crossbeam_channel::unbounded::<Vec<u8>>();
        let mut rd = peer.stream.linked_clone(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let (stop2, phone) = (stop.clone(), slot.phone.clone());
        thread::spawn(move || {
            let mut head = [0u8; 3];
            while rd.read_exact(&mut head).is_ok() {
                let len = u16::from_be_bytes([head[1], head[2]]) as usize;
                let mut body = vec![0u8; len];
                if rd.read_exact(&mut body).is_err() {
                    break;
                }
                if head[0] == 1 && body.len() == 8 {
                    let mut pong = body.clone();
                    pong.extend_from_slice(&now_us().to_be_bytes());
                    let _ = ptx.send(packet(4, 0, 0, &pong));
                }
                phone.lock().unwrap().audio.controls.push((head[0], body));
                if head[0] == 2 {
                    break;
                }
            }
            stop2.store(true, Ordering::SeqCst);
        });
        let t0 = Instant::now();
        let mut n: u64 = 0;
        while !stop.load(Ordering::SeqCst) && !kill.load(Ordering::SeqCst) {
            for p in prx.try_iter() {
                peer.send(&p)?;
            }
            if die.is_some_and(|d| n >= d) {
                return Ok(());
            }
            if quiet.is_none_or(|q| n < q) {
                let pcm = buddy_media::audio::sine_s16le(n * BLOCK as u64, BLOCK, hz, RATE, 0.5);
                peer.send(&packet(3, 0, now_us(), &pcm))?;
                sent.fetch_add(1, Ordering::SeqCst);
            }
            n += 1;
            // real time: packet n+1 is due at (n+1) blocks after the start
            let due = t0 + Duration::from_secs_f64(n as f64 * BLOCK as f64 / RATE as f64);
            if let Some(wait) = due.checked_duration_since(Instant::now()) {
                thread::sleep(wait);
            }
        }
        if stop.load(Ordering::SeqCst) {
            let _ = peer.send(&packet(6, 0, 0, b"client"));
        }
        peer.stream.flush()
    })();
    let _ = peer.stream.shutdown(Shutdown::Both);
    ended.store(true, Ordering::SeqCst);
    result
}
