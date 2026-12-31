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

/// What could be found out about the mark.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mark {
    /// The system says there is none.
    #[default]
    Absent,
    /// Marked (also a mark that is listed and whose value can't be read).
    Secret,
    /// The system could not be asked: live does not send such a clip.
    Unreadable,
}

impl Mark {
    /// Of two looks at one clip (another program may copy between them).
    pub fn worst(self, other: Mark) -> Mark {
        match (self, other) {
            (Mark::Secret, _) | (_, Mark::Secret) => Mark::Secret,
            (Mark::Unreadable, _) | (_, Mark::Unreadable) => Mark::Unreadable,
            _ => Mark::Absent,
        }
    }
}

/// The mark of the clip that is on the clipboard now.
// gui-worker: the host clipboard's thread
#[cfg(all(unix, not(target_os = "macos")))]
pub fn mark() -> Mark {
    if std::env::var_os("WAYLAND_DISPLAY").is_some()
        && let Some(m) = wayland()
    {
        return m;
    }
    x11().unwrap_or(Mark::Unreadable)
}

#[cfg(all(unix, not(target_os = "macos")))]
const HINT: &str = "x-kde-passwordManagerHint";

/// None: no data control to ask (arboard then goes through XWayland, and so
/// does this).
// gui-worker: the host clipboard's thread
#[cfg(all(unix, not(target_os = "macos")))]
fn wayland() -> Option<Mark> {
    use std::io::Read;
    use wl_clipboard_rs::paste::{ClipboardType, Error, MimeType, Seat};
    use wl_clipboard_rs::paste::{get_contents, get_mime_types};
    let types = match get_mime_types(ClipboardType::Regular, Seat::Unspecified) {
        Ok(t) => t,
        Err(Error::ClipboardEmpty | Error::NoSeats | Error::NoMimeType) => {
            return Some(Mark::Absent);
        }
        Err(
            Error::MissingProtocol { .. } | Error::WaylandConnection(_) | Error::SocketOpenError(_),
        ) => return None,
        Err(_) => return Some(Mark::Unreadable),
    };
    if !types.contains(HINT) {
        return Some(Mark::Absent);
    }
    let value = get_contents(
        ClipboardType::Regular,
        Seat::Unspecified,
        MimeType::Specific(HINT),
    );
    let Ok((pipe, _)) = value else {
        return Some(Mark::Secret);
    };
    let mut v = Vec::new();
    Some(
        if pipe.take(64).read_to_end(&mut v).is_err() || v == b"secret" {
            Mark::Secret
        } else {
            Mark::Absent
        },
    )
}

/// None: no X server, or the clipboard's owner did not say what it offers.
// gui-worker: the host clipboard's thread
#[cfg(all(unix, not(target_os = "macos")))]
fn x11() -> Option<Mark> {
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
    if conn
        .get_selection_owner(clipboard)
        .ok()?
        .reply()
        .ok()?
        .owner
        == NONE
    {
        return Some(Mark::Absent);
    }
    // (an owner that refuses to say what it offers, or does not answer)
    if !convert(targets)? {
        return None;
    }
    let listed = read(1024)?;
    if !listed.value32()?.any(|a| a == hint) {
        return Some(Mark::Absent);
    }
    if !convert(hint).unwrap_or(false) {
        return Some(Mark::Secret);
    }
    Some(if read(16).is_none_or(|p| p.value == b"secret") {
        Mark::Secret
    } else {
        Mark::Absent
    })
}

// gui-worker: the host clipboard's thread
#[cfg(windows)]
pub fn mark() -> Mark {
    use clipboard_win::{Clipboard, raw, register_format};
    let format = |name: &str| register_format(name).map(std::num::NonZeroU32::get);
    let (Some(exclude), Some(history)) = (
        format("ExcludeClipboardContentFromMonitorProcessing"),
        format("CanIncludeInClipboardHistory"),
    ) else {
        return Mark::Unreadable;
    };
    if raw::is_format_avail(exclude) {
        return Mark::Secret;
    }
    if !raw::is_format_avail(history) {
        return Mark::Absent;
    }
    let Ok(_open) = Clipboard::new_attempts(5) else {
        return Mark::Secret;
    };
    let mut value = [0u8; 4];
    if raw::get(history, &mut value).is_err() || u32::from_le_bytes(value) == 0 {
        Mark::Secret
    } else {
        Mark::Absent
    }
}

// gui-worker: the host clipboard's thread
#[cfg(target_os = "macos")]
pub fn mark() -> Mark {
    use objc2_app_kit::NSPasteboard;
    use objc2_foundation::NSString;
    // (a plain thread has no pool of its own: what AppKit hands out would
    // pile up, twice a second while live sends)
    objc2_6::rc::autoreleasepool(|_| {
        let Some(types) = NSPasteboard::generalPasteboard().types() else {
            return Mark::Unreadable;
        };
        let marked = [
            "org.nspasteboard.ConcealedType",
            "org.nspasteboard.TransientType",
        ]
        .iter()
        .any(|t| types.containsObject(&NSString::from_str(t)));
        if marked { Mark::Secret } else { Mark::Absent }
    })
}
