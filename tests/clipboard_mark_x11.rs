//! The computer's secret mark against a real X server of its own (Xvfb):
//! what buddy sets on a sensitive clip is what it reads as one. The user's
//! own display is never used. Without Xvfb installed this checks nothing
//! and says so.
#![cfg(all(unix, not(target_os = "macos")))]

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};

use axross_android_buddy::clipboard::concealed::Mark;
use axross_android_buddy::clipboard::host::{HostClipboard, HostContent, System};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ConnectionExt, CreateWindowAux, WindowClass};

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
    assert_eq!(clipboard.mark(), Mark::Absent, "nothing is there yet");
    clipboard.set_text("an ordinary line", false).unwrap();
    assert_eq!(clipboard.mark(), Mark::Absent, "an ordinary clip");
    clipboard.set_text("test-secret-1", true).unwrap();
    assert_eq!(clipboard.mark(), Mark::Secret, "the sensitive text");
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
    assert_eq!(clipboard.mark(), Mark::Secret, "the sensitive picture");
    clipboard.set_text("ordinary again", false).unwrap();
    assert_eq!(
        clipboard.mark(),
        Mark::Absent,
        "the mark goes with its clip"
    );

    // a busy program: it holds the clipboard and answers nothing
    let (busy, screen) = x11rb::connect(None).unwrap();
    let root = busy.setup().roots[screen].root;
    let window = busy.generate_id().unwrap();
    busy.create_window(
        0,
        window,
        root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_ONLY,
        0,
        &CreateWindowAux::new(),
    )
    .unwrap();
    let atom = busy
        .intern_atom(false, b"CLIPBOARD")
        .unwrap()
        .reply()
        .unwrap()
        .atom;
    busy.set_selection_owner(window, atom, x11rb::CURRENT_TIME)
        .unwrap();
    busy.get_input_focus().unwrap().reply().unwrap();
    assert_eq!(
        clipboard.mark(),
        Mark::Unreadable,
        "not asked is not absent"
    );
}
