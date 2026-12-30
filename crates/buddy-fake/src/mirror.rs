//! The ADB fast mode's helper, faked (axross-android-companion,
//! docs/ADB-MIRROR.md): `CLASSPATH=<jar> app_process / ...Main k=v...`
//! checks its jar (the fake's [`JAR`]), deletes it (`cleanup=`), listens on
//! the abstract socket it was given, prints `READY <name>`, and serves one
//! client: HELLO, FORMAT, the H.264 test stream (the bench screen's, or a
//! plain one), PONG for PING; control messages are recorded (and a touch
//! shows on the bench screen). Its wire is written here independently of
//! the buddy's (crates' byte vectors are the shared contract).
//!
//! Several helpers may run at once (a phone's live view, its camera, its
//! app windows: one process and socket each - [`MirrorSession`]). The
//! sources are faked too:
//! - `source=camera`: [`FakeMirror::cameras`] as CAMERAS, a plain stream
//!   of the chosen camera's size and colours, CAMERA switches;
//! - `source=app`: a new display (its id counted up from
//!   [`FakeMirror::next_display`]), SOURCE naming it and the app, input
//!   recorded with that display's id ([`MirrorSession::touches`]);
//! - HID: a UHID sink ([`FakeMirror::uhid`]) recording every device opened
//!   and every report ([`MirrorSession::hid_reports`]).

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

/// A camera of the fake phone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FakeCamera {
    pub id: String,
    /// 0 front, 1 back, 2 external.
    pub facing: u8,
    pub orientation: u16,
    pub max_fps: u16,
    /// (width, height), largest first; the stream uses these.
    pub sizes: Vec<(u16, u16)>,
    /// The colour of its picture (so a test sees which camera it is).
    pub colour: [u8; 3],
}

impl FakeCamera {
    /// The fake's usual two: a back camera "0" and a front one "1".
    pub fn usual() -> Vec<FakeCamera> {
        vec![
            FakeCamera {
                id: "0".into(),
                facing: 1,
                orientation: 90,
                max_fps: 30,
                sizes: vec![(320, 240), (160, 120)],
                colour: [230, 200, 20],
            },
            FakeCamera {
                id: "1".into(),
                facing: 0,
                orientation: 270,
                max_fps: 30,
                sizes: vec![(240, 160), (160, 112)],
                colour: [20, 200, 230],
            },
        ]
    }
}

/// One run of the helper (one start, one client).
#[derive(Clone, Debug, Default)]
pub struct MirrorSession {
    pub args: BTreeMap<String, String>,
    /// Its socket's name.
    pub socket: String,
    /// The control messages received: (type, payload).
    pub controls: Vec<(u8, Vec<u8>)>,
    /// A client was served; the session is over (the client left, BYE).
    pub served: bool,
    pub ended: bool,
    /// source=app: the display made (its id); source=camera: the camera shown.
    pub display: Option<u32>,
    pub camera: Option<String>,
    /// TOUCHes as injected: (action, x, y, the display they went to).
    pub touches: Vec<(u8, u16, u16, u32)>,
    /// KEYs as injected: (down, keycode, the display).
    pub keys: Vec<(bool, u32, u32)>,
    /// The UHID sink: devices open now (id, kind), every report (id, bytes),
    /// and every device ever made.
    pub hid_open: BTreeMap<u16, u8>,
    pub hid_reports: Vec<(u16, Vec<u8>)>,
    pub hid_made: Vec<(u16, u8)>,
}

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
    /// The control messages received, of every session: (type, payload) -
    /// input past its DEADLINE is not among them (it was not done).
    pub controls: Vec<(u8, Vec<u8>)>,
    /// The same, each with when it was done (the typing tests' timing).
    pub controls_at: Vec<(std::time::Instant, u8, Vec<u8>)>,
    /// Input that came past its DEADLINE and was not done.
    pub late: u32,
    /// DEADLINE messages received (not among `controls`).
    pub deadlines: u32,
    /// Clock PINGs received (not the heartbeat's).
    pub clock_pings: u32,
    /// How long a PING waits before it is read: a slow way to the phone.
    pub ping_delay_ms: u64,
    /// Pictures a second it sends (at most).
    pub fps: u32,
    /// Its stderr lines before READY (adbd's exec: mixes them in).
    pub stderr_first: u32,
    /// The phone's API level as the helper sees it (a camera needs 31, an
    /// app's display 29: below, `ERROR android <level>`).
    pub sdk: u32,
    /// The phone's cameras (none: BYE "camera").
    pub cameras: Vec<FakeCamera>,
    /// /dev/uhid may be opened (HELLO's uhid cap).
    pub uhid: bool,
    /// The id the next app display gets.
    pub next_display: u32,
    /// `start_app` packages that do not start (am says "Error"): BYE "app".
    pub broken_apps: Vec<String>,
    /// Every session, in start order.
    pub sessions: Vec<MirrorSession>,
    /// Socket name to session index, while listening.
    sockets: BTreeMap<String, usize>,
    ended: Vec<Arc<AtomicBool>>,
    key: Arc<AtomicBool>,
}

impl Default for FakeMirror {
    fn default() -> Self {
        FakeMirror {
            version: "0.4.1".into(),
            args: BTreeMap::new(),
            starts: 0,
            served: 0,
            controls: Vec::new(),
            controls_at: Vec::new(),
            late: 0,
            deadlines: 0,
            clock_pings: 0,
            ping_delay_ms: 0,
            fps: 60,
            stderr_first: 1,
            sdk: 35,
            cameras: FakeCamera::usual(),
            uhid: true,
            next_display: 7,
            broken_apps: Vec::new(),
            sessions: Vec::new(),
            sockets: BTreeMap::new(),
            ended: Vec::new(),
            key: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl FakeMirror {
    /// The sessions running now (served and not over).
    pub fn running(&self) -> Vec<&MirrorSession> {
        self.sessions
            .iter()
            .filter(|s| s.served && !s.ended)
            .collect()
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
    let (version, name, stderr_first, sdk) = {
        let mut p = slot.phone.lock().unwrap();
        let m = &mut p.mirror;
        m.starts += 1;
        m.args = kv.clone();
        (
            m.version.clone(),
            kv.get("socket").cloned(),
            m.stderr_first,
            m.sdk,
        )
    };
    let version = apk_version.unwrap_or(version);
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
    // the source's own checks (as Args and Main do them)
    let source = kv.get("source").map(String::as_str).unwrap_or("display");
    match source {
        "display" | "camera" | "app" => {}
        _ => {
            out(b"ERROR args source\n")?;
            return Ok(2);
        }
    }
    if source == "app" && !kv.get("start_app").is_some_and(|p| package_ok(p)) {
        out(b"ERROR args start_app\n")?;
        return Ok(2);
    }
    if source == "camera" && sdk < 31 {
        out(b"ERROR android 31\n")?;
        return Ok(2);
    }
    if source == "app" && sdk < 29 {
        out(b"ERROR android 29\n")?;
        return Ok(2);
    }
    let ended = Arc::new(AtomicBool::new(false));
    let index = {
        let mut p = slot.phone.lock().unwrap();
        p.abstract_sockets.insert(name.clone());
        let m = &mut p.mirror;
        m.sessions.push(MirrorSession {
            args: kv.clone(),
            socket: name.clone(),
            ..Default::default()
        });
        let i = m.sessions.len() - 1;
        m.sockets.insert(name.clone(), i);
        m.ended.push(ended.clone());
        i
    };
    out(format!("READY {name}\n").as_bytes())?;
    // (alive until its client leaves; no client within 15 s: it ends)
    let start = Instant::now();
    loop {
        thread::sleep(Duration::from_millis(20));
        let served = slot.phone.lock().unwrap().mirror.sessions[index].served;
        if ended.load(Ordering::SeqCst) || (!served && start.elapsed() > Duration::from_secs(15)) {
            break;
        }
    }
    let mut p = slot.phone.lock().unwrap();
    p.abstract_sockets.remove(&name);
    let m = &mut p.mirror;
    m.sockets.remove(&name);
    let s = &mut m.sessions[index];
    s.ended = true;
    // (the end removes every HID device, as closing /dev/uhid does)
    s.hid_open.clear();
    Ok(0)
}

fn package_ok(p: &str) -> bool {
    p.len() <= 200
        && p.split('.').count() >= 2
        && p.split('.').all(|part| {
            let mut b = part.bytes();
            b.next().is_some_and(|c| c.is_ascii_alphabetic())
                && b.all(|c| c.is_ascii_alphanumeric() || c == b'_')
        })
}

/// Whether `name` is a helper's socket now.
pub(crate) fn listening(slot: &Slot, name: &str) -> bool {
    slot.phone.lock().unwrap().mirror.sockets.contains_key(name)
}

fn packet(t: u8, flags: u8, pts: u64, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![t, flags];
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(&pts.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

fn cameras_packet(cams: &[FakeCamera]) -> Vec<u8> {
    let mut p = vec![cams.len() as u8];
    for c in cams {
        p.push(c.id.len() as u8);
        p.extend_from_slice(c.id.as_bytes());
        p.push(c.facing);
        p.extend_from_slice(&c.orientation.to_be_bytes());
        p.extend_from_slice(&c.max_fps.to_be_bytes());
        p.push(c.sizes.len() as u8);
        for (w, h) in &c.sizes {
            p.extend_from_slice(&w.to_be_bytes());
            p.extend_from_slice(&h.to_be_bytes());
        }
    }
    packet(9, 0, 0, &p)
}

fn source_packet(kind: u8, display: u32, name: &str) -> Vec<u8> {
    let mut p = vec![kind];
    p.extend_from_slice(&display.to_be_bytes());
    p.extend_from_slice(name.as_bytes());
    packet(10, 0, 0, &p)
}

fn format_packet(w: u32, h: u32, dw: u32, dh: u32) -> Vec<u8> {
    let mut fmt = Vec::new();
    for v in [w, h, dw, dh] {
        fmt.extend_from_slice(&v.to_be_bytes());
    }
    fmt.extend_from_slice(&0u16.to_be_bytes());
    packet(2, 0, 0, &fmt)
}

/// A plain stream of three shades of `colour` at w x h.
fn plain_stream(w: u32, h: u32, colour: [u8; 3]) -> Plain {
    let shade = |c: u8, k: u32| (c as u32 * (4 - k) / 4) as u8;
    let pics: Vec<buddy_media::Rgba> = (0..3)
        .map(|k| buddy_media::Rgba {
            width: w,
            height: h,
            pixels: [
                shade(colour[0], k),
                shade(colour[1], k),
                shade(colour[2], k),
                255,
            ]
            .repeat((w * h) as usize),
        })
        .collect();
    let s = crate::h264::TestStream::new(&pics);
    Arc::new(Mutex::new((s.keys, s.deltas)))
}

/// What the serving loop needs to start a new stream.
struct Stream {
    w: u32,
    h: u32,
    plain: Option<Plain>,
    config: Vec<u8>,
}

/// One client of the helper.
pub(crate) fn serve(peer: &mut Peer, slot: &Slot, name: &str) -> io::Result<()> {
    let (version, args, ended, key, fps, bench, index, cameras, uhid, display) = {
        let mut p = slot.phone.lock().unwrap();
        let bench = p.bench.clone();
        let m = &mut p.mirror;
        m.served += 1;
        let index = m.sockets.get(name).copied().unwrap_or(0);
        let source = m.sessions[index]
            .args
            .get("source")
            .cloned()
            .unwrap_or_default();
        let display = if source == "app" {
            let d = m.next_display;
            m.next_display += 1;
            Some(d)
        } else {
            None
        };
        let s = &mut m.sessions[index];
        s.served = true;
        s.display = display;
        (
            m.version.clone(),
            s.args.clone(),
            m.ended[index].clone(),
            m.key.clone(),
            m.fps,
            bench,
            index,
            m.cameras.clone(),
            m.uhid,
            display,
        )
    };
    let result = (|| -> io::Result<()> {
        let arg = |k: &str| args.get(k).cloned().unwrap_or_default();
        let max = arg("max_size").parse().unwrap_or(1280u32);
        let max_fps = arg("max_fps").parse().unwrap_or(60u32).clamp(1, fps.max(1));
        let source = args
            .get("source")
            .cloned()
            .unwrap_or_else(|| "display".into());
        let control = arg("control") != "0";
        // (CLOCK, and DEADLINE as companion 0.3.1's helper)
        let mut caps: u16 = 0x01 | 0x40 | 0x400;
        match source.as_str() {
            "camera" => caps |= 0x80,
            "app" => caps |= 0x100 | 0x1e,
            _ => caps |= 0x20 | if control { 0x1e } else { 0 },
        }
        if uhid && control {
            caps |= 0x200;
        }
        // (run from a companion APK - no jar to delete - its protocol is
        // the phone's apk_helper_protocol)
        let protocol = if args.contains_key("cleanup") {
            1
        } else {
            slot.phone.lock().unwrap().apk_helper_protocol
        };
        let mut hello = b"AXMR".to_vec();
        hello.extend_from_slice(&protocol.to_be_bytes());
        hello.extend_from_slice(&caps.to_be_bytes());
        hello.extend_from_slice(version.as_bytes());
        peer.send(&packet(1, 0, 0, &hello))?;
        // the source: its stream's size and pictures
        let camera_for = |id: Option<&str>, facing: Option<u8>| -> Option<FakeCamera> {
            cameras
                .iter()
                .find(|c| match (id, facing) {
                    (Some(id), _) => c.id == id,
                    (None, Some(f)) => c.facing == f,
                    (None, None) => true,
                })
                .cloned()
        };
        let pick_size = |c: &FakeCamera, w: u16, h: u16| -> (u32, u32) {
            if w > 0 && h > 0 {
                return (w as u32, h as u32);
            }
            c.sizes
                .iter()
                .find(|(w, h)| (*w.max(h) as u32) <= max)
                .or(c.sizes.last())
                .map(|&(w, h)| (w as u32, h as u32))
                .unwrap_or((160, 112))
        };
        let new_stream = |w: u32, h: u32, colour: Option<[u8; 3]>| Stream {
            w,
            h,
            plain: colour.map(|c| plain_stream(w, h, c)),
            config: crate::h264::TestEncoder::new(w, h).config(),
        };
        let mut stream;
        let display_id = display.unwrap_or(0);
        match source.as_str() {
            "camera" => {
                peer.send(&cameras_packet(&cameras))?;
                let facing = match arg("camera_facing").as_str() {
                    "front" => Some(0),
                    "back" => Some(1),
                    "external" => Some(2),
                    _ => None,
                };
                let id = args.get("camera_id").map(String::as_str);
                let Some(c) = camera_for(id, facing) else {
                    peer.send(&packet(7, 0, 0, b"camera"))?;
                    return Ok(());
                };
                let (cw, ch) = arg("camera_size")
                    .split_once('x')
                    .and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)))
                    .unwrap_or((0u16, 0u16));
                let (w, h) = pick_size(&c, cw, ch);
                slot.phone.lock().unwrap().mirror.sessions[index].camera = Some(c.id.clone());
                peer.send(&source_packet(1, 0, &c.id))?;
                peer.send(&format_packet(w, h, w, h))?;
                stream = new_stream(w, h, Some(c.colour));
            }
            "app" => {
                let pkg = arg("start_app");
                if slot.phone.lock().unwrap().mirror.broken_apps.contains(&pkg) {
                    peer.send(&packet(7, 0, 0, b"app"))?;
                    return Ok(());
                }
                let (dw, dh) = arg("display_size")
                    .split_once('x')
                    .and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)))
                    .unwrap_or((1080u32, 2400u32));
                let (w, h) = crate::screen::stream_size(dw, dh, max);
                let (w, h) = ((w & !7).max(8), (h & !7).max(8));
                peer.send(&source_packet(2, display_id, &pkg))?;
                peer.send(&format_packet(w, h, w, h))?;
                stream = new_stream(w, h, Some([150, 60, 200]));
            }
            _ => {
                let (dw, dh) = bench
                    .as_ref()
                    .map(|b| (b.width, b.height))
                    .unwrap_or((1080, 2400));
                let (w, h) = crate::screen::stream_size(dw, dh, max);
                let (w, h) = (w & !7, h & !7);
                peer.send(&source_packet(0, 0, ""))?;
                peer.send(&format_packet(w, h, dw, dh))?;
                // a plain stream without a bench screen: three colours
                stream = Stream {
                    w,
                    h,
                    plain: bench.is_none().then(|| {
                        let pics: Vec<buddy_media::Rgba> =
                            [[200u8, 40, 40], [40, 200, 40], [40, 40, 200]]
                                .iter()
                                .map(|c| buddy_media::Rgba {
                                    width: w,
                                    height: h,
                                    pixels: [c[0], c[1], c[2], 255].repeat((w * h) as usize),
                                })
                                .collect();
                        let s = crate::h264::TestStream::new(&pics);
                        Arc::new(Mutex::new((s.keys, s.deltas)))
                    }),
                    config: crate::h264::TestEncoder::new(w, h).config(),
                };
            }
        }
        // the control messages, on a thread of their own
        let (ptx, prx) = crossbeam_channel::unbounded::<Vec<u8>>();
        let (switch_tx, switch_rx) = crossbeam_channel::unbounded::<(String, u16, u16)>();
        // (input goes the other way than the pictures: a few bytes of it do
        // not wait behind them for the wire - the latency stays)
        let mut rd = peer.stream.linked_clone(true)?.own_uplink();
        let stop = Arc::new(AtomicBool::new(false));
        let (stop2, key2, phone, bench2) =
            (stop.clone(), key.clone(), slot.phone.clone(), bench.clone());
        let source2 = source.clone();
        let cams2 = cameras.clone();
        thread::spawn(move || {
            let mut head = [0u8; 3];
            // (DEADLINE: input read past it is not done - a release is, if
            // its press was; companion 0.3.1's Deadline)
            let mut deadline: Option<u64> = None;
            let mut pressed: std::collections::BTreeSet<u8> = Default::default();
            let error = |t: u8, text: &str| {
                let mut p = vec![t];
                p.extend_from_slice(text.as_bytes());
                packet(8, 0, 0, &p)
            };
            while rd.read_exact(&mut head).is_ok() {
                let len = u16::from_be_bytes([head[1], head[2]]) as usize;
                let mut body = vec![0u8; len];
                if rd.read_exact(&mut body).is_err() {
                    break;
                }
                if head[0] == 14 && body.len() == 8 {
                    deadline = Some(u64::from_be_bytes(body[..8].try_into().unwrap()));
                    phone.lock().unwrap().mirror.deadlines += 1;
                    continue;
                }
                let late = deadline.is_some_and(|d| crate::screen::now_us() > d);
                if late {
                    let release = match head[0] {
                        1 if body.len() == 8 => {
                            matches!(body[0], 1 | 3) && pressed.contains(&body[1])
                        }
                        2 if body.len() == 13 => body[0] == 1,
                        _ => false,
                    };
                    if matches!(head[0], 1 | 2 | 3 | 4 | 12) && !release {
                        phone.lock().unwrap().mirror.late += 1;
                        continue;
                    }
                }
                if head[0] == 8 && body.len() == 8 {
                    let delay = {
                        let mut p = phone.lock().unwrap();
                        // (the tag, the value's low byte: 0 is the clock's)
                        p.mirror.clock_pings += u32::from(body[7] == 0);
                        p.mirror.ping_delay_ms
                    };
                    thread::sleep(Duration::from_millis(delay));
                }
                if head[0] == 1 && body.len() == 8 {
                    match body[0] {
                        0 => {
                            pressed.insert(body[1]);
                        }
                        1 | 3 => {
                            pressed.remove(&body[1]);
                        }
                        _ => {}
                    }
                }
                let mut ph = phone.lock().unwrap();
                let s = &mut ph.mirror.sessions[index];
                match head[0] {
                    1 if body.len() == 8 => {
                        if body[0] == 0
                            && let Some(b) = &bench2
                            && source2 == "display"
                        {
                            b.touch();
                        }
                        let x = u16::from_be_bytes([body[2], body[3]]);
                        let y = u16::from_be_bytes([body[4], body[5]]);
                        if source2 == "camera" {
                            let _ = ptx.send(error(1, "input unavailable"));
                        } else {
                            s.touches.push((body[0], x, y, display_id));
                        }
                    }
                    2 if body.len() == 13 => {
                        let code = u32::from_be_bytes([body[1], body[2], body[3], body[4]]);
                        s.keys.push((body[0] == 0, code, display_id));
                    }
                    5 => key2.store(true, Ordering::SeqCst),
                    8 if body.len() == 8 => {
                        let mut pong = body.clone();
                        pong.extend_from_slice(&crate::screen::now_us().to_be_bytes());
                        let _ = ptx.send(packet(5, 0, 0, &pong));
                    }
                    10 => {
                        let n = body.first().copied().unwrap_or(0) as usize;
                        let id =
                            String::from_utf8_lossy(body.get(1..1 + n).unwrap_or(&[])).into_owned();
                        let w = body
                            .get(1 + n..3 + n)
                            .map(|b| u16::from_be_bytes([b[0], b[1]]))
                            .unwrap_or(0);
                        let h = body
                            .get(3 + n..5 + n)
                            .map(|b| u16::from_be_bytes([b[0], b[1]]))
                            .unwrap_or(0);
                        if source2 != "camera" {
                            let _ = ptx.send(error(10, "no camera"));
                        } else if !cams2.iter().any(|c| c.id == id) {
                            let _ = ptx.send(error(10, "no such camera"));
                        } else {
                            let _ = switch_tx.send((id, w, h));
                        }
                    }
                    11 if body.len() == 3 => {
                        let id = u16::from_be_bytes([body[0], body[1]]);
                        if !(uhid && control) {
                            let _ = ptx.send(error(11, "uhid unavailable"));
                        } else if let std::collections::btree_map::Entry::Vacant(e) =
                            s.hid_open.entry(id)
                        {
                            e.insert(body[2]);
                            s.hid_made.push((id, body[2]));
                            let mut p = id.to_be_bytes().to_vec();
                            p.push(1);
                            let _ = ptx.send(packet(11, 0, 0, &p));
                        } else {
                            let _ = ptx.send(error(11, "uhid: the id is open"));
                        }
                    }
                    12 if body.len() >= 3 => {
                        let id = u16::from_be_bytes([body[0], body[1]]);
                        let want = match s.hid_open.get(&id) {
                            Some(1) => Some(8),
                            Some(_) => Some(15),
                            None => None,
                        };
                        match want {
                            Some(n) if n == body.len() - 2 => {
                                s.hid_reports.push((id, body[2..].to_vec()))
                            }
                            Some(_) => {
                                let _ = ptx.send(error(12, "uhid: a report of the wrong size"));
                            }
                            None => {
                                let _ = ptx.send(error(12, "uhid: no such device"));
                            }
                        }
                    }
                    13 if body.len() == 2 => {
                        let id = u16::from_be_bytes([body[0], body[1]]);
                        if s.hid_open.remove(&id).is_some() {
                            let mut p = id.to_be_bytes().to_vec();
                            p.push(0);
                            let _ = ptx.send(packet(11, 0, 0, &p));
                        }
                    }
                    _ => {}
                }
                s.controls.push((head[0], body.clone()));
                ph.mirror
                    .controls_at
                    .push((std::time::Instant::now(), head[0], body.clone()));
                ph.mirror.controls.push((head[0], body));
                drop(ph);
                if head[0] == 9 {
                    break;
                }
            }
            stop2.store(true, Ordering::SeqCst);
        });
        let (mut need_key, mut was_touched, mut frame_num, mut n) = (true, false, 0u32, 0usize);
        while !stop.load(Ordering::SeqCst) {
            for p in prx.try_iter() {
                peer.send(&p)?;
            }
            // another camera, another size: SOURCE, FORMAT, a new stream
            for (id, cw, ch) in switch_rx.try_iter() {
                if let Some(c) = camera_for(Some(&id), None) {
                    let (w, h) = pick_size(&c, cw, ch);
                    slot.phone.lock().unwrap().mirror.sessions[index].camera = Some(c.id.clone());
                    peer.send(&source_packet(1, 0, &c.id))?;
                    peer.send(&format_packet(w, h, w, h))?;
                    stream = new_stream(w, h, Some(c.colour));
                    need_key = true;
                }
            }
            let pts = crate::screen::now_us();
            let (i, keys, deltas) = match (&bench, &stream.plain) {
                (Some(b), None) => {
                    let touched = b.touched();
                    if touched != was_touched {
                        need_key = true;
                    }
                    was_touched = touched;
                    let (k, d) = b.h264(stream.w, stream.h);
                    (b.next_index(), k, d)
                }
                (_, Some(plain)) => {
                    let g = plain.lock().unwrap();
                    (n % 3, Arc::new(g.0.clone()), Arc::new(g.1.clone()))
                }
                (None, None) => unreachable!("a stream has pictures"),
            };
            if key.swap(false, Ordering::SeqCst) {
                need_key = true;
            }
            if need_key {
                peer.send(&packet(3, 1, pts, &stream.config))?;
                peer.send(&packet(4, 1, pts, &keys[i]))?;
                frame_num = 0;
                need_key = false;
            } else {
                frame_num += 1;
                let d = crate::h264::with_frame_num(&deltas[i], frame_num);
                peer.send(&packet(4, 0, pts, &d))?;
            }
            if let Some(b) = &bench
                && stream.plain.is_none()
            {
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
