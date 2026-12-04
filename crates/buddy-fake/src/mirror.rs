//! The ADB fast mode's helper, faked (axross-android-companion,
//! docs/ADB-MIRROR.md): `CLASSPATH=<jar> app_process / ...Main k=v...`
//! checks its jar (the fake's [`JAR`]), deletes it (`cleanup=`), listens on
//! the abstract socket it was given, prints `READY <name>`, and serves one
//! client: HELLO, FORMAT, the H.264 test stream (the bench screen's, or a
//! plain one), PONG for PING; control messages are recorded (and a touch
//! shows on the bench screen). Its wire is written here independently of
//! the buddy's (crates' byte vectors are the shared contract).

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::{Peer, Slot};

/// The fake helper's jar (what the tests' pin is).
pub const JAR: &[u8] = b"PK\x03\x04 the fake axross-adb-mirror helper (classes.dex)";
pub const MAIN: &str = "io.github.c0decave.axross.mirror.Main";

/// A plain stream's key frames and deltas.
type Plain = Arc<Mutex<(Vec<Vec<u8>>, Vec<Vec<u8>>)>>;

/// The helper's state on a phone.
#[derive(Clone, Debug)]
pub struct FakeMirror {
    /// The helper's own version (the `version=` it takes).
    pub version: String,
    /// The arguments of the last start.
    pub args: BTreeMap<String, String>,
    /// Starts, and clients served.
    pub starts: u32,
    pub served: u32,
    /// The control messages received: (type, payload).
    pub controls: Vec<(u8, Vec<u8>)>,
    /// Pictures a second it sends (at most).
    pub fps: u32,
    /// Its stderr lines before READY (adbd's exec: mixes them in).
    pub stderr_first: u32,
    socket: Option<String>,
    ended: Arc<AtomicBool>,
    key: Arc<AtomicBool>,
}

impl Default for FakeMirror {
    fn default() -> Self {
        FakeMirror {
            version: "0.3.0".into(),
            args: BTreeMap::new(),
            starts: 0,
            served: 0,
            controls: Vec::new(),
            fps: 60,
            stderr_first: 1,
            socket: None,
            ended: Arc::new(AtomicBool::new(false)),
            key: Arc::new(AtomicBool::new(false)),
        }
    }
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
    let jar_ok = {
        let p = slot.phone.lock().unwrap();
        matches!(p.resolve(classpath.as_bytes()), Some((_, crate::Node::File { data, .. })) if data == JAR)
    };
    if words.first().map(String::as_str) != Some("/")
        || words.get(1).map(String::as_str) != Some(MAIN)
        || !jar_ok
    {
        out(b"Error: Could not find or load main class\n")?;
        return Ok(1);
    }
    let kv: BTreeMap<String, String> = words[2..]
        .iter()
        .filter_map(|w| w.split_once('=').map(|(k, v)| (k.to_owned(), v.to_owned())))
        .collect();
    let (version, ended, name, stderr_first) = {
        let mut p = slot.phone.lock().unwrap();
        let m = &mut p.mirror;
        m.starts += 1;
        m.args = kv.clone();
        (
            m.version.clone(),
            m.ended.clone(),
            kv.get("socket").cloned(),
            m.stderr_first,
        )
    };
    // (adbd's exec: gives stderr in the same stream: the helper's
    // content-free failure lines may come before its answer - as on a
    // phone whose framework lacks what a workaround fills in)
    for _ in 0..stderr_first {
        out(b"axross-adb-mirror: workarounds (NoSuchFieldException)\n")?;
    }
    if kv.get("version") != Some(&version) {
        out(format!("ERROR version {version}\n").as_bytes())?;
        return Ok(2);
    }
    let Some(name) = name.filter(|n| {
        n.strip_prefix("axross-mirror-").is_some_and(|h| {
            h.len() == 16
                && h.bytes()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        })
    }) else {
        out(b"ERROR args socket\n")?;
        return Ok(2);
    };
    if let Some(c) = kv.get("cleanup") {
        if c != classpath {
            out(b"ERROR args cleanup\n")?;
            return Ok(2);
        }
        slot.phone.lock().unwrap().remove_tree(c.as_bytes());
    }
    ended.store(false, Ordering::SeqCst);
    {
        let mut p = slot.phone.lock().unwrap();
        p.abstract_sockets.insert(name.clone());
        p.mirror.socket = Some(name.clone());
    }
    out(format!("READY {name}\n").as_bytes())?;
    // (alive until its client leaves; no client within 15 s: it ends)
    let start = Instant::now();
    loop {
        thread::sleep(Duration::from_millis(20));
        let served = slot.phone.lock().unwrap().mirror.served;
        if ended.load(Ordering::SeqCst)
            || (served == 0 && start.elapsed() > Duration::from_secs(15))
        {
            break;
        }
    }
    let mut p = slot.phone.lock().unwrap();
    p.abstract_sockets.remove(&name);
    p.mirror.socket = None;
    Ok(0)
}

/// Whether `name` is the helper's socket now.
pub(crate) fn listening(slot: &Slot, name: &str) -> bool {
    slot.phone.lock().unwrap().mirror.socket.as_deref() == Some(name)
}

fn packet(t: u8, flags: u8, pts: u64, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![t, flags];
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(&pts.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

/// One client of the helper.
pub(crate) fn serve(peer: &mut Peer, slot: &Slot) -> io::Result<()> {
    let (version, args, ended, key, fps, bench) = {
        let mut p = slot.phone.lock().unwrap();
        p.mirror.served += 1;
        let m = &p.mirror;
        (
            m.version.clone(),
            m.args.clone(),
            m.ended.clone(),
            m.key.clone(),
            m.fps,
            p.bench.clone(),
        )
    };
    let result = (|| -> io::Result<()> {
        let max = args
            .get("max_size")
            .and_then(|v| v.parse().ok())
            .unwrap_or(1280u32);
        let max_fps = args
            .get("max_fps")
            .and_then(|v| v.parse().ok())
            .unwrap_or(60u32)
            .clamp(1, fps.max(1));
        let (dw, dh) = bench
            .as_ref()
            .map(|b| (b.width, b.height))
            .unwrap_or((1080, 2400));
        let (w, h) = crate::screen::stream_size(dw, dh, max);
        let (w, h) = (w & !7, h & !7);
        let mut hello = b"AXMR".to_vec();
        hello.extend_from_slice(&1u16.to_be_bytes());
        hello.extend_from_slice(&0x7fu16.to_be_bytes());
        hello.extend_from_slice(version.as_bytes());
        peer.send(&packet(1, 0, 0, &hello))?;
        let mut fmt = Vec::new();
        for v in [w, h, dw, dh] {
            fmt.extend_from_slice(&v.to_be_bytes());
        }
        fmt.extend_from_slice(&0u16.to_be_bytes());
        peer.send(&packet(2, 0, 0, &fmt))?;
        // the control messages, on a thread of their own
        let (ptx, prx) = crossbeam_channel::unbounded::<Vec<u8>>();
        let mut rd = peer.stream.try_clone()?;
        let stop = Arc::new(AtomicBool::new(false));
        let (stop2, key2, phone, bench2) =
            (stop.clone(), key.clone(), slot.phone.clone(), bench.clone());
        thread::spawn(move || {
            let mut head = [0u8; 3];
            while rd.read_exact(&mut head).is_ok() {
                let len = u16::from_be_bytes([head[1], head[2]]) as usize;
                let mut body = vec![0u8; len];
                if rd.read_exact(&mut body).is_err() {
                    break;
                }
                match head[0] {
                    1 if body.first() == Some(&0) => {
                        if let Some(b) = &bench2 {
                            b.touch();
                        }
                    }
                    5 => key2.store(true, Ordering::SeqCst),
                    8 if body.len() == 8 => {
                        let mut pong = body.clone();
                        pong.extend_from_slice(&crate::screen::now_us().to_be_bytes());
                        let _ = ptx.send(packet(5, 0, 0, &pong));
                    }
                    _ => {}
                }
                phone.lock().unwrap().mirror.controls.push((head[0], body));
                if head[0] == 9 {
                    break;
                }
            }
            stop2.store(true, Ordering::SeqCst);
        });
        // a plain stream without a bench screen: three colours
        let plain: Option<Plain> = bench.is_none().then(|| {
            let pics: Vec<buddy_media::Rgba> = [[200u8, 40, 40], [40, 200, 40], [40, 40, 200]]
                .iter()
                .map(|c| buddy_media::Rgba {
                    width: w,
                    height: h,
                    pixels: [c[0], c[1], c[2], 255].repeat((w * h) as usize),
                })
                .collect();
            let s = crate::h264::TestStream::new(&pics);
            Arc::new(Mutex::new((s.keys, s.deltas)))
        });
        let config = crate::h264::TestEncoder::new(w, h).config();
        let (mut need_key, mut was_touched, mut frame_num, mut n) = (true, false, 0u32, 0usize);
        while !stop.load(Ordering::SeqCst) {
            for p in prx.try_iter() {
                peer.send(&p)?;
            }
            let pts = crate::screen::now_us();
            let (i, keys, deltas) = match &bench {
                Some(b) => {
                    let touched = b.touched();
                    if touched != was_touched {
                        need_key = true;
                    }
                    was_touched = touched;
                    let (k, d) = b.h264(w, h);
                    (b.next_index(), k, d)
                }
                None => {
                    let g = plain.as_ref().unwrap().lock().unwrap();
                    (n % 3, Arc::new(g.0.clone()), Arc::new(g.1.clone()))
                }
            };
            if key.swap(false, Ordering::SeqCst) {
                need_key = true;
            }
            if need_key {
                peer.send(&packet(3, 1, pts, &config))?;
                peer.send(&packet(4, 1, pts, &keys[i]))?;
                frame_num = 0;
                need_key = false;
            } else {
                frame_num += 1;
                let d = crate::h264::with_frame_num(&deltas[i], frame_num);
                peer.send(&packet(4, 0, pts, &d))?;
            }
            if let Some(b) = &bench {
                b.stamp(i);
            }
            n += 1;
            thread::sleep(Duration::from_millis(1000 / max_fps as u64));
        }
        peer.stream.flush()
    })();
    let _ = peer.stream.shutdown(Shutdown::Both);
    ended.store(true, Ordering::SeqCst);
    result
}
