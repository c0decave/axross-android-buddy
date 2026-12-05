//! Reduce motion (DESIGN.md 2.5): what the system says about animations,
//! read once at the start on a worker - never on the GUI thread (it runs a
//! small program: GNOME's `gsettings`, macOS's `defaults`, Windows' `reg`).
//! The setting in Settings overrides it either way.

use std::process::{Command, Stdio};
use std::time::Duration;

/// Runs a reader with a time limit; its standard output when it ended in
/// time and well.
// gui-worker: only from `start`'s worker
fn read(program: &str, args: &[&str]) -> Option<String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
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
/// "1" (reduce motion on), Windows' MinAnimate "0x0"/"0" (off).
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
        "windows" => {
            // "    MinAnimate    REG_SZ    0"
            let v = a.lines().find(|l| l.contains("MinAnimate"))?;
            let last = v.split_whitespace().last()?;
            Some(last == "0")
        }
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
        let a = read(
            "reg",
            &[
                "query",
                "HKCU\\Control Panel\\Desktop\\WindowMetrics",
                "/v",
                "MinAnimate",
            ],
        )?;
        parse("windows", &a)
    } else {
        let a = read(
            "gsettings",
            &["get", "org.gnome.desktop.interface", "enable-animations"],
        )?;
        parse("gnome", &a)
    }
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
        assert_eq!(
            super::parse(
                "windows",
                "\nHKEY_CURRENT_USER\\Control Panel\\Desktop\\WindowMetrics\n    MinAnimate    REG_SZ    0\n"
            ),
            Some(true)
        );
        assert_eq!(super::parse("gnome", "maybe"), None);
    }
}
