//! The computer's secret mark against a real X server of its own (Xvfb):
//! what buddy sets on a sensitive clip is what it reads as one. The user's
//! own display is never used. Without Xvfb installed this checks nothing
//! and says so.
#![cfg(all(unix, not(target_os = "macos")))]

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};

use axross_android_buddy::clipboard::host::{HostClipboard, HostContent, System};

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn a_sensitive_clip_copied_here_carries_the_mark_and_is_read_as_one() {
    // (-displayfd: the server picks a free number and writes it)
    let started = Command::new("Xvfb")
        .args(["-displayfd", "1", "-nolisten", "tcp"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = started else {
        eprintln!("skipped: no Xvfb");
        return;
    };
    let out = child.stdout.take().expect("piped");
    let _server = Server(child);
    let mut number = String::new();
    BufReader::new(out)
        .read_line(&mut number)
        .expect("Xvfb names its display");
    assert!(!number.trim().is_empty(), "Xvfb did not start");
    // SAFETY: the only test of this program; no other thread reads the
    // environment yet.
    unsafe {
        std::env::set_var("DISPLAY", format!(":{}", number.trim()));
        std::env::remove_var("WAYLAND_DISPLAY");
    }

    let mut clipboard = System::default();
    assert!(!clipboard.marked(), "nothing is there yet");
    clipboard.set_text("an ordinary line", false).unwrap();
    assert!(!clipboard.marked(), "an ordinary clip has no mark");
    clipboard.set_text("test-secret-1", true).unwrap();
    assert!(clipboard.marked(), "the sensitive text");
    assert!(matches!(clipboard.get(), Ok(HostContent::Text(t)) if t == "test-secret-1"));
    clipboard
        .set_image(
            &buddy_media::Rgba {
                width: 2,
                height: 2,
                pixels: vec![255; 16],
            },
            true,
        )
        .unwrap();
    assert!(clipboard.marked(), "the sensitive picture");
    clipboard.set_text("ordinary again", false).unwrap();
    assert!(!clipboard.marked(), "the mark goes with its clip");
}
