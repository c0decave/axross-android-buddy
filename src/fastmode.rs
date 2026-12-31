//! The ADB fast mode - the user's explicit choice, never a fallback: a
//! small helper (axross-android-companion's `axross-adb-mirror`, its
//! docs/ADB-MIRROR.md) pushed to /data/local/tmp for the session and run
//! with `app_process` under the shell's rights. It mirrors the display
//! through MediaCodec's H.264 encoder at up to 60 pictures a second and
//! injects input through the InputManager - no companion, no
//! accessibility service, and therefore none of the companion's switches
//! or consents: the window says so before it starts and while it runs.
//!
//! The helper is a release asset of the companion, built reproducibly in
//! its CI; its SHA-256 is pinned here ([`PINNED`]) and checked before
//! every push to a phone, and again on the phone (`sha256sum`) before it
//! runs. It deletes its jar as soon as it has started; the session removes
//! it again at the end. Nothing is installed.
//!
//! The socket is an abstract one with a random name; the helper accepts
//! only a peer with the shell's (or root's) uid - adbd's forward - so no
//! app on the phone can take it over. Nothing of the screen or of input
//! is logged.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use buddy_adb::{Cancel, Conn, Ctl};
use buddy_companion::frame::MediaGate;
use buddy_companion::{MediaFrame, MediaType};
use buddy_device::Device;
use crossbeam_channel::{Receiver, Sender, bounded};

/// The helper's release (the companion's version that ships it).
pub const MIRROR_RELEASE: &str = "0.5.0";

/// Released helpers (the companion release's SHA256SUMS), newest first.
/// Empty until the companion release that carries the helper is out: the
/// fast mode is then unavailable, and a release build of the buddy is
/// refused (src/lib.rs).
pub const PINNED: &[(&str, &str)] = &[
    (
        "0.5.0",
        "31b998ee5ef9d705ae88d1c7b77b791a829aff9450f5fbdb60d160327c382d80",
    ),
    (
        "0.4.1",
        "7f2b7d9a9a50d09fc0668a4cbbd12d332d6fc8909fef9856c1b88b9fa6c1df70",
    ),
    (
        "0.4.0",
        "c3fc243cd370b50816627546e50546784ba64c3afb821e49fff7d0953a2e26d0",
    ),
    (
        "0.3.1",
        "f556e2f505b891a41562b4e32b0e83f18be1cea407172d8dfec7d524d7950a6f",
    ),
    (
        "0.3.0",
        "1094f3e7f3ae2bbfc21232c48469acadf5ce0fcec99d5c79a4c86cfc6a8b8812",
    ),
];

pub const MAIN_CLASS: &str = "io.github.c0decave.axross.mirror.Main";
/// The largest jar taken.
pub const MAX_JAR: u64 = 8 << 20;

pub fn jar_name(version: &str) -> String {
    format!("axross-adb-mirror-{version}.jar")
}

/// The release's download address, by its tag.
pub fn download_url(version: &str) -> String {
    format!(
        "https://github.com/{}/releases/download/v{version}/{}",
        crate::companion_get::REPOSITORY,
        jar_name(version)
    )
}

const fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// Whether `version` has a pinned digest.
pub const fn pinned(version: &str) -> bool {
    let mut i = 0;
    while i < PINNED.len() {
        if same(PINNED[i].0, version) && PINNED[i].1.len() == 64 {
            return true;
        }
        i += 1;
    }
    false
}

/// The tests' stand-in helper: `BUDDY_MIRROR_TEST_PIN` (a SHA-256 in hex)
/// replaces the pin - in a debug build only; or [`set_bench_pin`].
fn test_pin() -> Option<[u8; 32]> {
    if let Some(p) = *BENCH_PIN.get().unwrap_or(&None) {
        return Some(p);
    }
    if !cfg!(debug_assertions) {
        return None;
    }
    std::env::var("BUDDY_MIRROR_TEST_PIN")
        .ok()
        .and_then(|h| buddy_companion::setup::digest_bytes(&h))
}

static BENCH_PIN: std::sync::OnceLock<Option<[u8; 32]>> = std::sync::OnceLock::new();

/// The benchmark (examples/bench_stream.rs, a release build): the fake
/// helper's digest in the pin's place. Code in this process only - no
/// environment, file or setting reaches it.
#[doc(hidden)]
pub fn set_bench_pin(digest: [u8; 32]) {
    let _ = BENCH_PIN.set(Some(digest));
}

/// The pin of the helper this build uses.
pub fn pin() -> Option<[u8; 32]> {
    test_pin().or_else(|| {
        PINNED
            .iter()
            .find(|(v, _)| *v == MIRROR_RELEASE)
            .and_then(|(_, h)| buddy_companion::setup::digest_bytes(h))
    })
}

pub fn hex(d: &[u8]) -> String {
    d.iter().map(|b| format!("{b:02x}")).collect()
}

/// The bytes are the pinned helper, or why not.
pub fn verify(jar: &[u8]) -> Result<(), String> {
    // (or the helper a verified companion release's signed SHA256SUMS
    // lists: src/companion_update.rs)
    if crate::companion_update::jar_trusted("mirror", jar) {
        return Ok(());
    }
    let want = pin().ok_or_else(|| {
        format!("the fast mode's helper {MIRROR_RELEASE} is not pinned in this build")
    })?;
    let have = crate::companion_get::sha256(jar);
    if have == want {
        Ok(())
    } else {
        Err(format!(
            "the helper is not the pinned {MIRROR_RELEASE} build (its SHA-256 is {}): not used",
            hex(&have)
        ))
    }
}

/// Where a downloaded helper is kept.
pub fn cache_path() -> Option<PathBuf> {
    crate::companion_get::cache_dir().map(|d| d.join(jar_name(MIRROR_RELEASE)))
}

/// The helper beside the program (the release archive carries it) or
/// downloaded earlier - checked against its pin (None: none, or not it).
// gui-worker: read on the link's worker (fast mode start)
pub fn find_jar() -> Option<Vec<u8>> {
    let mut places: Vec<PathBuf> = crate::companion_get::bundle_dirs()
        .into_iter()
        .map(|d| d.join(jar_name(MIRROR_RELEASE)))
        .collect();
    places.extend(cache_path());
    if let Some(d) = std::env::var_os("BUDDY_MIRROR_JAR") {
        places.insert(0, PathBuf::from(d));
    }
    for p in places {
        let Ok(meta) = std::fs::metadata(&p) else {
            continue;
        };
        if meta.len() > MAX_JAR {
            continue;
        }
        match std::fs::read(&p) {
            Ok(b) if verify(&b).is_ok() => return Some(b),
            Ok(_) => log::warn!("fast mode: a helper that is not the pinned build, left alone"),
            Err(e) => log::warn!("fast mode: the helper could not be read: {e}"),
        }
    }
    None
}

/// The helper from the companion's GitHub release (an explicit click),
/// checked against its pin, kept in the cache folder.
// gui-worker: on a worker only (ops)
pub fn download() -> Result<PathBuf, String> {
    #[cfg(feature = "net")]
    {
        if pin().is_none() {
            return Err(format!(
                "the fast mode's helper {MIRROR_RELEASE} is not pinned in this build"
            ));
        }
        let web = crate::companion_get::Web::new(true, Duration::from_secs(30));
        let bytes = crate::companion_get::fetch(
            &web,
            &download_url(MIRROR_RELEASE),
            MAX_JAR,
            &crate::companion_get::Allowed::github(),
        )?;
        verify(&bytes)?;
        let path = cache_path().ok_or("no private cache folder on this computer")?;
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d).map_err(|e| format!("the cache folder: {e}"))?;
        }
        // (a part file of its own, O_EXCL and 0600, then renamed: never
        // written through a file someone put there - review 020-security I4)
        let dir = path
            .parent()
            .ok_or("no cache folder to keep the helper in")?;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("no cache folder to keep the helper in")?;
        crate::companion_update::write_new(dir, name, &bytes)
            .map_err(|e| format!("the cache folder: {e}"))?;
        Ok(path)
    }
    #[cfg(not(feature = "net"))]
    {
        Err("this build has no network access: use the helper beside the program".into())
    }
}

/// The wire (docs/ADB-MIRROR.md in the companion; its byte vectors are
/// tested on both sides).
pub mod wire {
    pub const HEADER: usize = 14;
    pub const MAX_PAYLOAD: usize = 16 << 20;

    pub const HELLO: u8 = 1;
    pub const FORMAT: u8 = 2;
    pub const CONFIG: u8 = 3;
    pub const FRAME: u8 = 4;
    pub const PONG: u8 = 5;
    pub const STATS: u8 = 6;
    pub const BYE: u8 = 7;
    pub const ERROR: u8 = 8;
    pub const CAMERAS: u8 = 9;
    pub const SOURCE: u8 = 10;
    pub const HID: u8 = 11;

    pub const CAP_VIDEO: u16 = 1;
    pub const CAP_TOUCH: u16 = 2;
    pub const CAP_KEYS: u16 = 4;
    pub const CAP_TEXT: u16 = 8;
    pub const CAP_SCROLL: u16 = 16;
    pub const CAP_ADAPT: u16 = 32;
    pub const CAP_CLOCK: u16 = 64;
    /// The source is a camera (CAMERAS, CAMERA).
    pub const CAP_CAMERA: u16 = 0x80;
    /// The source is a display of the session's own (an app on it).
    pub const CAP_DISPLAY: u16 = 0x100;
    /// /dev/uhid could be opened: HID devices work.
    pub const CAP_UHID: u16 = 0x200;
    /// DEADLINE is taken: input past its deadline is not done (companion
    /// 0.3.1's helper; confirmation review M3).
    pub const CAP_DEADLINE: u16 = 0x400;

    /// SOURCE's kinds.
    pub const SOURCE_DISPLAY: u8 = 0;
    pub const SOURCE_CAMERA: u8 = 1;
    pub const SOURCE_APP: u8 = 2;

    /// HID's events.
    pub const HID_CLOSED: u8 = 0;
    pub const HID_OPENED: u8 = 1;

    /// A packet's header: (type, flags, length, pts_us).
    pub fn header(h: &[u8; HEADER]) -> Result<(u8, u8, usize, u64), String> {
        let len = u32::from_be_bytes([h[2], h[3], h[4], h[5]]) as usize;
        if len > MAX_PAYLOAD {
            return Err("fast mode: a packet too large".into());
        }
        let pts = u64::from_be_bytes(h[6..14].try_into().unwrap());
        Ok((h[0], h[1], len, pts))
    }

    pub fn packet(t: u8, flags: u8, pts: u64, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![t, flags];
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        out.extend_from_slice(&pts.to_be_bytes());
        out.extend_from_slice(payload);
        out
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Hello {
        pub protocol: u16,
        pub caps: u16,
        pub version: String,
    }

    pub fn hello(p: &[u8]) -> Result<Hello, String> {
        if p.len() < 8 || &p[..4] != b"AXMR" {
            return Err("fast mode: not the helper".into());
        }
        Ok(Hello {
            protocol: u16::from_be_bytes([p[4], p[5]]),
            caps: u16::from_be_bytes([p[6], p[7]]),
            version: String::from_utf8_lossy(&p[8..]).chars().take(40).collect(),
        })
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Format {
        pub width: u32,
        pub height: u32,
        pub display_w: u32,
        pub display_h: u32,
        pub rotation: u16,
    }

    pub fn format(p: &[u8]) -> Result<Format, String> {
        if p.len() < 18 {
            return Err("fast mode: a short FORMAT".into());
        }
        let u = |i: usize| u32::from_be_bytes(p[i..i + 4].try_into().unwrap());
        Ok(Format {
            width: u(0),
            height: u(4),
            display_w: u(8),
            display_h: u(12),
            rotation: u16::from_be_bytes([p[16], p[17]]),
        })
    }

    /// A camera's facing (CAMERAS, and the `camera_facing` argument).
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum Facing {
        Front = 0,
        Back = 1,
        External = 2,
    }

    impl Facing {
        pub fn arg(self) -> &'static str {
            match self {
                Facing::Front => "front",
                Facing::Back => "back",
                Facing::External => "external",
            }
        }
    }

    /// One camera as CAMERAS lists it.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Camera {
        pub id: String,
        pub facing: Facing,
        /// The sensor's orientation in degrees (the picture is unturned).
        pub orientation: u16,
        pub max_fps: u16,
        /// (width, height), largest first.
        pub sizes: Vec<(u16, u16)>,
    }

    /// A camera id as the helper takes it (no shell meaning, ever).
    pub fn camera_id_ok(id: &str) -> bool {
        (1..=32).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    }

    /// CAMERAS (at most 16 cameras of at most 32 sizes: more is refused).
    pub fn cameras(p: &[u8]) -> Result<Vec<Camera>, String> {
        fn take<'a>(p: &'a [u8], i: &mut usize, n: usize) -> Result<&'a [u8], String> {
            let s = p
                .get(*i..*i + n)
                .ok_or_else(|| "fast mode: a bad CAMERAS".to_owned())?;
            *i += n;
            Ok(s)
        }
        let bad = || "fast mode: a bad CAMERAS".to_owned();
        let u16_at = |b: &[u8]| u16::from_be_bytes([b[0], b[1]]);
        let mut i = 0usize;
        let count = take(p, &mut i, 1)?[0] as usize;
        if count > 16 {
            return Err(bad());
        }
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            let n = take(p, &mut i, 1)?[0] as usize;
            let id = String::from_utf8(take(p, &mut i, n)?.to_vec()).map_err(|_| bad())?;
            if !camera_id_ok(&id) {
                return Err(bad());
            }
            let facing = match take(p, &mut i, 1)?[0] {
                0 => Facing::Front,
                1 => Facing::Back,
                _ => Facing::External,
            };
            let orientation = u16_at(take(p, &mut i, 2)?);
            let max_fps = u16_at(take(p, &mut i, 2)?);
            let sizes_n = take(p, &mut i, 1)?[0] as usize;
            if sizes_n > 32 {
                return Err(bad());
            }
            let mut sizes = Vec::with_capacity(sizes_n);
            for _ in 0..sizes_n {
                let w = u16_at(take(p, &mut i, 2)?);
                let h = u16_at(take(p, &mut i, 2)?);
                sizes.push((w, h));
            }
            out.push(Camera {
                id,
                facing,
                orientation,
                max_fps,
                sizes,
            });
        }
        if i != p.len() {
            return Err(bad());
        }
        Ok(out)
    }

    /// What is captured (SOURCE).
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct Source {
        pub kind: u8,
        /// The display shown (0: the main one; an app's display's id).
        pub display: u32,
        /// The camera's id, the app's package (empty for the main display).
        pub name: String,
    }

    pub fn source(p: &[u8]) -> Result<Source, String> {
        if p.len() < 5 || p.len() > 5 + 256 {
            return Err("fast mode: a bad SOURCE".into());
        }
        Ok(Source {
            kind: p[0],
            display: u32::from_be_bytes([p[1], p[2], p[3], p[4]]),
            name: String::from_utf8_lossy(&p[5..])
                .chars()
                .filter(|c| !c.is_control())
                .take(200)
                .collect(),
        })
    }

    /// HID: (the device's id, opened).
    pub fn hid(p: &[u8]) -> Result<(u16, bool), String> {
        if p.len() != 3 {
            return Err("fast mode: a bad HID".into());
        }
        Ok((u16::from_be_bytes([p[0], p[1]]), p[2] == HID_OPENED))
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Touch {
        Down = 0,
        Up = 1,
        Move = 2,
        Cancel = 3,
    }

    /// A control message (PC to helper).
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum Control {
        /// x, y: fractions of the display times 65535.
        Touch {
            action: Touch,
            pointer: u8,
            x: u16,
            y: u16,
            pressure: u16,
        },
        Key {
            down: bool,
            code: u32,
            repeat: u32,
            meta: u32,
        },
        Text(String),
        Scroll {
            x: u16,
            y: u16,
            h: i16,
            v: i16,
        },
        Keyframe,
        BitRate(u32),
        MaxSize(u16),
        Ping(u64),
        Bye,
        /// Another camera (its id as CAMERAS names it), another size (0 x 0:
        /// the helper picks one by max_size).
        Camera {
            id: String,
            width: u16,
            height: u16,
        },
        /// A HID device made (kind: crate::hid::KEYBOARD, GAMEPAD).
        HidOpen {
            id: u16,
            kind: u8,
        },
        HidInput {
            id: u16,
            report: Vec<u8>,
        },
        HidClose(u16),
        /// The deadline of the input that follows, in the helper's clock
        /// (System.nanoTime() / 1000, PONG's): input the helper reads after
        /// it is not done (a release is, a HID report becomes the device's
        /// neutral one) - CAP_DEADLINE.
        Deadline(u64),
    }

    impl Control {
        /// Input the phone's user would see done: what a deadline covers.
        pub fn is_input(&self) -> bool {
            matches!(
                self,
                Control::Touch { .. }
                    | Control::Key { .. }
                    | Control::Text(_)
                    | Control::Scroll { .. }
                    | Control::HidInput { .. }
            )
        }
    }

    /// A fraction 0..1 as the wire's u16.
    pub fn frac(f: f32) -> u16 {
        (f.clamp(0.0, 1.0) * 65535.0).round() as u16
    }

    impl Control {
        pub fn bytes(&self) -> Vec<u8> {
            let (t, p): (u8, Vec<u8>) = match self {
                Control::Touch {
                    action,
                    pointer,
                    x,
                    y,
                    pressure,
                } => {
                    let mut p = vec![*action as u8, *pointer];
                    p.extend_from_slice(&x.to_be_bytes());
                    p.extend_from_slice(&y.to_be_bytes());
                    p.extend_from_slice(&pressure.to_be_bytes());
                    (1, p)
                }
                Control::Key {
                    down,
                    code,
                    repeat,
                    meta,
                } => {
                    let mut p = vec![if *down { 0 } else { 1 }];
                    for v in [code, repeat, meta] {
                        p.extend_from_slice(&v.to_be_bytes());
                    }
                    (2, p)
                }
                Control::Text(t) => {
                    // (at most 4096 bytes, cut at a character)
                    let mut end = t.len().min(4096);
                    while !t.is_char_boundary(end) {
                        end -= 1;
                    }
                    (3, t.as_bytes()[..end].to_vec())
                }
                Control::Scroll { x, y, h, v } => {
                    let mut p = Vec::new();
                    p.extend_from_slice(&x.to_be_bytes());
                    p.extend_from_slice(&y.to_be_bytes());
                    p.extend_from_slice(&h.to_be_bytes());
                    p.extend_from_slice(&v.to_be_bytes());
                    (4, p)
                }
                Control::Keyframe => (5, Vec::new()),
                Control::BitRate(b) => (6, (*b).clamp(250_000, 32_000_000).to_be_bytes().to_vec()),
                Control::MaxSize(s) => (7, s.to_be_bytes().to_vec()),
                Control::Ping(v) => (8, v.to_be_bytes().to_vec()),
                Control::Bye => (9, Vec::new()),
                Control::Camera { id, width, height } => {
                    let mut p = vec![id.len().min(32) as u8];
                    p.extend_from_slice(&id.as_bytes()[..id.len().min(32)]);
                    p.extend_from_slice(&width.to_be_bytes());
                    p.extend_from_slice(&height.to_be_bytes());
                    (10, p)
                }
                Control::HidOpen { id, kind } => {
                    let mut p = id.to_be_bytes().to_vec();
                    p.push(*kind);
                    (11, p)
                }
                Control::HidInput { id, report } => {
                    let mut p = id.to_be_bytes().to_vec();
                    p.extend_from_slice(&report[..report.len().min(64)]);
                    (12, p)
                }
                Control::HidClose(id) => (13, id.to_be_bytes().to_vec()),
                Control::Deadline(us) => (14, us.to_be_bytes().to_vec()),
            };
            let mut out = vec![t];
            out.extend_from_slice(&(p.len() as u16).to_be_bytes());
            out.extend_from_slice(&p);
            out
        }
    }
}

/// What the helper shows: the main display, a camera (Android 12+) or a
/// display of its own with one app on it (Android 10+).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Source {
    #[default]
    Display,
    Camera {
        /// A camera by its id (else by `facing`, else the first).
        id: Option<String>,
        facing: Option<wire::Facing>,
        /// Its capture size (else the largest within max_size).
        size: Option<(u32, u32)>,
    },
    App {
        package: String,
        /// The display's size (else the main display's) and density.
        size: Option<(u32, u32)>,
        dpi: Option<u32>,
    },
}

/// The oldest Android (API level) for a camera and an app's display.
pub const CAMERA_SDK: u32 = 31;
pub const APP_SDK: u32 = 29;

/// An Android package name as the helper takes it: at least two
/// dot-separated parts of `[A-Za-z][A-Za-z0-9_]*`, at most 200 characters
/// (it goes into the helper's command line: nothing else is let through).
pub fn package_ok(p: &str) -> bool {
    p.len() <= 200
        && p.split('.').count() >= 2
        && p.split('.').all(|part| {
            let mut b = part.bytes();
            b.next().is_some_and(|c| c.is_ascii_alphabetic())
                && b.all(|c| c.is_ascii_alphanumeric() || c == b'_')
        })
}

/// What the helper is started with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FastParams {
    pub max_size: u32,
    pub bit_rate: u32,
    pub max_fps: u32,
    pub source: Source,
    /// Input (touch, keys, text, HID); off for a camera.
    pub control: bool,
}

impl Default for FastParams {
    fn default() -> Self {
        FastParams {
            max_size: 1280,
            bit_rate: 8_000_000,
            max_fps: 60,
            source: Source::Display,
            control: true,
        }
    }
}

/// The helper's arguments after `version=` and `socket=` (docs/ADB-MIRROR.md
/// in the companion, "Start"): every value a number or checked here, so
/// nothing in it means anything to adbd's shell. Err: a value that is not
/// taken (a package or camera id that is not one).
pub fn source_args(params: &FastParams) -> Result<String, String> {
    let mut a = format!(
        "max_size={} bit_rate={} max_fps={} video=1 control={}",
        params.max_size,
        params.bit_rate.clamp(250_000, 32_000_000),
        params.max_fps.clamp(1, 60),
        u8::from(params.control)
    );
    let size = |(w, h): (u32, u32)| format!("{w}x{h}");
    match &params.source {
        Source::Display => {}
        Source::Camera {
            id,
            facing,
            size: s,
        } => {
            a.push_str(" source=camera");
            match (id, facing) {
                (Some(id), _) => {
                    if !wire::camera_id_ok(id) {
                        return Err("not a camera id".into());
                    }
                    a.push_str(&format!(" camera_id={id}"));
                }
                (None, Some(f)) => a.push_str(&format!(" camera_facing={}", f.arg())),
                (None, None) => {}
            }
            if let Some((w, h)) = *s {
                if !(16..=8192).contains(&w)
                    || !(16..=8192).contains(&h)
                    || w % 8 != 0
                    || h % 8 != 0
                {
                    return Err("not a camera size".into());
                }
                a.push_str(&format!(" camera_size={}", size((w, h))));
            }
        }
        Source::App {
            package,
            size: s,
            dpi,
        } => {
            if !package_ok(package) {
                return Err("not an app's package name".into());
            }
            a.push_str(&format!(" source=app start_app={package}"));
            if let Some((w, h)) = *s {
                if !(200..=4096).contains(&w) || !(200..=4096).contains(&h) {
                    return Err("not a display size".into());
                }
                a.push_str(&format!(" display_size={}", size((w, h))));
            }
            if let Some(d) = *dpi {
                a.push_str(&format!(" display_dpi={}", d.clamp(72, 1000)));
            }
        }
    }
    Ok(a)
}

/// A running helper and its connection.
pub struct FastSession {
    pub hello: wire::Hello,
    pub format: Arc<Mutex<Option<wire::Format>>>,
    pub media: Receiver<MediaFrame>,
    pub gate: Arc<MediaGate>,
    /// The clock PINGs' PONGs: when the PING went, the phone's time in us,
    /// when the PONG came.
    pub pongs: Receiver<(Instant, u64, Instant)>,
    /// The helper's ERROR packets (a control message it could not do).
    pub errors: Receiver<String>,
    /// CAMERAS (a camera's session), SOURCE (what is shown), HID (a
    /// device opened or closed: id, opened).
    pub cameras: Arc<Mutex<Option<Vec<wire::Camera>>>>,
    pub source: Arc<Mutex<Option<wire::Source>>>,
    pub hid: Receiver<(u16, bool)>,
    ctl: Sender<Vec<u8>>,
    /// The writer's queue, for [`FastSession::drop_queued`].
    ctl_rx: Receiver<Vec<u8>>,
    /// When the helper's last packet came (any packet: a picture, a PONG).
    last_packet: Arc<Mutex<Instant>>,
    /// The helper's clock against this side's (from the PONGs): what input
    /// deadlines are written in.
    clock: Arc<HelperClock>,
    closed: Arc<AtomicBool>,
    reason: Arc<Mutex<Option<String>>>,
    sock: Conn,
    process: Conn,
    dev: Device,
    /// Where the helper runs from (a pushed jar is deleted at the end).
    placed: crate::helper_source::Placed,
    /// How the helper got onto the phone (the window says it).
    pub way: crate::helper_source::HelperWay,
}

// gui-worker: the link's thread uses a session (crate::link::Supervisor)
impl FastSession {
    pub fn is_open(&self) -> bool {
        !self.closed.load(Ordering::Acquire)
    }

    pub fn reason(&self) -> String {
        self.reason
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| "closed".into())
    }

    /// A control message (never waits: a full queue drops it, said false).
    /// Input goes with its deadline where the helper takes one
    /// ([`HelperClock::stamp`]).
    pub fn send(&self, c: &wire::Control) -> bool {
        let deadline = self.has(wire::CAP_DEADLINE);
        self.ctl
            .try_send(self.clock.stamp(c, deadline, Instant::now()))
            .is_ok()
    }

    pub fn has(&self, cap: u16) -> bool {
        self.hello.caps & cap != 0
    }

    /// Asks for the helper's clock when it is time (every session's loop
    /// calls it): without fresh measurements input deadlines go wrong.
    pub fn keep_clock(&self) {
        if self.has(wire::CAP_CLOCK) && self.clock.ping_due(Instant::now()) {
            self.send(&wire::Control::Ping(PING_CLOCK));
        }
    }

    /// Whether input reaches the phone too late now
    /// ([`HelperClock::input_late`]).
    pub fn input_late(&self) -> bool {
        self.clock.input_late()
    }

    /// How long the helper has sent nothing (no picture, no PONG): the
    /// heartbeat's measure (review 020-robustness M1).
    pub fn silent_for(&self) -> Duration {
        self.last_packet.lock().unwrap().elapsed()
    }

    /// Control messages still queued for the writer, dropped: input made
    /// before the phone went quiet is never done late. How many went.
    pub fn drop_queued(&self) -> usize {
        self.ctl_rx.try_iter().count()
    }

    /// A sender of control messages for another thread (a gamepad's
    /// reader): never waits either.
    pub fn sender(&self) -> ControlSender {
        ControlSender(
            self.ctl.clone(),
            self.clock.clone(),
            self.has(wire::CAP_DEADLINE),
        )
    }
}

/// Control messages from another thread than the session's owner.
#[derive(Clone)]
pub struct ControlSender(Sender<Vec<u8>>, Arc<HelperClock>, bool);

impl ControlSender {
    /// Never waits: a full queue drops it, said false.
    pub fn send(&self, c: &wire::Control) -> bool {
        self.0
            .try_send(self.1.stamp(c, self.2, Instant::now()))
            .is_ok()
    }
}

/// How long input may take to reach the helper and still be done
/// (confirmation review M3): a tap made before a silent drop is never done
/// when the link comes back.
pub const INPUT_DEADLINE: Duration = Duration::from_millis(1500);

/// How often the helper's clock is asked for again ([`FastSession::keep_clock`]).
pub const HELPER_CLOCK_EVERY: Duration = Duration::from_secs(2);

/// A clock PING with no answer for this long is given up and another one
/// sent. Else only one is on its way at a time: a stalled link then holds
/// at most one or two of them, and their late answers cannot push the good
/// measurements out.
pub const CLOCK_PING_LOST: Duration = Duration::from_secs(10);

/// The measurements the estimate is taken from: the newest so many.
pub const CLOCK_SAMPLES: usize = 5;

/// A PING's tag (its value's low byte): a clock measurement.
pub const PING_CLOCK: u64 = 0;
/// A PING's tag: the heartbeat. Not measured with: it is sent into silence.
pub const PING_ALIVE: u64 = 1;

/// The helper's clock (µs of System.nanoTime) against this side's, which
/// input deadlines are written in.
///
/// A PING carries the time it was sent, so its PONG bounds `phone - here`
/// from both sides: above by `phone - sent` (too high by the way to the
/// phone), below by `phone - arrived` (too low by the way back, where the
/// pictures queue: seconds, on a slow link). The estimate is the smallest
/// upper bound of the last [`CLOCK_SAMPLES`] PONGs, so input counts as late
/// when it took [`INPUT_DEADLINE`] longer to the phone than the quickest of
/// those PINGs did, however late the answers come back. A measurement the
/// lower bound of a newer one rules out (a sleep, a clock that stood) goes
/// at once; a way that got slower for good is taken on once the older
/// measurements are gone.
#[derive(Debug)]
pub struct HelperClock {
    epoch: Instant,
    /// `phone - here` in µs; [`NO_OFFSET`] until a PONG came (lock-free:
    /// input is stamped on any thread, the GUI's too).
    offset: AtomicI64,
    /// The upper bounds, oldest first (the reader thread's).
    samples: Mutex<VecDeque<i64>>,
    /// The last measured PING took so much longer to the phone than the
    /// quickest one that input sent with it was not done.
    late: AtomicBool,
    /// When the last clock PING was made, and when the last answered one
    /// was (µs since `epoch`; 0: none).
    pinged: AtomicU64,
    answered: AtomicU64,
}

const NO_OFFSET: i64 = i64::MIN;

impl HelperClock {
    pub fn new() -> HelperClock {
        HelperClock::at(Instant::now())
    }

    /// A clock that counts from `epoch` (the tests' virtual time).
    pub fn at(epoch: Instant) -> HelperClock {
        HelperClock {
            epoch,
            offset: AtomicI64::new(NO_OFFSET),
            samples: Mutex::default(),
            late: AtomicBool::new(false),
            pinged: AtomicU64::new(0),
            answered: AtomicU64::new(0),
        }
    }

    fn since(&self, t: Instant) -> u64 {
        u64::try_from(t.saturating_duration_since(self.epoch).as_micros()).unwrap_or(u64::MAX)
    }

    /// Whether a clock PING is to be sent at `now`.
    pub fn ping_due(&self, now: Instant) -> bool {
        let sent = self.pinged.load(Ordering::Acquire);
        if sent == 0 {
            return true;
        }
        let ago = Duration::from_micros(self.since(now).saturating_sub(sent));
        ago >= CLOCK_PING_LOST
            || (ago >= HELPER_CLOCK_EVERY && self.answered.load(Ordering::Acquire) >= sent)
    }

    /// A PONG (the PING's value back and the phone's time), as it came at
    /// `at`. A clock PING's: when it was sent.
    // gui-worker: the helper's reader thread
    pub fn pong(&self, echo: u64, phone_us: u64, at: Instant) -> Option<Instant> {
        let (sent, here) = (echo >> 8, self.since(at));
        if echo & 0xff != PING_CLOCK || sent > here {
            return None;
        }
        self.answered.fetch_max(sent, Ordering::AcqRel);
        let bound = |t: u64| {
            (i128::from(phone_us) - i128::from(t))
                .clamp(i128::from(NO_OFFSET) + 1, i128::from(i64::MAX)) as i64
        };
        let (high, low) = (bound(sent), bound(here));
        let mut samples = self.samples.lock().unwrap();
        samples.retain(|&s| s >= low);
        samples.push_back(high);
        if samples.len() > CLOCK_SAMPLES {
            samples.pop_front();
        }
        let best = samples.iter().copied().min().unwrap_or(high);
        self.offset.store(best, Ordering::Release);
        let over = u64::try_from(high.saturating_sub(best)).unwrap_or(0);
        self.late.store(
            Duration::from_micros(over) > INPUT_DEADLINE,
            Ordering::Release,
        );
        Some(self.epoch + Duration::from_micros(sent))
    }

    /// Whether input reaches the phone too late now (it is not done there).
    pub fn input_late(&self) -> bool {
        self.late.load(Ordering::Acquire)
    }

    /// The helper's time `ahead` from `now`, once a PONG came.
    pub fn phone_time_in(&self, now: Instant, ahead: Duration) -> Option<u64> {
        let o = self.offset.load(Ordering::Acquire);
        if o == NO_OFFSET {
            return None;
        }
        let here = i128::from(self.since(now)) + ahead.as_micros() as i128;
        u64::try_from(here + i128::from(o)).ok()
    }

    /// A control message's bytes as it goes at `now`: input preceded by its
    /// DEADLINE when the helper takes one (`deadline`) and its clock is
    /// known (without a PONG yet, input goes as before); a PING with the
    /// time it goes (its value is the tag, [`PING_CLOCK`], [`PING_ALIVE`]).
    pub fn stamp(&self, c: &wire::Control, deadline: bool, now: Instant) -> Vec<u8> {
        if let wire::Control::Ping(tag) = c {
            let sent = self.since(now).max(1);
            if *tag == PING_CLOCK {
                self.pinged.store(sent, Ordering::Release);
            }
            return wire::Control::Ping((sent << 8) | (tag & 0xff)).bytes();
        }
        let mut out = Vec::new();
        if deadline
            && c.is_input()
            && let Some(us) = self.phone_time_in(now, INPUT_DEADLINE)
        {
            out = wire::Control::Deadline(us).bytes();
        }
        out.extend_from_slice(&c.bytes());
        out
    }
}

impl Default for HelperClock {
    fn default() -> HelperClock {
        HelperClock::new()
    }
}

impl Drop for FastSession {
    fn drop(&mut self) {
        let _ = self.ctl.try_send(wire::Control::Bye.bytes());
        self.closed.store(true, Ordering::Release);
        self.sock.shutdown();
        self.process.shutdown();
        // (the helper deleted its jar when it started; once more, in case
        // it never got that far - nothing for the companion's APK)
        self.placed.remove(&self.dev, Duration::from_secs(3));
    }
}

fn random_hex16() -> String {
    buddy_companion::auth::nonce()[..16].to_owned()
}

/// Why the fast mode did not start: `fatal` - another try would fail the
/// same way (no pin, a helper that is not the pinned one, a refusal);
/// else a try later may work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartError {
    pub fatal: bool,
    pub msg: String,
    /// The helper started from the companion's APK changed, refused its
    /// arguments or speaks another protocol: the jar instead
    /// (crate::helper_source; internal to [`start`]).
    jar: bool,
}

impl StartError {
    pub fn fatal(msg: String) -> StartError {
        StartError {
            fatal: true,
            msg,
            jar: false,
        }
    }

    pub fn again(msg: String) -> StartError {
        StartError {
            fatal: false,
            msg,
            jar: false,
        }
    }

    fn jar(msg: String) -> StartError {
        StartError {
            fatal: true,
            msg,
            jar: true,
        }
    }
}

impl From<String> for StartError {
    fn from(msg: String) -> StartError {
        StartError::again(msg)
    }
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.msg)
    }
}

/// What a start without any helper says (no companion to run it from,
/// and no jar here).
pub fn no_jar_text() -> String {
    format!(
        "the fast mode's helper ({}) is not here: it comes with the program's release, or download it in the Screen tab",
        jar_name(MIRROR_RELEASE)
    )
}

/// The fast mode's helper for crate::helper_source.
pub const HELPER: crate::helper_source::Helper = crate::helper_source::Helper {
    kind: "mirror",
    release: MIRROR_RELEASE,
    verify,
};

/// Starts the helper - from the installed companion's APK when it checks
/// out, else *jar* (the pinned helper, asked for only then) pushed and
/// checked on the phone - and connects. On a worker.
// gui-worker: the link's thread
pub fn start(
    dev: &Device,
    jar: &dyn Fn() -> Option<Vec<u8>>,
    params: FastParams,
    cancel: &Cancel,
) -> Result<FastSession, StartError> {
    use crate::helper_source::{self as hs, PlaceError};
    // what it is asked to show, checked before anything touches the phone
    let extra = source_args(&params).map_err(|e| StartError::fatal(format!("fast mode: {e}")))?;
    let place_err = |e: PlaceError| match e {
        PlaceError::NoJar => StartError::fatal(no_jar_text()),
        PlaceError::Again(m) => StartError::again(format!("fast mode: {m}")),
        PlaceError::Fatal(m) => StartError::fatal(format!("fast mode: {m}")),
    };
    let mut placed = hs::place(dev, &HELPER, jar, cancel).map_err(place_err)?;
    loop {
        let from_apk = placed.from_apk();
        // (a name of its own for each try: the APK's helper, told to end,
        // may still hold its socket)
        let socket = format!("axross-mirror-{}", random_hex16());
        match start_from(dev, placed, &socket, &extra, cancel) {
            // (the APK changed between its check and the start, or its
            // helper is one this build does not speak with: the jar instead
            // - never a second try from the APK)
            Err(e) if e.jar && from_apk => {
                log::warn!("fast mode: {}: the helper is pushed", e.msg);
                placed = hs::push_instead(dev, &HELPER, jar, &e.msg, cancel).map_err(place_err)?;
            }
            r => return r,
        }
    }
}

/// One start of the helper from *placed* (crate::helper_source) and its
/// connection; `StartError::jar` when the APK's helper is not to be used.
// gui-worker: the link's thread
fn start_from(
    dev: &Device,
    placed: crate::helper_source::Placed,
    socket: &str,
    extra: &str,
    cancel: &Cancel,
) -> Result<FastSession, StartError> {
    use crate::helper_source as hs;
    let cleanup = |placed: &hs::Placed| placed.remove(dev, Duration::from_secs(3));
    let (mut process, line) = {
        let cmd = placed.command(MAIN_CLASS, &format!("socket={socket} {extra}"));
        let mut process = dev
            .adb
            .open(
                &dev.t,
                cmd.as_bytes(),
                &Ctl::until_cancelled().with_cancel(cancel),
            )
            .map_err(|e| {
                cleanup(&placed);
                format!("fast mode: starting the helper: {e}")
            })?;
        // its answer: READY <name> or ERROR ... (adbd's exec: gives the
        // helper's stderr in the same stream: its short "what failed" lines -
        // "axross-adb-mirror: <what> (<class>)" - may come first and are
        // passed over; see answer_line)
        process.set_ctl(Ctl::timeout(Duration::from_secs(15)).with_cancel(cancel));
        let line = match answer_line(&mut process) {
            Ok(l) => l,
            Err(e) => {
                cleanup(&placed);
                return Err(format!("fast mode: the helper did not start: {e}").into());
            }
        };
        if placed.from_apk() && (line == hs::APK_CHANGED || hs::incompatible(&line)) {
            process.shutdown();
            return Err(StartError::jar(if line == hs::APK_CHANGED {
                "the companion's APK changed since it was checked".into()
            } else {
                format!("the companion's helper said: {line}")
            }));
        }
        (process, line)
    };
    if line != format!("READY {socket}") {
        cleanup(&placed);
        let shown: String = line.chars().filter(|c| !c.is_control()).take(120).collect();
        // (a refusal is final - another try would be refused again; an end
        // without an answer may be a moment's)
        return Err(if shown.is_empty() {
            StartError::again(
                "fast mode: the helper ended without an answer (Android older than 8?)".into(),
            )
        } else if let Some(v) = shown.strip_prefix("ERROR version ") {
            StartError::fatal(format!(
                "fast mode: the helper on the phone is version {v}, this program needs {}",
                placed.version
            ))
        } else if let Some(level) = shown.strip_prefix("ERROR android ") {
            StartError::fatal(format!(
                "this needs a newer Android on the phone (API level {level}: {})",
                match level {
                    "31" => "Android 12",
                    "29" => "Android 10",
                    _ => "newer",
                }
            ))
        } else {
            StartError::fatal(format!("fast mode: the helper said: {shown}"))
        });
    }
    process.set_ctl(Ctl::until_cancelled().with_cancel(cancel));
    // its socket (adbd's forward: the shell's uid, the only peer it takes)
    let mut sock = {
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            match dev.adb.local_abstract(
                &dev.t,
                socket,
                &Ctl::timeout(Duration::from_secs(5)).with_cancel(cancel),
            ) {
                Ok(c) => break c,
                Err(e) if Instant::now() > until => {
                    return Err(format!("fast mode: the helper's socket: {e}").into());
                }
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    };
    sock.set_ctl(Ctl::timeout(Duration::from_secs(10)).with_cancel(cancel));
    let mut head = [0u8; wire::HEADER];
    sock.read_exact(&mut head)
        .map_err(|e| format!("fast mode: {e}"))?;
    let (t, _, len, _) = wire::header(&head)?;
    if t != wire::HELLO || len > 256 {
        return Err(StartError::again(
            "fast mode: the helper did not say hello".into(),
        ));
    }
    let mut p = vec![0u8; len];
    sock.read_exact(&mut p)
        .map_err(|e| format!("fast mode: {e}"))?;
    let hello = wire::hello(&p)?;
    if hello.protocol != 1 && placed.from_apk() {
        sock.shutdown();
        process.shutdown();
        return Err(StartError::jar(format!(
            "the companion's helper speaks protocol {} (1 needed)",
            hello.protocol
        )));
    }
    if hello.protocol != 1 {
        return Err(StartError::fatal(format!(
            "fast mode: the helper speaks protocol {} (1 needed)",
            hello.protocol
        )));
    }
    sock.set_ctl(Ctl::until_cancelled().with_cancel(cancel));
    let closed = Arc::new(AtomicBool::new(false));
    let reason = Arc::new(Mutex::new(None));
    let (media_tx, media_rx) = bounded(4);
    let gate = Arc::new(MediaGate::default());
    let (pong_tx, pong_rx) = bounded(8);
    let (err_tx, err_rx) = bounded(16);
    let (hid_tx, hid_rx) = bounded(16);
    let format = Arc::new(Mutex::new(None));
    let cameras = Arc::new(Mutex::new(None));
    let source = Arc::new(Mutex::new(None));
    let last_packet = Arc::new(Mutex::new(Instant::now()));
    let clock = Arc::new(HelperClock::new());
    // the reader
    {
        let mut rd = sock
            .try_clone(Ctl::until_cancelled().with_cancel(cancel))
            .map_err(|e| format!("fast mode: {e}"))?;
        let (closed, reason, gate, mrx) = (
            closed.clone(),
            reason.clone(),
            gate.clone(),
            media_rx.clone(),
        );
        let to = Shared {
            last_packet: last_packet.clone(),
            clock: clock.clone(),
            format: format.clone(),
            cameras: cameras.clone(),
            source: source.clone(),
            pongs: pong_tx,
            errors: err_tx,
            hid: hid_tx,
        };
        std::thread::Builder::new()
            .name("buddy-fast-reader".into())
            .spawn(move || {
                let why = read_loop(&mut rd, &media_tx, &mrx, &gate, &to);
                *reason.lock().unwrap() = Some(why);
                closed.store(true, Ordering::Release);
            })
            .map_err(|e| e.to_string())?;
    }
    // the writer: control messages in order, never on the caller's thread
    let (ctl_tx, ctl_rx) = bounded::<Vec<u8>>(256);
    let queued = ctl_rx.clone();
    {
        let mut wr = sock
            .try_clone(Ctl::until_cancelled().with_cancel(cancel))
            .map_err(|e| format!("fast mode: {e}"))?;
        let closed = closed.clone();
        std::thread::Builder::new()
            .name("buddy-fast-writer".into())
            .spawn(move || {
                while let Ok(m) = ctl_rx.recv() {
                    if closed.load(Ordering::Acquire) || wr.write_all(&m).is_err() {
                        break;
                    }
                }
                closed.store(true, Ordering::Release);
            })
            .map_err(|e| e.to_string())?;
    }
    // the helper's own stdout after READY (it says nothing more; its end
    // is the helper's end)
    {
        let mut pr = process
            .try_clone(Ctl::until_cancelled().with_cancel(cancel))
            .map_err(|e| format!("fast mode: {e}"))?;
        let closed = closed.clone();
        std::thread::Builder::new()
            .name("buddy-fast-process".into())
            .spawn(move || {
                let mut sink = [0u8; 512];
                while matches!(pr.read_some(&mut sink), Ok(n) if n > 0) {}
                closed.store(true, Ordering::Release);
            })
            .map_err(|e| e.to_string())?;
    }
    log::info!(
        "fast mode: the helper runs (protocol {}, its version {})",
        hello.protocol,
        hello.version
    );
    Ok(FastSession {
        hello,
        format,
        media: media_rx,
        gate,
        pongs: pong_rx,
        errors: err_rx,
        cameras,
        source,
        hid: hid_rx,
        ctl: ctl_tx,
        ctl_rx: queued,
        last_packet,
        clock,
        closed,
        reason,
        sock,
        process,
        dev: dev.clone(),
        way: placed.way.clone(),
        placed,
    })
}

/// The helper's answer: the first line that is `READY ...` or `ERROR ...`.
/// adbd's `exec:` gives the helper's stderr in the same stream, so its
/// content-free failure lines may come before it: those are passed over -
/// at most [`ANSWER_LINES`] lines and [`ANSWER_BYTES`] bytes, a line cut at
/// 256 bytes. "" when the helper ended (or said too much) without one.
// gui-worker: the link's thread (fast mode start)
pub fn answer_line(r: &mut impl ReadSome) -> buddy_adb::Result<String> {
    let mut line = Vec::new();
    let (mut lines, mut total) = (0usize, 0usize);
    let mut b = [0u8; 1];
    loop {
        let n = r.read_some(&mut b)?;
        total += n;
        if n == 1 && b[0] != b'\n' {
            if line.len() < 256 {
                line.push(b[0]);
            }
            if total > ANSWER_BYTES {
                return Ok(String::new());
            }
            continue;
        }
        let text = String::from_utf8_lossy(&line).trim().to_owned();
        if text.starts_with("READY ") || text.starts_with("ERROR") {
            return Ok(text);
        }
        if n == 0 {
            return Ok(String::new());
        }
        line.clear();
        lines += 1;
        if lines >= ANSWER_LINES || total > ANSWER_BYTES {
            return Ok(String::new());
        }
    }
}

/// The most lines and bytes passed over before the helper's answer.
pub const ANSWER_LINES: usize = 32;
pub const ANSWER_BYTES: usize = 4096;

/// A byte source the answer is read from (the helper's process; a test's
/// bytes).
pub trait ReadSome {
    fn read_some(&mut self, b: &mut [u8]) -> buddy_adb::Result<usize>;
}

impl ReadSome for Conn {
    fn read_some(&mut self, b: &mut [u8]) -> buddy_adb::Result<usize> {
        Conn::read_some(self, b)
    }
}

impl ReadSome for &[u8] {
    fn read_some(&mut self, b: &mut [u8]) -> buddy_adb::Result<usize> {
        let n = b.len().min(self.len());
        b[..n].copy_from_slice(&self[..n]);
        *self = &self[n..];
        Ok(n)
    }
}

/// Where the reader puts what is not a picture.
struct Shared {
    last_packet: Arc<Mutex<Instant>>,
    clock: Arc<HelperClock>,
    format: Arc<Mutex<Option<wire::Format>>>,
    cameras: Arc<Mutex<Option<Vec<wire::Camera>>>>,
    source: Arc<Mutex<Option<wire::Source>>>,
    pongs: Sender<(Instant, u64, Instant)>,
    errors: Sender<String>,
    hid: Sender<(u16, bool)>,
}

// gui-worker: the helper's reader thread
fn read_loop(
    rd: &mut Conn,
    media: &Sender<MediaFrame>,
    media_rx: &Receiver<MediaFrame>,
    gate: &MediaGate,
    to: &Shared,
) -> String {
    let mut head = [0u8; wire::HEADER];
    loop {
        if let Err(e) = rd.read_exact(&mut head) {
            return format!("the helper's connection ended ({e})");
        }
        let (t, flags, len, pts) = match wire::header(&head) {
            Ok(h) => h,
            Err(e) => return e,
        };
        let mut p = vec![0u8; len];
        if let Err(e) = rd.read_exact(&mut p) {
            return format!("the helper's connection ended ({e})");
        }
        *to.last_packet.lock().unwrap() = Instant::now();
        match t {
            wire::CONFIG | wire::FRAME => gate.offer(
                media,
                media_rx,
                MediaFrame {
                    stream: 1,
                    kind: if t == wire::CONFIG {
                        MediaType::Config
                    } else {
                        MediaType::H264
                    },
                    key: flags & 1 != 0,
                    pts_us: pts,
                    data: p,
                    at: Instant::now(),
                },
            ),
            wire::FORMAT => match wire::format(&p) {
                Ok(f) => *to.format.lock().unwrap() = Some(f),
                Err(e) => return e,
            },
            wire::CAMERAS => match wire::cameras(&p) {
                Ok(c) => *to.cameras.lock().unwrap() = Some(c),
                Err(e) => return e,
            },
            wire::SOURCE => match wire::source(&p) {
                Ok(s) => *to.source.lock().unwrap() = Some(s),
                Err(e) => return e,
            },
            wire::HID => match wire::hid(&p) {
                Ok(h) => {
                    let _ = to.hid.try_send(h);
                }
                Err(e) => return e,
            },
            wire::PONG if p.len() >= 16 => {
                let echo = u64::from_be_bytes(p[..8].try_into().unwrap());
                let now = u64::from_be_bytes(p[8..16].try_into().unwrap());
                let at = Instant::now();
                if let Some(sent) = to.clock.pong(echo, now, at) {
                    let _ = to.pongs.try_send((sent, now, at));
                }
            }
            wire::BYE => {
                let why: String = String::from_utf8_lossy(&p).chars().take(80).collect();
                return format!("the helper ended ({why})");
            }
            wire::ERROR => {
                let why: String = String::from_utf8_lossy(p.get(1..).unwrap_or(&[]))
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(120)
                    .collect();
                let _ = to.errors.try_send(why);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::wire::*;
    use super::{CLOCK_PING_LOST, CLOCK_SAMPLES, HELPER_CLOCK_EVERY, HelperClock};
    use super::{PING_ALIVE, PING_CLOCK};
    use std::time::{Duration, Instant};

    fn answer(b: &[u8]) -> String {
        let mut r: &[u8] = b;
        super::answer_line(&mut r).unwrap()
    }

    /// adbd's exec: mixes the helper's stderr into its stdout: failure
    /// lines before the answer are passed over (the audio helper's rule).
    #[test]
    fn the_answer_line_passes_over_the_helpers_stderr() {
        assert_eq!(
            answer(b"READY axross-mirror-0123\n"),
            "READY axross-mirror-0123"
        );
        assert_eq!(
            answer(b"axross-adb-mirror: workarounds (NoSuchFieldException)\nWARNING: linker: x\r\nREADY s\n"),
            "READY s"
        );
        assert_eq!(
            answer(b"axross-adb-mirror: x\nERROR version 0.2.9\n"),
            "ERROR version 0.2.9"
        );
        assert_eq!(answer(b"ERROR timeout"), "ERROR timeout");
        // (no answer: the helper ended, or said too much before one)
        assert_eq!(answer(b""), "");
        assert_eq!(answer(b"Error: Could not find or load main class\n"), "");
        let many = "noise\n".repeat(super::ANSWER_LINES) + "READY s\n";
        assert_eq!(answer(many.as_bytes()), "");
        let long = "x".repeat(super::ANSWER_BYTES + 10) + "\nREADY s\n";
        assert_eq!(answer(long.as_bytes()), "");
        // (a READY in the middle of a line is no answer)
        assert_eq!(answer(b"noise READY s\n"), "");
    }

    fn h(s: &str) -> Vec<u8> {
        let s: String = s.split_whitespace().collect();
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    /// The contract's byte vectors (the companion's tests have them too).
    #[test]
    fn byte_vectors() {
        assert_eq!(
            packet(FRAME, 1, 0x01_0203_0405, &[9, 8, 7]),
            h("04 01 00000003 0000000102030405 090807")
        );
        let hello_bytes = h("01 00 0000000d 0000000000000000 41584d52 0001 007f 302e332e30");
        let (t, _, len, pts) = header(hello_bytes[..14].try_into().unwrap()).unwrap();
        assert_eq!((t, len, pts), (HELLO, 13, 0));
        assert_eq!(
            hello(&hello_bytes[14..]).unwrap(),
            Hello {
                protocol: 1,
                caps: 0x7f,
                version: "0.3.0".into()
            }
        );
        let f = h("02 00 00000012 0000000000000000 00000240 00000500 00000438 00000960 005a");
        assert_eq!(
            format(&f[14..]).unwrap(),
            Format {
                width: 576,
                height: 1280,
                display_w: 1080,
                display_h: 2400,
                rotation: 90
            }
        );
        let pong = h("05 00 00000010 0000000000000000 0000000000000007 0000000000000010");
        assert_eq!(header(pong[..14].try_into().unwrap()).unwrap().2, 16);
        let c = |m: Control| m.bytes();
        assert_eq!(
            c(Control::Touch {
                action: Touch::Down,
                pointer: 0,
                x: 0x8000,
                y: 0x4000,
                pressure: 0xffff
            }),
            h("01 0008 00 00 8000 4000 ffff")
        );
        assert_eq!(
            c(Control::Key {
                down: true,
                code: 4,
                repeat: 0,
                meta: 0
            }),
            h("02 000d 00 00000004 00000000 00000000")
        );
        assert_eq!(c(Control::Text("hi".into())), h("03 0002 6869"));
        assert_eq!(
            c(Control::Scroll {
                x: 0x8000,
                y: 0x8000,
                h: 0,
                v: -128
            }),
            h("04 0008 8000 8000 0000 ff80")
        );
        assert_eq!(c(Control::Keyframe), h("05 0000"));
        assert_eq!(c(Control::BitRate(4_000_000)), h("06 0004 003d0900"));
        assert_eq!(c(Control::MaxSize(720)), h("07 0002 02d0"));
        assert_eq!(c(Control::Ping(0x2a)), h("08 0008 000000000000002a"));
        assert_eq!(c(Control::Bye), h("09 0000"));
        // (confirmation review M3: the companion's DeadlineTest vector)
        assert_eq!(
            c(Control::Deadline(0x0102030405)),
            h("0e 0008 0000000102030405")
        );
    }

    fn tap() -> Control {
        Control::Touch {
            action: Touch::Down,
            pointer: 0,
            x: 1,
            y: 2,
            pressure: 3,
        }
    }

    /// Input goes with a DEADLINE once a PONG told the helper's clock -
    /// only input, only where the helper takes it.
    #[test]
    fn input_is_stamped_with_its_deadline() {
        let t0 = Instant::now();
        let clock = HelperClock::at(t0);
        let tap = tap();
        // (no PONG yet: as before)
        assert_eq!(clock.stamp(&tap, true, t0), tap.bytes());
        let now = t0 + Duration::from_secs(1);
        // (the phone 10 s ahead, both ways 100 ms)
        assert_eq!(
            clock.pong(900_000 << 8, 11_000_000, now + MS * 100),
            Some(t0 + MS * 900)
        );
        let b = clock.stamp(&tap, true, now);
        assert_eq!(&b[..3], &[14, 0, 8]);
        let d = u64::from_be_bytes(b[3..11].try_into().unwrap());
        assert_eq!(d, 1_000_000 + 10_100_000 + 1_500_000);
        assert_eq!(&b[11..], &tap.bytes()[..]);
        // (a helper without DEADLINE: unchanged)
        assert_eq!(clock.stamp(&tap, false, now), tap.bytes());
        // (a PING goes with its time and its tag; the heartbeat's is not
        // measured with, nor an answer to a PING not sent yet)
        assert_eq!(
            clock.stamp(&Control::Ping(PING_ALIVE), true, now),
            Control::Ping((1_000_000 << 8) | PING_ALIVE).bytes()
        );
        assert_eq!(clock.pong((1_000_000 << 8) | PING_ALIVE, 1, now + MS), None);
        assert_eq!(clock.pong(9_000_000 << 8, 1, now + MS), None);
        let hl = hello(&h("41584d52 0001 0440 302e332e30")).unwrap();
        assert_eq!(hl.caps, CAP_CLOCK | CAP_DEADLINE);
    }

    const MS: Duration = Duration::from_millis(1);

    /// A link on virtual time: the phone's clock is this one's plus
    /// `ahead` µs; a PING takes `up` ms there, its PONG `down` ms back.
    struct Link {
        t0: Instant,
        clock: HelperClock,
        ahead: i64,
        now: u64,
        /// The clock PING on its way: (value, answered at, read at, the
        /// phone's time of the answer).
        flying: Option<(u64, u64, u64, u64)>,
    }

    impl Link {
        fn new() -> Link {
            let t0 = Instant::now();
            Link {
                t0,
                clock: HelperClock::at(t0),
                ahead: 100_000_000_000,
                now: 1,
                flying: None,
            }
        }

        fn at(&self, ms: u64) -> Instant {
            self.t0 + Duration::from_millis(ms)
        }

        fn phone(&self, ms: u64) -> u64 {
            (ms as i64 * 1000 + self.ahead) as u64
        }

        /// `ms` of the session's loop.
        fn run(&mut self, ms: u64, up: u64, down: u64) {
            for _ in 0..ms / 10 {
                self.now += 10;
                if self.flying.is_none() && self.clock.ping_due(self.at(self.now)) {
                    let b = self
                        .clock
                        .stamp(&Control::Ping(PING_CLOCK), true, self.at(self.now));
                    let v = u64::from_be_bytes(b[3..11].try_into().unwrap());
                    let there = self.now + up;
                    self.flying = Some((v, there, there + down, 0));
                }
                if let Some(f) = &mut self.flying {
                    if f.3 == 0 && self.now >= f.1 {
                        f.3 = (self.now as i64 * 1000 + self.ahead) as u64;
                    }
                    if self.now >= f.2 {
                        let (v, _, _, phone) = *f;
                        self.clock.pong(v, phone, self.at(self.now));
                        self.flying = None;
                    }
                }
            }
        }

        /// Whether a tap made now and `up` ms on its way is done.
        fn tap(&self, up: u64) -> bool {
            self.stamped_done(
                &self.clock.stamp(&tap(), true, self.at(self.now)),
                self.now + up,
            )
        }

        fn stamped_done(&self, b: &[u8], read_at: u64) -> bool {
            b[0] != 14 || u64::from_be_bytes(b[3..11].try_into().unwrap()) >= self.phone(read_at)
        }
    }

    /// Answers that wait seconds behind the pictures do not kill input:
    /// not the first one, not all of them.
    #[test]
    fn late_answers_do_not_kill_input() {
        let mut l = Link::new();
        l.run(4_000, 30, 3_000);
        assert!(l.tap(30), "the first answer was late");
        l.run(60_000, 30, 8_000);
        assert!(l.tap(30), "every answer is late");
        assert!(!l.clock.input_late());
        // (and what is really stuck on its way is still not done)
        assert!(!l.tap(30 + 1_600));
    }

    /// A tap made before a stall is not done after it, and one made right
    /// after it is; the answers that come out of the stall change nothing.
    #[test]
    fn a_stall_drops_old_input_only() {
        for stall in [2_000u64, 8_000, 14_000] {
            let mut l = Link::new();
            l.run(20_000, 20, 20);
            let old = l.clock.stamp(&tap(), true, l.at(l.now));
            l.run(stall, stall, 20);
            assert!(!l.stamped_done(&old, l.now + 20), "{stall}");
            l.run(stall + 2_000, 20, 20);
            assert!(l.tap(20), "{stall}");
            assert!(!l.tap(1_700), "{stall}: the protection is gone");
        }
    }

    /// The way to the phone gets slower for good: input is said to be late,
    /// and after at most [`CLOCK_SAMPLES`] measurements it works again.
    #[test]
    fn a_slower_way_is_said_and_taken_on() {
        for up in [1_800u64, 4_000] {
            let mut l = Link::new();
            l.run(20_000, 20, 20);
            l.run(up + 100, up, 20);
            // (the PING already on its way may have been the quick one)
            l.run(up + 100, up, 20);
            assert!(!l.tap(up), "{up}");
            assert!(l.clock.input_late(), "{up}: not said");
            let each = up.max(HELPER_CLOCK_EVERY.as_millis() as u64) + 100;
            l.run(each * CLOCK_SAMPLES as u64, up, 20);
            assert!(l.tap(up), "{up}: still dead");
            assert!(!l.clock.input_late(), "{up}");
        }
    }

    /// This computer slept (its clock stood, the phone's went on): the
    /// first answer after it puts the estimate right. The phone slept (its
    /// clock stood): the same, so no deadline stays far in the future.
    #[test]
    fn a_sleep_on_either_side_is_taken_on_at_once() {
        for jump in [3_600_000_000i64, -3_600_000_000] {
            let mut l = Link::new();
            l.run(20_000, 20, 20);
            l.ahead += jump;
            l.run(HELPER_CLOCK_EVERY.as_millis() as u64 + 100, 20, 20);
            assert!(l.tap(20), "{jump}");
            assert!(!l.tap(1_700), "{jump}");
        }
    }

    /// Clocks that drift apart, either way, for hours.
    #[test]
    fn drift_is_followed() {
        for step in [1i64, -1] {
            let mut l = Link::new();
            // (1000 ppm: far more than a quartz's)
            for _ in 0..3_600 {
                l.ahead += step * 2_000;
                l.run(2_000, 20, 500);
            }
            assert!(l.tap(20), "{step}");
            assert!(!l.tap(1_700), "{step}");
        }
    }

    /// One PING at a time; one that is never answered is given up.
    #[test]
    fn a_lost_ping_is_asked_again() {
        let t0 = Instant::now();
        let clock = HelperClock::at(t0);
        assert!(clock.ping_due(t0));
        clock.stamp(&Control::Ping(PING_CLOCK), true, t0 + MS);
        assert!(!clock.ping_due(t0 + HELPER_CLOCK_EVERY * 2));
        assert!(clock.ping_due(t0 + MS + CLOCK_PING_LOST));
    }

    /// The camera, app-display and HID vectors (the companion's WireTest
    /// has the same bytes).
    #[test]
    fn view_byte_vectors() {
        let hello_bytes = h("01 00 0000000d 0000000000000000 41584d52 0001 02c1 302e332e30");
        let hl = hello(&hello_bytes[14..]).unwrap();
        assert_eq!(hl.caps, CAP_VIDEO | CAP_CLOCK | CAP_CAMERA | CAP_UHID);
        let cams =
            h("09 00 00000011 0000000000000000 01 01 30 01 005a 001e 02 0780 0438 0280 01e0");
        let (t, _, len, _) = header(cams[..14].try_into().unwrap()).unwrap();
        assert_eq!((t, len), (CAMERAS, 17));
        assert_eq!(
            cameras(&cams[14..]).unwrap(),
            vec![Camera {
                id: "0".into(),
                facing: Facing::Back,
                orientation: 90,
                max_fps: 30,
                sizes: vec![(1920, 1080), (640, 480)],
            }]
        );
        assert_eq!(cameras(&[0]).unwrap(), vec![]);
        let src = h("0a 00 00000006 0000000000000000 01 00000000 30");
        assert_eq!(
            source(&src[14..]).unwrap(),
            Source {
                kind: SOURCE_CAMERA,
                display: 0,
                name: "0".into()
            }
        );
        let app = h("0a 00 00000014 0000000000000000 02 00000007 636f6d2e6578616d706c652e617070");
        assert_eq!(
            source(&app[14..]).unwrap(),
            Source {
                kind: SOURCE_APP,
                display: 7,
                name: "com.example.app".into()
            }
        );
        let hp = h("0b 00 00000003 0000000000000000 0001 01");
        assert_eq!(hid(&hp[14..]).unwrap(), (1, true));
        assert_eq!(hid(&h("000f 00")).unwrap(), (15, false));
        let c = |m: Control| m.bytes();
        assert_eq!(
            c(Control::Camera {
                id: "1".into(),
                width: 1280,
                height: 720
            }),
            h("0a 0006 01 31 0500 02d0")
        );
        assert_eq!(
            c(Control::HidOpen {
                id: 1,
                kind: crate::hid::KEYBOARD
            }),
            h("0b 0003 0001 01")
        );
        assert_eq!(
            c(Control::HidInput {
                id: 1,
                report: h("02 00 04 00 00 00 00 00")
            }),
            h("0c 000a 0001 02 00 04 00 00 00 00 00")
        );
        assert_eq!(c(Control::HidClose(1)), h("0d 0002 0001"));
    }

    #[test]
    fn view_packets_are_checked() {
        // a count past the end, a size count over 32, trailing bytes, a bad id
        assert!(cameras(&h("01")).is_err());
        assert!(cameras(&h("11")).is_err());
        assert!(cameras(&h("01 01 30 01 005a 001e 21")).is_err());
        assert!(cameras(&h("00 00")).is_err());
        assert!(cameras(&h("01 01 2f 01 005a 001e 00")).is_err());
        assert!(cameras(&h("01 00 01 005a 001e 00")).is_err());
        assert!(source(&h("01 0000")).is_err());
        assert!(hid(&h("0001")).is_err());
        assert!(camera_id_ok("0") && camera_id_ok("front_1") && !camera_id_ok(""));
        assert!(!camera_id_ok("0;reboot") && !camera_id_ok(&"1".repeat(33)));
    }

    #[test]
    fn the_helpers_arguments() {
        use super::{FastParams, Source, package_ok, source_args};
        let p = FastParams::default();
        assert_eq!(
            source_args(&p).unwrap(),
            "max_size=1280 bit_rate=8000000 max_fps=60 video=1 control=1"
        );
        let cam = FastParams {
            control: false,
            max_fps: 30,
            source: Source::Camera {
                id: None,
                facing: Some(Facing::Front),
                size: Some((1280, 720)),
            },
            ..FastParams::default()
        };
        assert_eq!(
            source_args(&cam).unwrap(),
            "max_size=1280 bit_rate=8000000 max_fps=30 video=1 control=0 source=camera camera_facing=front camera_size=1280x720"
        );
        let by_id = FastParams {
            source: Source::Camera {
                id: Some("2".into()),
                facing: Some(Facing::Back),
                size: None,
            },
            ..FastParams::default()
        };
        assert!(
            source_args(&by_id)
                .unwrap()
                .ends_with(" source=camera camera_id=2")
        );
        let app = FastParams {
            source: Source::App {
                package: "org.example.notes".into(),
                size: Some((1080, 1920)),
                dpi: Some(5000),
            },
            ..FastParams::default()
        };
        assert!(source_args(&app).unwrap().ends_with(
            " source=app start_app=org.example.notes display_size=1080x1920 display_dpi=1000"
        ));
        // nothing that is not a package, a camera id or a size gets through
        for bad in [
            "notes",
            "org.example;reboot",
            "org.example notes",
            "org..x",
            "1org.x",
            "org.x$(id)",
            "",
        ] {
            assert!(!package_ok(bad), "{bad}");
            let p = FastParams {
                source: Source::App {
                    package: bad.into(),
                    size: None,
                    dpi: None,
                },
                ..FastParams::default()
            };
            assert!(source_args(&p).is_err(), "{bad}");
        }
        assert!(package_ok("com.Whats_App2.x"));
        assert!(!package_ok(&format!("a.{}", "b".repeat(200))));
        let bad_cam = FastParams {
            source: Source::Camera {
                id: Some("0 ;rm".into()),
                facing: None,
                size: None,
            },
            ..FastParams::default()
        };
        assert!(source_args(&bad_cam).is_err());
        let odd = FastParams {
            source: Source::Camera {
                id: None,
                facing: None,
                size: Some((1920, 1081)),
            },
            ..FastParams::default()
        };
        assert!(source_args(&odd).is_err());
    }

    #[test]
    fn bounds() {
        let mut big = [0u8; 14];
        big[2] = 0x7f;
        assert!(header(&big).is_err(), "a payload over 16 MiB");
        assert!(hello(b"NOPE\0\x01\0\x7f").is_err());
        assert!(format(&[0; 10]).is_err());
        // text is cut at 4096 bytes, at a character
        let t = "é".repeat(3000);
        let b = Control::Text(t).bytes();
        let n = u16::from_be_bytes([b[1], b[2]]) as usize;
        assert!(n <= 4096 && std::str::from_utf8(&b[3..]).is_ok());
        assert_eq!(frac(0.5), 32768);
        assert_eq!(frac(2.0), 65535);
    }
}
