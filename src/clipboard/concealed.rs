//! Whether the program that put the clip on this computer's clipboard
//! marked it as a secret: the marks password managers set. arboard reads no
//! such mark, so this asks the system beside it, through the crates arboard
//! itself uses. A password a program copies without a mark is a clip like
//! any other - nothing can tell.
//!
//! | system | mark |
//! |---|---|
//! | X11, Wayland | `x-kde-passwordManagerHint` = `secret` |
//! | macOS | `org.nspasteboard.ConcealedType`, `...TransientType` |
//! | Windows | `ExcludeClipboardContentFromMonitorProcessing`, `CanIncludeInClipboardHistory` = 0 |

/// True when the clipboard holds a marked clip. A mark that is there but
/// cannot be read counts as set.
// gui-worker: the host clipboard's thread
#[cfg(all(unix, not(target_os = "macos")))]
pub fn marked() -> bool {
    if std::env::var_os("WAYLAND_DISPLAY").is_some()
        && let Some(m) = wayland()
    {
        return m;
    }
    x11().unwrap_or(false)
}

#[cfg(all(unix, not(target_os = "macos")))]
const HINT: &str = "x-kde-passwordManagerHint";

/// None: this compositor has no data control (arboard then goes through
/// XWayland, and so does this).
// gui-worker: the host clipboard's thread
#[cfg(all(unix, not(target_os = "macos")))]
fn wayland() -> Option<bool> {
    use std::io::Read;
    use wl_clipboard_rs::paste::{ClipboardType, Error, MimeType, Seat};
    use wl_clipboard_rs::paste::{get_contents, get_mime_types};
    let types = match get_mime_types(ClipboardType::Regular, Seat::Unspecified) {
        Ok(t) => t,
        Err(Error::ClipboardEmpty | Error::NoSeats | Error::NoMimeType) => return Some(false),
        Err(_) => return None,
    };
    if !types.contains(HINT) {
        return Some(false);
    }
    let value = get_contents(
        ClipboardType::Regular,
        Seat::Unspecified,
        MimeType::Specific(HINT),
    );
    let Ok((pipe, _)) = value else {
        return Some(true);
    };
    let mut v = Vec::new();
    Some(pipe.take(64).read_to_end(&mut v).is_err() || v == b"secret")
}

/// None: no X server, or it did not answer.
// gui-worker: the host clipboard's thread
#[cfg(all(unix, not(target_os = "macos")))]
fn x11() -> Option<bool> {
    use std::time::{Duration, Instant};
    use x11rb::connection::Connection;
    use x11rb::protocol::Event;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, CreateWindowAux, WindowClass};
    use x11rb::{COPY_DEPTH_FROM_PARENT, CURRENT_TIME, NONE};

    let (conn, screen) = x11rb::connect(None).ok()?;
    let root = conn.setup().roots.get(screen)?.root;
    let window = conn.generate_id().ok()?;
    conn.create_window(
        COPY_DEPTH_FROM_PARENT,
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
    .ok()?;
    let atom = |name: &str| {
        Some(
            conn.intern_atom(false, name.as_bytes())
                .ok()?
                .reply()
                .ok()?
                .atom,
        )
    };
    let clipboard = atom("CLIPBOARD")?;
    let targets = atom("TARGETS")?;
    let hint = atom(HINT)?;
    let property = atom("AXROSS_BUDDY_MARK")?;
    // (the owner may be busy or gone: never longer than this)
    let convert = |target: u32| -> Option<bool> {
        conn.convert_selection(window, clipboard, target, property, CURRENT_TIME)
            .ok()?;
        conn.flush().ok()?;
        let until = Instant::now() + Duration::from_millis(500);
        loop {
            match conn.poll_for_event().ok()? {
                Some(Event::SelectionNotify(e)) if e.target == target => {
                    return Some(e.property != NONE);
                }
                Some(_) => {}
                None if Instant::now() > until => return None,
                None => std::thread::sleep(Duration::from_millis(2)),
            }
        }
    };
    let read = |len: u32| {
        conn.get_property(true, window, property, AtomEnum::ANY, 0, len)
            .ok()?
            .reply()
            .ok()
    };
    // (no owner: nothing is there)
    if !convert(targets)? {
        return Some(false);
    }
    let listed = read(1024)?;
    if !listed.value32()?.any(|a| a == hint) {
        return Some(false);
    }
    if !convert(hint).unwrap_or(false) {
        return Some(true);
    }
    Some(read(16).is_none_or(|p| p.value == b"secret"))
}

// gui-worker: the host clipboard's thread
#[cfg(windows)]
pub fn marked() -> bool {
    use clipboard_win::{Clipboard, raw, register_format};
    let format = |name: &str| register_format(name).map(std::num::NonZeroU32::get);
    if format("ExcludeClipboardContentFromMonitorProcessing").is_some_and(raw::is_format_avail) {
        return true;
    }
    let Some(history) = format("CanIncludeInClipboardHistory") else {
        return false;
    };
    if !raw::is_format_avail(history) {
        return false;
    }
    let Ok(_open) = Clipboard::new_attempts(5) else {
        return true;
    };
    let mut value = [0u8; 4];
    raw::get(history, &mut value).is_err() || u32::from_le_bytes(value) == 0
}

// gui-worker: the host clipboard's thread
#[cfg(target_os = "macos")]
pub fn marked() -> bool {
    use objc2_app_kit::NSPasteboard;
    use objc2_foundation::NSString;
    let Some(types) = NSPasteboard::generalPasteboard().types() else {
        return false;
    };
    [
        "org.nspasteboard.ConcealedType",
        "org.nspasteboard.TransientType",
    ]
    .iter()
    .any(|t| types.containsObject(&NSString::from_str(t)))
}
