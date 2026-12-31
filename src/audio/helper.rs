//! The phone audio's helper (axross-android-companion's `axross-adb-audio`,
//! its docs/ADB-AUDIO.md): a small Java program pushed to /data/local/tmp
//! for the session and run with `app_process` under the shell's rights -
//! the way scrcpy's server captures sound. It records what the phone plays
//! (Android 13+: playback capture, which leaves out apps that refuse to be
//! captured; Android 11-12: the remote submix, the whole output) and sends
//! it as raw 48 kHz stereo PCM over an abstract socket. No companion, no
//! install, nothing stays on the phone.
//!
//! The helper is a release asset of the companion, built reproducibly in
//! its CI; its SHA-256 is pinned here ([`PINNED`]) and checked before every
//! push to a phone, and again on the phone (`sha256sum`) before it runs. It
//! deletes its jar as soon as it has started; the session removes it again
//! at the end. The socket's name is random and the helper accepts only a
//! peer with the shell's (or root's) uid - adbd's forward - so no app on the
//! phone can listen in. Nothing of the sound is logged or kept.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use buddy_adb::{Cancel, Conn, Ctl};
use buddy_device::{Cmd, Device};
use buddy_media::audio::Jitter;

/// The helper's release (the companion's version that ships it).
pub const AUDIO_RELEASE: &str = "0.5.0";

/// Released helpers (the companion release's SHA256SUMS), newest first.
/// Empty until the companion release that carries the helper is out: phone
/// audio is then unavailable (the window says why), and a release build of
/// the buddy is refused (src/lib.rs).
pub const PINNED: &[(&str, &str)] = &[
    (
        "0.5.0",
        "67746619c665d2e29215193367100c94267e5992dc751a2fa4673695b1e5003b",
    ),
    (
        "0.4.1",
        "c0e1cda59f6c3193d81b41fa794f40b74ecc706e5b435df0d406f75c082abf06",
    ),
    (
        "0.4.0",
        "85cd618d8602d0a0d44aa40bf41586a9136f34d36143d2f177dcaa00fcd70108",
    ),
    (
        "0.3.1",
        "7b94b2c2a1d931deeae0c1d1a7c4365363e1916655005c8552c61811e6b06b07",
    ),
    (
        "0.3.0",
        "64d52b1954ee82c450a5cf7ba6978c0369429dc6d5fbb05962b1d1491d9c704b",
    ),
];

pub const MAIN_CLASS: &str = "io.github.c0decave.axross.audio.Main";
/// The largest jar taken.
pub const MAX_JAR: u64 = 4 << 20;
/// The oldest Android with a way to capture the phone's sound (11).
pub const MIN_SDK: u32 = 30;
/// Android 13: playback capture, with the phone playing on.
pub const PLAYBACK_SDK: u32 = 33;

pub fn jar_name(version: &str) -> String {
    format!("axross-adb-audio-{version}.jar")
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

/// The tests' stand-in helper: `BUDDY_AUDIO_TEST_PIN` (a SHA-256 in hex)
/// replaces the pin - in a debug build only.
fn test_pin() -> Option<[u8; 32]> {
    if !cfg!(debug_assertions) {
        return None;
    }
    std::env::var("BUDDY_AUDIO_TEST_PIN")
        .ok()
        .and_then(|h| buddy_companion::setup::digest_bytes(&h))
}

/// The pin of the helper this build uses.
pub fn pin() -> Option<[u8; 32]> {
    test_pin().or_else(|| {
        PINNED
            .iter()
            .find(|(v, _)| *v == AUDIO_RELEASE)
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
    if crate::companion_update::jar_trusted("audio", jar) {
        return Ok(());
    }
    let want = pin().ok_or_else(|| {
        format!("the phone audio's helper {AUDIO_RELEASE} is not pinned in this build")
    })?;
    let have = crate::companion_get::sha256(jar);
    if have == want {
        Ok(())
    } else {
        Err(format!(
            "the audio helper is not the pinned {AUDIO_RELEASE} build (its SHA-256 is {}): not used",
            hex(&have)
        ))
    }
}

/// Where a downloaded helper is kept.
pub fn cache_path() -> Option<PathBuf> {
    crate::companion_get::cache_dir().map(|d| d.join(jar_name(AUDIO_RELEASE)))
}

/// The helper beside the program (the release archive carries it) or
/// downloaded earlier - checked against its pin (None: none, or not it).
// gui-worker: read on the audio worker
pub fn find_jar() -> Option<Vec<u8>> {
    let mut places: Vec<PathBuf> = crate::companion_get::bundle_dirs()
        .into_iter()
        .map(|d| d.join(jar_name(AUDIO_RELEASE)))
        .collect();
    places.extend(cache_path());
    if let Some(d) = std::env::var_os("BUDDY_AUDIO_JAR") {
        places.insert(0, PathBuf::from(d));
    }
    for p in places {
        let Ok(meta) = std::fs::metadata(&p) else {
            continue;
        };
        if !meta.is_file() || meta.len() > MAX_JAR {
            continue;
        }
        match std::fs::read(&p) {
            Ok(b) if verify(&b).is_ok() => return Some(b),
            Ok(_) => log::warn!("phone audio: a helper that is not the pinned build, left alone"),
            Err(e) => log::warn!("phone audio: the helper could not be read: {e}"),
        }
    }
    None
}

/// The helper from the companion's GitHub release (an explicit click),
/// checked against its pin, kept in the cache folder.
// gui-worker: on a worker only (the download job)
pub fn download() -> Result<PathBuf, String> {
    #[cfg(feature = "net")]
    {
        if pin().is_none() {
            return Err(format!(
                "the phone audio's helper {AUDIO_RELEASE} is not pinned in this build"
            ));
        }
        let path = cache_path().ok_or("no cache folder to keep the helper in")?;
        let web = crate::companion_get::Web::new(true, Duration::from_secs(30));
        let bytes = crate::companion_get::fetch(
            &web,
            &download_url(AUDIO_RELEASE),
            MAX_JAR,
            &crate::companion_get::Allowed::github(),
        )?;
        verify(&bytes)?;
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

/// The jitter buffer made again for audio at `rate` (the helper's FORMAT)
/// when it was made for another, keeping its delay target.
// gui-worker: the audio worker (start, after the helper's FORMAT)
pub fn fit_rate(jitter: &Mutex<Jitter>, rate: u32) {
    let mut j = jitter.lock().unwrap();
    if j.in_rate() != rate {
        let ms = (j.target_frames() as u64 * 1000 / u64::from(j.in_rate().max(1))) as u32;
        log::info!("phone audio: the helper sends {rate} Hz: the buffer made for it");
        *j = Jitter::new(rate, ms);
    }
}

/// The wire (docs/ADB-AUDIO.md in the companion; its byte vectors are
/// tested on both sides).
pub mod wire {
    pub const HEADER: usize = 14;
    /// The largest packet taken (a PCM packet is 4 KiB).
    pub const MAX_PAYLOAD: usize = 256 << 10;
    /// The largest PCM packet taken.
    pub const MAX_PCM: usize = 64 << 10;

    pub const HELLO: u8 = 1;
    pub const FORMAT: u8 = 2;
    pub const PCM: u8 = 3;
    pub const PONG: u8 = 4;
    pub const STATS: u8 = 5;
    pub const BYE: u8 = 6;

    /// PCM flags: packets were dropped on the phone before this one.
    pub const FLAG_GAP: u8 = 1;

    pub const CAP_PLAYBACK: u16 = 1;
    pub const CAP_SUBMIX: u16 = 2;
    pub const CAP_CLOCK: u16 = 4;

    pub const SOURCE_PLAYBACK: u8 = 1;
    pub const SOURCE_SUBMIX: u8 = 2;
    pub const ENCODING_S16LE: u8 = 1;

    /// A packet's header: (type, flags, length, pts_us).
    pub fn header(h: &[u8; HEADER]) -> Result<(u8, u8, usize, u64), String> {
        let len = u32::from_be_bytes([h[2], h[3], h[4], h[5]]) as usize;
        if len > MAX_PAYLOAD {
            return Err("phone audio: a packet too large".into());
        }
        let pts = u64::from_be_bytes(h[6..14].try_into().expect("8 bytes"));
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
        if p.len() < 8 || &p[..4] != b"AXAU" {
            return Err("phone audio: not the helper".into());
        }
        Ok(Hello {
            protocol: u16::from_be_bytes([p[4], p[5]]),
            caps: u16::from_be_bytes([p[6], p[7]]),
            version: String::from_utf8_lossy(&p[8..])
                .chars()
                .filter(|c| !c.is_control())
                .take(40)
                .collect(),
        })
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Format {
        pub rate: u32,
        pub channels: u8,
        pub encoding: u8,
        pub source: u8,
        /// The phone plays on (true) or is quiet while captured.
        pub keep: bool,
    }

    pub fn format(p: &[u8]) -> Result<Format, String> {
        if p.len() < 8 {
            return Err("phone audio: a short FORMAT".into());
        }
        let f = Format {
            rate: u32::from_be_bytes([p[0], p[1], p[2], p[3]]),
            channels: p[4],
            encoding: p[5],
            source: p[6],
            keep: p[7] == 1,
        };
        if !(8_000..=192_000).contains(&f.rate)
            || !(1..=2).contains(&f.channels)
            || f.encoding != ENCODING_S16LE
            || !(1..=2).contains(&f.source)
        {
            return Err("phone audio: a format this program does not play".into());
        }
        Ok(f)
    }

    /// A control message (computer to helper).
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum Control {
        Ping(u64),
        Bye,
    }

    impl Control {
        pub fn bytes(&self) -> Vec<u8> {
            let (t, p): (u8, Vec<u8>) = match self {
                Control::Ping(v) => (1, v.to_be_bytes().to_vec()),
                Control::Bye => (2, Vec::new()),
            };
            let mut out = vec![t];
            out.extend_from_slice(&(p.len() as u16).to_be_bytes());
            out.extend_from_slice(&p);
            out
        }
    }

    /// A BYE's reason as the window says it.
    pub fn bye_text(reason: &str) -> String {
        let r: String = reason
            .chars()
            .filter(|c| !c.is_control())
            .take(60)
            .collect();
        match r.split_whitespace().next().unwrap_or("") {
            "capture" => "the phone did not let its sound be captured (on Android 11, unlock the phone and try again)".into(),
            "read" => "the phone's sound capture stopped".into(),
            "protocol" => "the helper did not understand this program".into(),
            "client" => "closed".into(),
            _ => format!("the helper ended ({r})"),
        }
    }
}

/// Where the sound is taken from on the phone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// Android 13+: what apps play, without those that refuse capture
    /// (playback capture).
    Playback,
    /// Android 11 and 12: the whole output (the remote submix); the phone
    /// is quiet meanwhile.
    Submix,
}

impl Source {
    pub fn arg(self) -> &'static str {
        match self {
            Source::Playback => "playback",
            Source::Submix => "submix",
        }
    }
}

/// The way for a phone of API level `sdk` and the user's choice to keep
/// the phone playing (or why there is none).
pub fn choose(sdk: u32, keep_playing: bool) -> Result<Source, String> {
    if sdk < MIN_SDK {
        return Err(format!(
            "phone audio needs Android 11 or newer (this phone has API level {sdk})"
        ));
    }
    if sdk >= PLAYBACK_SDK {
        return Ok(Source::Playback);
    }
    if keep_playing {
        return Err(
            "on Android 11 and 12 the phone is quiet while its sound plays here: choose \"mute\" to go on"
                .into(),
        );
    }
    Ok(Source::Submix)
}

/// The phone's API level.
// gui-worker: the audio worker
pub fn sdk(dev: &Device, cancel: &Cancel) -> Result<u32, String> {
    let out = dev
        .run(
            &Cmd::new("getprop").lit("ro.build.version.sdk"),
            &Ctl::timeout(buddy_device::SHORT).with_cancel(cancel),
        )
        .map_err(|e| format!("phone audio: {e}"))?;
    out.stdout_text()
        .trim()
        .parse()
        .map_err(|_| "phone audio: the phone's Android version could not be read".into())
}

/// A running helper and its connection.
pub struct AudioSession {
    pub hello: wire::Hello,
    pub format: wire::Format,
    /// PCM packets taken, and packets the phone said it dropped before one.
    pub packets: Arc<AtomicU64>,
    pub gaps: Arc<AtomicU64>,
    ctl: crossbeam_channel::Sender<Vec<u8>>,
    closed: Arc<AtomicBool>,
    reason: Arc<Mutex<Option<String>>>,
    sock: Conn,
    process: Conn,
    dev: Device,
    /// Where the helper runs from (a pushed jar is deleted at the end).
    placed: crate::helper_source::Placed,
    /// How the helper got onto the phone (the window says it).
    pub way: crate::helper_source::HelperWay,
    /// Android 11's foreground trick to undo at the end (it was undone
    /// once the capture ran; again in case it never got that far).
    shell_activity: bool,
}

// gui-worker: the audio worker owns a session
impl AudioSession {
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
    pub fn send(&self, c: &wire::Control) -> bool {
        self.ctl.try_send(c.bytes()).is_ok()
    }
}

impl Drop for AudioSession {
    // gui-worker: the session lives and ends on the audio loop's worker
    fn drop(&mut self) {
        let _ = self.ctl.try_send(wire::Control::Bye.bytes());
        self.closed.store(true, Ordering::Release);
        self.sock.shutdown();
        self.process.shutdown();
        // (the helper deleted its jar when it started; once more, in case
        // it never got that far - quickly: the phone may be gone)
        let quick = Ctl::timeout(Duration::from_secs(2));
        self.placed.remove(&self.dev, Duration::from_secs(2));
        if self.shell_activity {
            let _ = self.dev.run(&shell_activity_stop(), &quick);
        }
    }
}

fn random_hex16() -> String {
    buddy_companion::auth::nonce()[..16].to_owned()
}

/// Android 11 lets only the app in front record: the shell's own activity
/// in front for a moment makes the helper (the shell's uid) count as it -
/// scrcpy's way. The phone shows that screen briefly.
fn shell_activity_start() -> Cmd {
    Cmd::new("am")
        .lit("start")
        .lit("-W")
        .lit("-n")
        .lit("com.android.shell/.HeapDumpActivity")
}

fn shell_activity_stop() -> Cmd {
    Cmd::new("am").lit("force-stop").lit("com.android.shell")
}

/// What a start is given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StartParams {
    pub sdk: u32,
    pub source: Source,
    /// The phone plays on (playback capture only).
    pub keep_playing: bool,
}

/// A start that failed: whether trying again could help (a dropped
/// connection, a busy phone) or not (the wrong jar, an old Android, the
/// helper refusing its arguments).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartError {
    pub text: String,
    pub retry: bool,
    /// No companion to run the helper from and no jar here: the view
    /// offers the download.
    pub no_jar: bool,
    /// The helper started from the companion's APK changed, refused its
    /// arguments or speaks another protocol: the jar instead
    /// (crate::helper_source; internal to [`start`]).
    jar: bool,
}

impl StartError {
    fn again(text: impl Into<String>) -> StartError {
        StartError {
            text: text.into(),
            retry: true,
            no_jar: false,
            jar: false,
        }
    }

    fn fatal(text: impl Into<String>) -> StartError {
        StartError {
            text: text.into(),
            retry: false,
            no_jar: false,
            jar: false,
        }
    }

    fn jar(text: impl Into<String>) -> StartError {
        StartError {
            text: text.into(),
            retry: false,
            no_jar: false,
            jar: true,
        }
    }
}

/// The phone audio's helper for crate::helper_source.
pub const HELPER: crate::helper_source::Helper = crate::helper_source::Helper {
    kind: "audio",
    release: AUDIO_RELEASE,
    verify,
};

/// Starts the helper - from the installed companion's APK when it checks
/// out, else *jar* (the pinned helper, asked for only then) pushed and
/// checked on the phone - connects and reads its HELLO and FORMAT; the PCM
/// then goes into `jitter` on a reader thread of the session's own. On a
/// worker.
// gui-worker: the audio worker
pub fn start(
    dev: &Device,
    jar: &dyn Fn() -> Option<Vec<u8>>,
    params: StartParams,
    jitter: Arc<Mutex<Jitter>>,
    cancel: &Cancel,
) -> Result<AudioSession, StartError> {
    use crate::helper_source::{self as hs, PlaceError};
    let place_err = |e: PlaceError| match e {
        PlaceError::NoJar => StartError {
            text: format!(
                "phone audio needs its helper ({}), from the companion's release: download it below",
                jar_name(AUDIO_RELEASE)
            ),
            retry: false,
            no_jar: true,
            jar: false,
        },
        PlaceError::Again(m) => StartError::again(format!("phone audio: {m}")),
        PlaceError::Fatal(m) => StartError::fatal(format!("phone audio: {m}")),
    };
    let mut placed = hs::place(dev, &HELPER, jar, cancel).map_err(place_err)?;
    loop {
        let from_apk = placed.from_apk();
        // (a name of its own for each try: the APK's helper, told to end,
        // may still hold its socket - or, ending, let go of the name the
        // jar's helper took over)
        let socket = format!("axross-audio-{}", random_hex16());
        match start_from(dev, placed, params, jitter.clone(), &socket, cancel) {
            // (the APK changed between its check and the start, or its
            // helper is one this build does not speak with: the jar instead
            // - never a second try from the APK)
            Err(e) if e.jar && from_apk => {
                log::warn!("phone audio: {}: the helper is pushed", e.text);
                placed = hs::push_instead(dev, &HELPER, jar, &e.text, cancel).map_err(place_err)?;
            }
            r => return r,
        }
    }
}

/// One start of the helper from *placed* (crate::helper_source) and its
/// connection; `StartError::jar` when the APK's helper is not to be used.
// gui-worker: the audio worker
fn start_from(
    dev: &Device,
    placed: crate::helper_source::Placed,
    params: StartParams,
    jitter: Arc<Mutex<Jitter>>,
    socket: &str,
    cancel: &Cancel,
) -> Result<AudioSession, StartError> {
    use crate::helper_source as hs;
    let keep = params.keep_playing && params.source == Source::Playback;
    let cleanup = |placed: &hs::Placed| placed.remove(dev, Duration::from_secs(3));
    let shell_activity = params.sdk == 30 && params.source == Source::Submix;
    if shell_activity {
        let _ = dev.run(
            &shell_activity_start(),
            &Ctl::timeout(Duration::from_secs(10)).with_cancel(cancel),
        );
    }
    let undo_activity = |dev: &Device| {
        if shell_activity {
            let _ = dev.run(
                &shell_activity_stop(),
                &Ctl::timeout(Duration::from_secs(3)),
            );
        }
    };
    let args = format!(
        "socket={socket} source={} keep={}",
        params.source.arg(),
        u8::from(keep),
    );
    let (mut process, line) = {
        let fail = |e: StartError| {
            cleanup(&placed);
            undo_activity(dev);
            e
        };
        let mut process = dev
            .adb
            .open(
                &dev.t,
                placed.command(MAIN_CLASS, &args).as_bytes(),
                &Ctl::until_cancelled().with_cancel(cancel),
            )
            .map_err(|e| {
                fail(StartError::again(format!(
                    "phone audio: starting the helper: {e}"
                )))
            })?;
        // its line READY <name> or ERROR ... (adbd's exec: gives stderr in
        // the same stream: the helper's short failure lines may come first -
        // "axross-adb-audio: <what>" - and are passed over)
        process.set_ctl(Ctl::timeout(Duration::from_secs(15)).with_cancel(cancel));
        let line = match first_line(&mut process) {
            Ok(l) => l,
            Err(e) => {
                return Err(fail(StartError::again(format!(
                    "phone audio: the helper did not start: {e}"
                ))));
            }
        };
        if placed.from_apk() && (line == hs::APK_CHANGED || hs::incompatible(&line)) {
            process.shutdown();
            undo_activity(dev);
            return Err(StartError::jar(if line == hs::APK_CHANGED {
                "the companion's APK changed since it was checked".to_owned()
            } else {
                format!("the companion's helper said: {line}")
            }));
        }
        (process, line)
    };
    let fail = |dev: &Device, e: StartError| {
        cleanup(&placed);
        undo_activity(dev);
        e
    };
    if line != format!("READY {socket}") {
        let shown: String = line.chars().filter(|c| !c.is_control()).take(120).collect();
        return Err(fail(
            dev,
            StartError::fatal(if shown.is_empty() {
                "phone audio: the helper ended at once".to_owned()
            } else if let Some(v) = shown.strip_prefix("ERROR version ") {
                format!(
                    "phone audio: the helper on the phone is version {v}, this program needs {}",
                    placed.version
                )
            } else if shown.starts_with("ERROR android") {
                "phone audio needs Android 11 or newer".to_owned()
            } else {
                format!("phone audio: the helper said: {shown}")
            }),
        ));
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
                Err(e) if Instant::now() > until || cancel.is_cancelled() => {
                    return Err(fail(
                        dev,
                        StartError::again(format!("phone audio: the helper's socket: {e}")),
                    ));
                }
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    };
    // HELLO, then FORMAT once the capture runs (or BYE: it could not)
    sock.set_ctl(Ctl::timeout(Duration::from_secs(10)).with_cancel(cancel));
    let read_packet = |sock: &mut Conn| -> Result<(u8, Vec<u8>), StartError> {
        let mut head = [0u8; wire::HEADER];
        sock.read_exact(&mut head)
            .map_err(|e| StartError::again(format!("phone audio: {e}")))?;
        let (t, _, len, _) = wire::header(&head).map_err(StartError::fatal)?;
        let mut p = vec![0u8; len];
        sock.read_exact(&mut p)
            .map_err(|e| StartError::again(format!("phone audio: {e}")))?;
        Ok((t, p))
    };
    let (t, p) = read_packet(&mut sock).map_err(|e| fail(dev, e))?;
    if t != wire::HELLO || p.len() > 256 {
        return Err(fail(
            dev,
            StartError::fatal("phone audio: the helper did not say hello"),
        ));
    }
    let hello = wire::hello(&p).map_err(|e| fail(dev, StartError::fatal(e)))?;
    if hello.protocol != 1 && placed.from_apk() {
        sock.shutdown();
        process.shutdown();
        return Err(fail(
            dev,
            StartError::jar(format!(
                "the companion's helper speaks protocol {} (1 needed)",
                hello.protocol
            )),
        ));
    }
    if hello.protocol != 1 {
        return Err(fail(
            dev,
            StartError::fatal(format!(
                "phone audio: the helper speaks protocol {} (1 needed)",
                hello.protocol
            )),
        ));
    }
    let format = match read_packet(&mut sock).map_err(|e| fail(dev, e))? {
        (wire::FORMAT, p) => wire::format(&p).map_err(|e| fail(dev, StartError::fatal(e)))?,
        (wire::BYE, p) => {
            let why = String::from_utf8_lossy(&p).into_owned();
            return Err(fail(
                dev,
                StartError::fatal(format!("phone audio: {}", wire::bye_text(&why))),
            ));
        }
        _ => {
            return Err(fail(
                dev,
                StartError::fatal("phone audio: the helper sent no format"),
            ));
        }
    };
    // (the capture runs: Android 11's trick is undone at once)
    undo_activity(dev);
    // the reader: a phone that sends nothing for 3 s is gone (the capture
    // sends silence too, never nothing)
    let closed = Arc::new(AtomicBool::new(false));
    let reason = Arc::new(Mutex::new(None));
    let packets = Arc::new(AtomicU64::new(0));
    let gaps = Arc::new(AtomicU64::new(0));
    {
        let mut rd = sock
            .try_clone(Ctl::stall(STALL).with_cancel(cancel))
            .map_err(|e| fail(dev, StartError::again(format!("phone audio: {e}"))))?;
        let (closed, reason, packets, gaps) = (
            closed.clone(),
            reason.clone(),
            packets.clone(),
            gaps.clone(),
        );
        let channels = format.channels as usize;
        // (the buffer at the rate the helper said, never the 48 kHz assumed
        // before it spoke: review 020-correctness L3)
        fit_rate(&jitter, format.rate);
        std::thread::Builder::new()
            .name("buddy-audio-reader".into())
            .spawn(move || {
                let why = read_loop(&mut rd, &jitter, channels, &packets, &gaps);
                *reason.lock().unwrap() = Some(why);
                closed.store(true, Ordering::Release);
            })
            .map_err(|e| fail(dev, StartError::again(e.to_string())))?;
    }
    // the writer: control messages in order, never on the caller's thread
    let (ctl_tx, ctl_rx) = crossbeam_channel::bounded::<Vec<u8>>(16);
    {
        let mut wr = sock
            .try_clone(Ctl::until_cancelled().with_cancel(cancel))
            .map_err(|e| fail(dev, StartError::again(format!("phone audio: {e}"))))?;
        let closed = closed.clone();
        std::thread::Builder::new()
            .name("buddy-audio-writer".into())
            .spawn(move || {
                while let Ok(m) = ctl_rx.recv() {
                    if closed.load(Ordering::Acquire) || wr.write_all(&m).is_err() {
                        break;
                    }
                }
            })
            .map_err(|e| fail(dev, StartError::again(e.to_string())))?;
    }
    // the helper's own stdout after READY (it says nothing more; its end
    // is the helper's end)
    {
        let mut pr = process
            .try_clone(Ctl::until_cancelled().with_cancel(cancel))
            .map_err(|e| fail(dev, StartError::again(format!("phone audio: {e}"))))?;
        let closed = closed.clone();
        std::thread::Builder::new()
            .name("buddy-audio-process".into())
            .spawn(move || {
                let mut sink = [0u8; 512];
                while matches!(pr.read_some(&mut sink), Ok(n) if n > 0) {}
                closed.store(true, Ordering::Release);
            })
            .map_err(|e| fail(dev, StartError::again(e.to_string())))?;
    }
    log::info!(
        "phone audio: the helper runs (protocol {}, its version {}, {} Hz, {}, the phone {})",
        hello.protocol,
        hello.version,
        format.rate,
        if format.source == wire::SOURCE_SUBMIX {
            "the whole output"
        } else {
            "playback capture"
        },
        if format.keep { "plays on" } else { "quiet" }
    );
    Ok(AudioSession {
        hello,
        format,
        packets,
        gaps,
        ctl: ctl_tx,
        closed,
        reason,
        sock,
        process,
        dev: dev.clone(),
        way: placed.way.clone(),
        placed,
        shell_activity,
    })
}

/// The helper's answer line: the first that is READY or ERROR, the
/// helper's own stderr lines before it passed over (at most 32 lines, 4
/// KiB); "" when it ended without one.
// gui-worker: the audio worker
pub fn first_line(process: &mut Conn) -> buddy_adb::Result<String> {
    let mut line = Vec::new();
    let (mut lines, mut total) = (0, 0);
    let mut b = [0u8; 1];
    loop {
        let n = process.read_some(&mut b)?;
        total += n;
        if n == 1 && b[0] != b'\n' && line.len() < 256 {
            line.push(b[0]);
            continue;
        }
        if n == 1 && b[0] != b'\n' {
            // (a line longer than any answer: the rest is passed over)
            if total > 4096 {
                return Ok(String::new());
            }
            continue;
        }
        let text = String::from_utf8_lossy(&line).trim().to_owned();
        if text.starts_with("READY ") || text.starts_with("ERROR") || n == 0 {
            return Ok(text);
        }
        line.clear();
        lines += 1;
        if lines >= 32 || total > 4096 {
            return Ok(String::new());
        }
    }
}

/// No byte from the helper for this long: it is gone.
pub const STALL: Duration = Duration::from_secs(3);

// gui-worker: the helper's reader thread
fn read_loop(
    rd: &mut Conn,
    jitter: &Mutex<Jitter>,
    channels: usize,
    packets: &AtomicU64,
    gaps: &AtomicU64,
) -> String {
    let mut head = [0u8; wire::HEADER];
    let mut p = Vec::with_capacity(8192);
    loop {
        if let Err(e) = rd.read_exact(&mut head) {
            return match e {
                buddy_adb::AdbError::Timeout => "the phone sent no sound for 3 s".into(),
                e => format!("the helper's connection ended ({e})"),
            };
        }
        let (t, flags, len, _pts) = match wire::header(&head) {
            Ok(h) => h,
            Err(e) => return e,
        };
        p.resize(len, 0);
        if let Err(e) = rd.read_exact(&mut p) {
            return format!("the helper's connection ended ({e})");
        }
        match t {
            wire::PCM => {
                if !buddy_media::audio::pcm_ok(len, channels, wire::MAX_PCM) {
                    return "phone audio: a broken PCM packet".into();
                }
                if flags & wire::FLAG_GAP != 0 {
                    gaps.fetch_add(1, Ordering::Relaxed);
                }
                jitter.lock().unwrap().push_s16le(&p, channels);
                packets.fetch_add(1, Ordering::Relaxed);
            }
            wire::BYE => {
                return wire::bye_text(&String::from_utf8_lossy(&p));
            }
            // (PONG, STATS, anything newer: not needed here)
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::wire::*;
    use super::*;

    /// (review 020-correctness L3) a FORMAT of 44.1 kHz is played at 44.1
    /// kHz (never 9 % fast), with the same delay target.
    #[test]
    fn the_buffer_follows_the_helpers_rate() {
        let j = Mutex::new(Jitter::new(buddy_media::audio::PHONE_RATE, 120));
        fit_rate(&j, 44_100);
        let g = j.lock().unwrap();
        assert_eq!(g.in_rate(), 44_100);
        assert_eq!(g.target_frames(), 44_100 * 120 / 1000);
        drop(g);
        fit_rate(&j, 44_100);
        assert_eq!(j.lock().unwrap().in_rate(), 44_100);
    }

    fn h(s: &str) -> Vec<u8> {
        let s: String = s.split_whitespace().collect();
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    /// The contract's byte vectors (the companion's WireTest has them too).
    #[test]
    fn byte_vectors() {
        let hello_bytes = h("01 00 0000000d 0000000000000000 41584155 0001 0007 302e332e30");
        let (t, _, len, pts) = header(hello_bytes[..14].try_into().unwrap()).unwrap();
        assert_eq!((t, len, pts), (HELLO, 13, 0));
        assert_eq!(
            hello(&hello_bytes[14..]).unwrap(),
            Hello {
                protocol: 1,
                caps: 7,
                version: "0.3.0".into()
            }
        );
        let f = h("02 00 00000008 0000000000000000 0000bb80 02 01 01 01");
        assert_eq!(
            format(&f[14..]).unwrap(),
            Format {
                rate: 48_000,
                channels: 2,
                encoding: 1,
                source: 1,
                keep: true
            }
        );
        assert_eq!(
            packet(PCM, FLAG_GAP, 0x01_0203_0405, &[1, 0, 0xff, 0x7f]),
            h("03 01 00000004 0000000102030405 0100ff7f")
        );
        assert_eq!(
            packet(BYE, 0, 0, b"capture"),
            h("06 00 00000007 0000000000000000 63617074757265")
        );
        let pong = h("04 00 00000010 0000000000000000 0000000000000007 0000000000000010");
        assert_eq!(header(pong[..14].try_into().unwrap()).unwrap().2, 16);
        assert_eq!(Control::Ping(0x2a).bytes(), h("01 0008 000000000000002a"));
        assert_eq!(Control::Bye.bytes(), h("02 0000"));
    }

    #[test]
    fn bounds() {
        let mut big = [0u8; 14];
        big[2] = 0x7f;
        assert!(header(&big).is_err(), "a payload over 256 KiB");
        assert!(hello(b"AXMR\0\x01\0\x07").is_err(), "the mirror's hello");
        assert!(format(&[0; 4]).is_err());
        // a rate, channel count, encoding or source not played
        for bad in [
            h("00000000 02 01 01 01"),
            h("0000bb80 06 01 01 01"),
            h("0000bb80 02 02 01 01"),
            h("0000bb80 02 01 07 01"),
        ] {
            assert!(format(&bad).is_err(), "{bad:?}");
        }
        assert!(bye_text("capture android11").contains("unlock"));
        assert_eq!(bye_text("x\u{1b}[2J y"), "the helper ended (x[2J y)");
    }

    #[test]
    fn the_way_for_each_android() {
        assert!(choose(29, false).unwrap_err().contains("Android 11"));
        assert_eq!(choose(30, false), Ok(Source::Submix));
        assert!(choose(31, true).unwrap_err().contains("\"mute\""));
        assert_eq!(choose(33, true), Ok(Source::Playback));
        assert_eq!(choose(36, false), Ok(Source::Playback));
    }

    #[test]
    fn unpinned_is_refused() {
        // (no pin in this build unless a test sets one)
        if std::env::var_os("BUDDY_AUDIO_TEST_PIN").is_none() && PINNED.is_empty() {
            assert!(verify(b"PK anything").unwrap_err().contains("not pinned"));
            assert!(!pinned(AUDIO_RELEASE));
        }
        assert_eq!(jar_name("0.3.0"), "axross-adb-audio-0.3.0.jar");
        assert!(
            download_url("0.3.0").ends_with("/releases/download/v0.3.0/axross-adb-audio-0.3.0.jar")
        );
    }
}
