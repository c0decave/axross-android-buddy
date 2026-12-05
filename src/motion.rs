//! Reduce motion (DESIGN.md 2.5): what the system says about animations,
//! read once at the start on a worker - never on the GUI thread (it runs a
//! small program: GNOME's `gsettings`, macOS's `defaults`; Windows asks
//! user32 for its "Show animations" switch, no program). The setting in
//! Settings overrides it either way.

use std::process::{Command, Stdio};
use std::time::Duration;

/// Runs a reader with a time limit; its standard output when it ended in
/// time and well.
// gui-worker: only from `start`'s worker
fn read(program: &str, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    crate::detach::no_window(&mut cmd);
    let mut child = cmd.spawn().ok()?;
    let t = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(st)) if st.success() => break,
            Ok(Some(_)) | Err(_) => return None,
            Ok(None) if t.elapsed() > Duration::from_secs(2) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
    let mut out = String::new();
    use std::io::Read;
    child
        .stdout
        .take()?
        .take(4096)
        .read_to_string(&mut out)
        .ok()?;
    Some(out)
}

/// What a reader's answer says: GNOME's "false" (animations off), macOS's
/// "1" (reduce motion on).
pub fn parse(system: &str, answer: &str) -> Option<bool> {
    let a = answer.trim();
    match system {
        "gnome" => match a {
            "false" => Some(true),
            "true" => Some(false),
            _ => None,
        },
        "macos" => match a {
            "1" => Some(true),
            "0" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// What this system says, or None (on a worker: it runs a program).
// gui-worker: only from `start`'s worker
pub fn system_says() -> Option<bool> {
    if cfg!(target_os = "macos") {
        let a = read(
            "defaults",
            &["read", "com.apple.universalaccess", "reduceMotion"],
        )?;
        parse("macos", &a)
    } else if cfg!(windows) {
        windows_animations().map(|on| !on)
    } else {
        let a = read(
            "gsettings",
            &["get", "org.gnome.desktop.interface", "enable-animations"],
        )?;
        parse("gnome", &a)
    }
}

/// Windows' Settings → Accessibility → Visual effects → "Animation
/// effects" (SPI_GETCLIENTAREAANIMATION): a user32 call, no program - a
/// console program started from this window-only one would flash a
/// console window (review 0.2.0 UI M3).
#[cfg(windows)]
fn windows_animations() -> Option<bool> {
    const SPI_GETCLIENTAREAANIMATION: u32 = 0x1042;
    #[link(name = "user32")]
    unsafe extern "system" {
        fn SystemParametersInfoW(action: u32, param: u32, pv: *mut i32, ini: u32) -> i32;
    }
    let mut on: i32 = 1;
    // SAFETY: a plain Win32 call writing one BOOL we own
    let r = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, &mut on, 0) };
    (r != 0).then_some(on != 0)
}

#[cfg(not(windows))]
fn windows_animations() -> Option<bool> {
    None
}

/// Reads it on a worker; the answer comes as `Event::ReduceMotion`. Not in
/// the tests (BUDDY_NO_SYSTEM_READS): their window keeps motion on.
pub fn start(jobs: &crate::jobs::Jobs) {
    if std::env::var_os("BUDDY_NO_SYSTEM_READS").is_some() || cfg!(test) {
        return;
    }
    jobs.spawn("reduce-motion", |jobs| {
        let m = system_says();
        jobs.send(crate::jobs::Event::ReduceMotion(m), None);
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_answers_are_read() {
        assert_eq!(super::parse("gnome", "false\n"), Some(true));
        assert_eq!(super::parse("gnome", "true"), Some(false));
        assert_eq!(super::parse("macos", "1"), Some(true));
        // (Windows answers through user32, not a program's text)
        assert_eq!(
            super::parse("windows", "    MinAnimate    REG_SZ    0"),
            None
        );
        assert_eq!(super::parse("gnome", "maybe"), None);
    }
}
