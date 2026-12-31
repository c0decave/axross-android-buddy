//! The phone's screen off while the live view mirrors it (scrcpy's
//! `--turn-screen-off`): axross-android-companion's `axross-adb-display`
//! (its docs/ADB-DISPLAY.md), a small Java program pushed to
//! /data/local/tmp for the time it is needed and run with `app_process`
//! under the shell's rights. It turns the phone's panel off - the phone
//! stays awake for Android, so the live view goes on - and on again.
//!
//! **How it comes back on.** When the switch is turned off or the live
//! view ends, the worker sends `on`/`quit`; when this program quits, its
//! connections close. When it crashes or the cable goes, adbd closes the
//! helper's stdin: the helper turns the display on at that end. Should the
//! helper itself die, its guard (a second process, `setsid`, fed through a
//! pipe) does. The phone's power button twice always lights it too.
//!
//! The way per Android version (the helper chooses; the window shows it):
//! Android 8-9 the built-in display through SurfaceControl; 10-13 every
//! physical display through SurfaceControl; 14 and newer through
//! DisplayControl from the system server's classpath. Android 15's
//! `cmd display power-off` is not used: scrcpy found its call unreliable,
//! and nothing would turn the display back on after a crash.
//!
//! The helper is a release asset of the companion, built reproducibly in
//! its CI; its SHA-256 is pinned here ([`PINNED`]) and checked before every
//! push, and again on the phone (`sha256sum`) before it runs. It deletes
//! its jar as soon as it has started; the worker deletes it again at the
//! end. With the companion 0.4.0 or newer installed (checked:
//! crate::helper_source) it runs from the companion's APK instead and
//! nothing is pushed; the window says which.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use buddy_adb::{Cancel, Conn, Ctl};
use buddy_device::{Cmd, Device};
use crossbeam_channel::{Receiver, Sender};

use crate::helper_source::{self, HelperWay, PlaceError, Placed};
use crate::jobs::Jobs;

/// The helper's release (the companion's version that ships it).
pub const DISPLAY_RELEASE: &str = "0.5.0";

/// Released helpers (the companion release's SHA256SUMS), newest first.
/// Empty until the companion release that carries the helper is out: the
/// switch then says why it is unavailable, and a release build of the
/// buddy is refused (src/lib.rs).
pub const PINNED: &[(&str, &str)] = &[
    (
        "0.5.0",
        "7dec91f1a03b2904829329349a9e268c417f2b6ce16b99be4328976718b622ba",
    ),
    (
        "0.4.1",
        "d0e4d5b9b3f0a8b3490d7a05380079981fd70d71e99729e312c4c52f4de61042",
    ),
    (
        "0.4.0",
        "d4aa94011fe7b09f3f40444a8d15a19dafdf16e3f7d4a2726ff9acf1bdcc08a2",
    ),
    (
        "0.3.1",
        "d427d5ac42d35c7f7a9c6b5237f019724f3d613efb9b84302c288e4f094c688c",
    ),
    (
        "0.3.0",
        "deb550f5fb12908758373350e6c1c88c112181c7eb502acfe46f5b3aff737d6c",
    ),
];

pub const MAIN_CLASS: &str = "io.github.c0decave.axross.display.Main";
/// The largest jar taken.
pub const MAX_JAR: u64 = 1 << 20;
/// The oldest Android the helper runs on (8.0).
pub const MIN_SDK: u32 = 26;
/// The helper's answers come within this long (the guard's start included).
pub const ANSWER: Duration = Duration::from_secs(15);

/// The screen-off helper for crate::helper_source.
pub const HELPER: helper_source::Helper = helper_source::Helper {
    kind: "display",
    release: DISPLAY_RELEASE,
    verify,
};

pub fn jar_name(version: &str) -> String {
    format!("axross-adb-display-{version}.jar")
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

/// The tests' stand-in helper: `BUDDY_DISPLAY_TEST_PIN` (a SHA-256 in hex)
/// replaces the pin - in a debug build only.
fn test_pin() -> Option<[u8; 32]> {
    if !cfg!(debug_assertions) {
        return None;
    }
    std::env::var("BUDDY_DISPLAY_TEST_PIN")
        .ok()
        .and_then(|h| buddy_companion::setup::digest_bytes(&h))
}

/// The pin of the helper this build uses.
pub fn pin() -> Option<[u8; 32]> {
    test_pin().or_else(|| {
        PINNED
            .iter()
            .find(|(v, _)| *v == DISPLAY_RELEASE)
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
    if crate::companion_update::jar_trusted("display", jar) {
        return Ok(());
    }
    let want = pin().ok_or_else(|| {
        format!(
            "the screen-off helper axross-adb-display {DISPLAY_RELEASE} is not pinned in this build yet"
        )
    })?;
    let have = crate::companion_get::sha256(jar);
    if have == want {
        Ok(())
    } else {
        Err(format!(
            "the screen-off helper is not the pinned {DISPLAY_RELEASE} build (its SHA-256 is {}): not used",
            hex(&have)
        ))
    }
}

/// Where a downloaded helper is kept.
pub fn cache_path() -> Option<PathBuf> {
    crate::companion_get::cache_dir().map(|d| d.join(jar_name(DISPLAY_RELEASE)))
}

/// The helper beside the program (the release archive carries it) or
/// downloaded earlier - checked against its pin.
// gui-worker: read on the display worker
pub fn find_jar() -> Result<Vec<u8>, String> {
    if pin().is_none() {
        return Err(format!(
            "the screen-off helper axross-adb-display {DISPLAY_RELEASE} is not pinned in this build yet (it comes with the companion's next release)"
        ));
    }
    let mut places: Vec<PathBuf> = crate::companion_get::bundle_dirs()
        .into_iter()
        .map(|d| d.join(jar_name(DISPLAY_RELEASE)))
        .collect();
    places.extend(cache_path());
    if let Some(d) = std::env::var_os("BUDDY_DISPLAY_JAR") {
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
            Ok(b) if verify(&b).is_ok() => return Ok(b),
            Ok(_) => log::warn!("screen off: a helper that is not the pinned build, left alone"),
            Err(e) => log::warn!("screen off: the helper could not be read: {e}"),
        }
    }
    Err(format!(
        "the screen-off helper ({}) is not beside the program: download it here, or put it there",
        jar_name(DISPLAY_RELEASE)
    ))
}

/// The helper from the companion's GitHub release (an explicit click),
/// checked against its pin, kept in the cache folder.
// gui-worker: on a worker only (the download job)
pub fn download() -> Result<PathBuf, String> {
    #[cfg(feature = "net")]
    {
        if pin().is_none() {
            return Err(format!(
                "the screen-off helper {DISPLAY_RELEASE} is not pinned in this build yet"
            ));
        }
        let path = cache_path().ok_or("no cache folder to keep the helper in")?;
        let web = crate::companion_get::Web::new(true, Duration::from_secs(30));
        let bytes = crate::companion_get::fetch(
            &web,
            &download_url(DISPLAY_RELEASE),
            MAX_JAR,
            &crate::companion_get::Allowed::github(),
        )?;
        verify(&bytes)?;
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d).map_err(|e| format!("the cache folder: {e}"))?;
        }
        let tmp = path.with_extension("part");
        std::fs::write(&tmp, &bytes).map_err(|e| format!("the cache folder: {e}"))?;
        std::fs::rename(&tmp, &path).map_err(|e| format!("the cache folder: {e}"))?;
        Ok(path)
    }
    #[cfg(not(feature = "net"))]
    {
        Err("this build has no network access: put the helper beside the program".into())
    }
}

/// The helper's way, for people.
pub fn way_label(way: &str) -> &'static str {
    match way {
        "built-in" => "Android 8-9: the built-in display (SurfaceControl)",
        "surface-control" => "every physical display (SurfaceControl)",
        "display-control" => "every physical display (DisplayControl, Android 14+)",
        _ => "the helper's own way",
    }
}

/// What the worker tells the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DisplayEvent {
    /// The helper is pushed and started.
    Starting,
    /// The phone's display is off: how many, by which way, and where the
    /// helper runs from.
    Off {
        displays: u32,
        way: String,
        helper: HelperWay,
    },
    /// The phone's user woke the phone (its power button): the display is
    /// on, and stays so.
    Woke,
    /// It could not be turned off (or the helper ended): why. The display
    /// is on (or was never off).
    Failed(String),
    /// The display is on again (the worker ended as asked).
    Restored,
}

/// A running screen-off: dropping it (or [`DisplayHandle::stop`]) turns the
/// display back on.
pub struct DisplayHandle {
    pub id: u64,
    pub events: Receiver<DisplayEvent>,
    cancel: Cancel,
}

impl DisplayHandle {
    pub fn stop(&self) {
        self.cancel.cancel();
    }
}

impl Drop for DisplayHandle {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// Starts the helper on a worker of its own and turns the display off; the
/// handle's drop ends it and turns the display on.
pub fn start(jobs: &Jobs, dev: Device) -> DisplayHandle {
    let cancel = Cancel::new();
    let (tx, rx) = crossbeam_channel::unbounded();
    let id = crate::jobs::worker_id();
    {
        let cancel = cancel.clone();
        jobs.spawn("display", move |jobs| {
            let tell = |ev: DisplayEvent| {
                let _ = tx.send(ev);
                jobs.repaint();
            };
            worker(&dev, &cancel, &tell);
        });
    }
    DisplayHandle {
        id,
        events: rx,
        cancel,
    }
}

/// The phone's API level.
// gui-worker: the display worker
fn sdk(dev: &Device, cancel: &Cancel) -> Result<u32, String> {
    let out = dev
        .run(
            &Cmd::new("getprop").lit("ro.build.version.sdk"),
            &Ctl::timeout(buddy_device::SHORT).with_cancel(cancel),
        )
        .map_err(|e| e.to_string())?;
    out.stdout_text()
        .trim()
        .parse()
        .map_err(|_| "the phone's Android version could not be read".into())
}

/// A helper's line, the stderr lines before it passed over ("" at the end).
// gui-worker: the display worker's reader
fn read_line(c: &mut Conn) -> buddy_adb::Result<Option<String>> {
    let mut line = Vec::new();
    let mut b = [0u8; 1];
    loop {
        let n = c.read_some(&mut b)?;
        if n == 0 {
            return Ok(if line.is_empty() {
                None
            } else {
                Some(String::from_utf8_lossy(&line).trim().to_owned())
            });
        }
        if b[0] == b'\n' {
            let t = String::from_utf8_lossy(&line).trim().to_owned();
            line.clear();
            // (the helper's own failure lines on stderr, merged by exec:)
            if t.starts_with("axross-adb-display:") || t.is_empty() {
                continue;
            }
            return Ok(Some(t));
        }
        if line.len() < 256 {
            line.push(b[0]);
        }
    }
}

/// The helper's answer to `READY`: (way) or why not.
pub fn ready(line: &str) -> Result<String, String> {
    ready_for(line, DISPLAY_RELEASE)
}

/// [`ready`], the helper started as version *needed*.
pub fn ready_for(line: &str, needed: &str) -> Result<String, String> {
    if let Some(rest) = line.strip_prefix("READY ") {
        let mut it = rest.split_whitespace();
        return match (it.next(), it.next()) {
            (Some("1"), Some(way)) => Ok(way.chars().take(40).collect()),
            (Some(p), _) => Err(format!("the helper speaks protocol {p} (1 needed)")),
            _ => Err("the helper's start line is not understood".into()),
        };
    }
    let shown: String = line.chars().filter(|c| !c.is_control()).take(120).collect();
    Err(if shown.is_empty() {
        "the helper ended at once".to_owned()
    } else if let Some(v) = shown.strip_prefix("ERROR version ") {
        format!("the helper on the phone is version {v}, this program needs {needed}")
    } else if shown.starts_with("ERROR android") {
        "turning the screen off needs Android 8 or newer".to_owned()
    } else if shown == "ERROR guard" {
        "the helper could not start its guard (what turns the display back on after a crash): not turned off".to_owned()
    } else {
        format!("the helper said: {shown}")
    })
}

// gui-worker: the display job
fn worker(dev: &Device, cancel: &Cancel, tell: &dyn Fn(DisplayEvent)) {
    tell(DisplayEvent::Starting);
    let r = run(dev, cancel, tell);
    match r {
        Ok(()) => tell(DisplayEvent::Restored),
        Err(e) if cancel.is_cancelled() => {
            log::debug!("screen off: ended while starting: {e}");
            tell(DisplayEvent::Restored)
        }
        Err(e) => tell(DisplayEvent::Failed(e)),
    }
}

// gui-worker: the display job
fn run(dev: &Device, cancel: &Cancel, tell: &dyn Fn(DisplayEvent)) -> Result<(), String> {
    let sdk = sdk(dev, cancel)?;
    if sdk < MIN_SDK {
        return Err(format!(
            "turning the screen off needs Android 8 or newer (this phone: API {sdk})"
        ));
    }
    // from the companion's APK when it checks out, else the jar pushed
    let jar =
        || crate::companion_update::phone_jar(dev, "display", cancel).or_else(|| find_jar().ok());
    let place_err = |e: PlaceError| match e {
        PlaceError::NoJar => find_jar().err().unwrap_or_else(|| "no helper".into()),
        PlaceError::Again(m) | PlaceError::Fatal(m) => m,
    };
    let mut placed = helper_source::place(dev, &HELPER, &jar, cancel).map_err(place_err)?;
    let (mut conn, first) = loop {
        // (from the APK: its digest, which the helper checks once more
        // right before it starts its guard from the APK)
        let args = placed
            .apk_sha256()
            .map(|h| format!("apk_sha256={h}"))
            .unwrap_or_default();
        let mut process = match dev.adb.open(
            &dev.t,
            placed.command(MAIN_CLASS, &args).as_bytes(),
            &Ctl::timeout(ANSWER).with_cancel(cancel),
        ) {
            Ok(c) => c,
            Err(e) => {
                placed.remove(dev, Duration::from_secs(3));
                return Err(format!("starting the helper: {e}"));
            }
        };
        if placed.from_apk() {
            // (the APK's digest checked again in the start command - and by
            // the helper before its guard: when it changed since the check,
            // or the APK's helper is one this build does not speak with
            // (its arguments refused, another protocol), the jar instead -
            // never a second try from the APK)
            let first =
                read_line(&mut process).map_err(|e| format!("the helper did not start: {e}"))?;
            let line = first.as_deref().unwrap_or("");
            let other_protocol = line
                .strip_prefix("READY ")
                .is_some_and(|r| r.split_whitespace().next() != Some("1"));
            if line == helper_source::APK_CHANGED
                || helper_source::incompatible(line)
                || other_protocol
            {
                process.shutdown();
                log::warn!(
                    "screen off: the companion's helper said {line:?}: the helper is pushed"
                );
                placed = helper_source::push_instead(dev, &HELPER, &jar, line, cancel)
                    .map_err(place_err)?;
                continue;
            }
            break (process, first);
        }
        break (process, None);
    };
    let process = &mut conn;
    let mut lines = None;
    let result = session(process, &placed, first, cancel, tell, &mut lines);
    // the end, however it came: `quit` (the display on, the helper ends)
    // within a moment, never the job's cancel - then the connection closes,
    // which turns it on as well
    process.set_ctl(Ctl::timeout(Duration::from_millis(1500)));
    if process.write_all(b"quit\n").is_ok() {
        let until = Instant::now() + Duration::from_millis(1500);
        while let Some(left) = until.checked_duration_since(Instant::now()) {
            let l = match &lines {
                Some(rx) => rx.recv_timeout(left).ok().flatten(),
                None => read_line(process).ok().flatten(),
            };
            match l {
                Some(l) if l == "BYE" => break,
                Some(_) => continue,
                None => break,
            }
        }
    }
    process.shutdown();
    // (the helper deleted its jar when it started; once more, in case it
    // never got that far - nothing for the APK)
    placed.remove(dev, Duration::from_secs(3));
    result
}

/// The helper started: READY, `off`, then its lines until the cancel.
// gui-worker: the display job
fn session(
    process: &mut Conn,
    placed: &Placed,
    first: Option<String>,
    cancel: &Cancel,
    tell: &dyn Fn(DisplayEvent),
    lines: &mut Option<Receiver<Option<String>>>,
) -> Result<(), String> {
    let first = match first {
        Some(l) => Some(l),
        None => read_line(process).map_err(|e| format!("the helper did not start: {e}"))?,
    };
    let way = ready_for(first.as_deref().unwrap_or(""), &placed.version)?;
    process
        .write_all(b"off\n")
        .map_err(|e| format!("the helper: {e}"))?;
    let answer = read_line(process)
        .map_err(|e| format!("the helper did not answer: {e}"))?
        .unwrap_or_default();
    let displays = match answer.strip_prefix("OK off ") {
        Some(n) => n.trim().parse::<u32>().unwrap_or(1),
        None => {
            let why = answer.strip_prefix("ERROR off ").unwrap_or(&answer);
            let why: String = why.chars().filter(|c| !c.is_control()).take(80).collect();
            return Err(format!(
                "this phone did not let its display be turned off ({why})"
            ));
        }
    };
    tell(DisplayEvent::Off {
        displays,
        way: way.clone(),
        helper: placed.way.clone(),
    });
    log::info!(
        "screen off: the phone's display is off ({displays}, {}; {})",
        way_label(&way),
        placed.way.label()
    );
    // its lines on a reader of their own; this thread watches the cancel
    let (tx, rx): (Sender<Option<String>>, Receiver<Option<String>>) =
        crossbeam_channel::bounded(8);
    let mut rd = process
        .try_clone(Ctl::until_cancelled())
        .map_err(|e| e.to_string())?;
    std::thread::Builder::new()
        .name("buddy-display-reader".into())
        .spawn(move || {
            loop {
                let l = read_line(&mut rd).ok().flatten();
                let end = l.is_none();
                if tx.send(l).is_err() || end {
                    break;
                }
            }
        })
        .map_err(|e| e.to_string())?;
    let rx = lines.insert(rx);
    loop {
        if cancel.is_cancelled() {
            return Ok(());
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(Some(l)) if l == "EVENT woke" => {
                tell(DisplayEvent::Woke);
                return Ok(());
            }
            Ok(Some(_)) => {}
            Ok(None) | Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                return Err(
                    "the screen-off helper ended (the phone turns its display back on)".into(),
                );
            }
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ready_lines() {
        assert_eq!(
            ready("READY 1 display-control"),
            Ok("display-control".into())
        );
        assert!(ready("READY 2 x").unwrap_err().contains("protocol 2"));
        assert!(ready("ERROR version 0.4.0").unwrap_err().contains("0.4.0"));
        assert!(ready("ERROR android 25").unwrap_err().contains("Android 8"));
        assert!(ready("ERROR guard").unwrap_err().contains("guard"));
        assert!(ready("").unwrap_err().contains("ended"));
    }

    #[test]
    fn unpinned_is_refused() {
        // (no pin in this build until the companion's release: never run)
        if PINNED.is_empty() && std::env::var_os("BUDDY_DISPLAY_TEST_PIN").is_none() {
            assert!(verify(b"anything").unwrap_err().contains("not pinned"));
            assert!(find_jar().unwrap_err().contains("not pinned"));
        }
        assert!(!pinned("9.9.9"));
        assert_eq!(jar_name("0.3.0"), "axross-adb-display-0.3.0.jar");
    }
}
