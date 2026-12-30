//! The lowest layer of the plaintext gate (review net-10 R10-1): which
//! services a network transport may be asked for before its question is
//! answered.
//!
//! The window says each frame, for every listed transport, whether its
//! question is answered ([`set`]). [`Adb::open`](crate::Adb::open) - the one
//! place every shell, `exec:`, `sync:` and `localabstract:` stream to a phone
//! is made - asks [`check`]: for a network transport whose question is open
//! (or that nobody said anything about: fail closed) a service is refused
//! unless it is on [`ALLOWED`]. Nothing above this layer can forget to ask:
//! a new page, timer, worker or after-job that talks to a closed phone gets
//! an error, not data.
//!
//! What the list holds is exactly what the connection card itself needs
//! (who the phone is, its model and Android version, how fast the link is)
//! and what the companion's own sealed channel needs to start and to pair.
//! Each item says why. Anything else - a directory listing, a file, a
//! package list, the clipboard, a settings dump - is not on it.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::error::{AdbError, Result};

/// One thing a closed network transport may be asked.
pub struct Item {
    /// What is sent, in words.
    pub what: &'static str,
    /// Why the card or the companion needs it before any answer.
    pub why: &'static str,
}

/// The most transports the table holds (more stay closed, and are logged).
const MAX_ENTRIES: usize = 256;

/// The pre-answer allow-list. [`classify`] decides by the same indices;
/// docs/PHONE-NETWORK.md prints this table (a test keeps them equal).
pub const ALLOWED: &[Item] = &[
    Item {
        what: "`true` (a command that does nothing)",
        why: "the liveness ping and the round-trip time of the link; no data moves",
    },
    Item {
        what: "`getprop ro.serialno`, `getprop ro.build.fingerprint`, the phone's boot id (`/proc/sys/kernel/random/boot_id`)",
        why: "who the phone is: the card asks \"is this the phone you meant?\" and a later action checks it is still the same phone. The serial number is the hardware's own number, the fingerprint names the exact Android build and the boot id changes at each start: a listener on the link reads all three",
    },
    Item {
        what: "`settings get secure android_id`",
        why: "tells two phones with one serial apart and proves a known phone again. This computer keeps only a hash of it, but the Android ID itself crosses the link as it is: a listener on the link learns it, so this check tells look-alikes apart and is no proof against someone who listened before",
    },
    Item {
        what: "`getprop` of the model, manufacturer, device name, Android release and SDK level",
        why: "the card names the phone and the Android version the advice depends on",
    },
    Item {
        what: "`head -c <n> /dev/zero` (test bytes, nothing of the phone's; at most 4 MiB)",
        why: "the link measurement: whether the link is fast enough for the live view",
    },
    Item {
        what: "the companion's own package: `pm path`, `sha256sum` of its APK (the one file under `/data/app/` that `pm path` names for it), `dumpsys package` of it, `am get-current-user`",
        why: "the Companion tab and Messages find and check the companion before they start it; they say only whether it is installed and which build",
    },
    Item {
        what: "`am start-foreground-service` / `am start` of the companion's own components, with its start token or the name of one of its switches",
        why: "starts the companion on the phone; everything after is its sealed stream",
    },
    Item {
        what: "the stream `localabstract:axross-companion`",
        why: "the companion's sealed channel (its own key and pairing: the numbers on both screens); pairing is possible on any link",
    },
    Item {
        what: "`usb:` (adbd back to the cable)",
        why: "leaving the network mode must never wait for a question",
    },
];

/// Who said an answer: one window (an `App`) in the program - tests build
/// several in one process, and one window's list of transports must not
/// wipe another's answers - or 0 for a direct word (a test of a worker that
/// is about something else than the question).
type Owner = u64;

static OPEN: Mutex<Option<HashMap<(Owner, String), bool>>> = Mutex::new(None);
static NEXT_OWNER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn with<R>(f: impl FnOnce(&mut HashMap<(Owner, String), bool>) -> R) -> R {
    let mut g = OPEN.lock().unwrap_or_else(|e| e.into_inner()); // gui-ok: a short lock, nothing held across a call
    f(g.get_or_insert_with(HashMap::new))
}

/// A new owner of answers (one per window).
pub fn new_owner() -> Owner {
    NEXT_OWNER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// The window's answer for a transport: open once its question was
/// answered (or there was none to ask).
pub fn set_for(owner: Owner, serial: &str, open: bool) {
    with(|m| {
        let k = (owner, serial.to_owned());
        if m.len() < MAX_ENTRIES || m.contains_key(&k) {
            m.insert(k, open);
        } else {
            // (safe: a transport with no entry is closed if it is a
            // network one - but a phone that is never opened is not found
            // by looking at the screen: say it)
            log::warn!("the gate's table is full ({MAX_ENTRIES}): a new transport stays closed");
        }
    });
}

/// A direct word that `serial` is open (or closed): for what is about
/// something else than the question. Owner 0, never dropped by a window.
pub fn set(serial: &str, open: bool) {
    set_for(0, serial, open);
}

/// A window's transports that are gone are forgotten (its own answers
/// only).
pub fn retain_for(owner: Owner, listed: &std::collections::HashSet<&String>) {
    with(|m| m.retain(|(o, k), _| *o != owner || listed.contains(k)));
}

/// What a window said, forgotten when the window ends.
pub fn forget_owner(owner: Owner) {
    with(|m| m.retain(|(o, _), _| *o != owner));
}

/// Every answer forgotten (a test starting clean).
pub fn forget_all() {
    with(|m| m.clear());
}

/// What this program's own relay says about a transport (PROTOCOL.md
/// section 14). It outranks every window's word: the question of a relay
/// transport is not the user's to answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Relay {
    /// The listener's serial with no verified relay behind it: nothing may
    /// be sent, not even what is on [`ALLOWED`].
    Closed,
    /// Connected and being checked to be the phone: [`ALLOWED`] only.
    Verifying,
    /// Up and checked: everything.
    Sealed,
    /// The network transport that carries a sealed relay: [`ALLOWED`] only,
    /// whatever was answered for it before.
    Carrier,
}

static RELAYS: Mutex<Option<HashMap<String, Relay>>> = Mutex::new(None);

fn relays<R>(f: impl FnOnce(&mut HashMap<String, Relay>) -> R) -> R {
    let mut g = RELAYS.lock().unwrap_or_else(|e| e.into_inner()); // gui-ok: a short lock, nothing held across a call
    f(g.get_or_insert_with(HashMap::new))
}

/// The relay's word about `serial`; `None` takes it back (a carrier that
/// carries nothing any more). A listener's serial is never taken back:
/// it stays [`Relay::Closed`] while the program runs.
pub fn set_relay(serial: &str, state: Option<Relay>) {
    relays(|m| match state {
        Some(s) => {
            m.insert(serial.to_owned(), s);
        }
        None => {
            m.remove(serial);
        }
    });
}

/// What the relay said about `serial`, if anything.
pub fn relay(serial: &str) -> Option<Relay> {
    relays(|m| m.get(serial).copied())
}

/// Whether private data may go over ADB on this transport now: some owner
/// said it open. What nobody said anything about is closed when it looks
/// like a network transport, open when it looks like a cable or an emulator.
pub fn is_open(serial: &str) -> bool {
    if let Some(r) = relay(serial) {
        return r == Relay::Sealed;
    }
    with(|m| {
        let said: Vec<bool> = m
            .iter()
            .filter(|((_, k), _)| k == serial)
            .map(|(_, v)| *v)
            .collect();
        if said.is_empty() {
            !crate::wifi::is_wireless_serial(serial)
        } else {
            said.contains(&true)
        }
    })
}

/// What a refused service says.
pub const REFUSED: &str = "this connection has not been accepted for private data yet: open the phone's page and answer its question (or use a cable) - nothing was sent";

/// Ok when `service` may go to `serial` now.
pub fn check(serial: &str, service: &[u8]) -> Result<()> {
    if is_open(serial) || (classify(service).is_some() && relay(serial) != Some(Relay::Closed)) {
        Ok(())
    } else {
        Err(AdbError::Refused(REFUSED.into()))
    }
}

/// The index into [`ALLOWED`] of the item a service is, or None: the
/// service is not allowed before the answer.
pub fn classify(service: &[u8]) -> Option<usize> {
    match service {
        b"usb:" => return Some(8),
        b"localabstract:axross-companion" => return Some(7),
        _ => {}
    }
    if let Some(cmd) = service.strip_prefix(b"shell,v2,raw:") {
        return classify_command(cmd);
    }
    if let Some(cmd) = service.strip_prefix(b"exec:") {
        return classify_command(cmd);
    }
    if let Some(rest) = service.strip_prefix(b"shell:sh -c ") {
        // (an adbd without shell_v2: `sh -c '<cmd>'; echo <tag> $?`)
        let (words, tail) = words_of(rest)?;
        let [cmd] = words.as_slice() else { return None };
        let tail = std::str::from_utf8(tail).ok()?;
        let tag = tail.strip_prefix("; echo __BUDDY_RC_")?;
        let tag = tag.strip_suffix("__ $?")?;
        if tag.is_empty() || !tag.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        return classify_command(cmd);
    }
    None
}

/// Words of a command up to its first `;`/`&&` outside quotes (the rest is
/// returned): None for anything a plain shell would do more with than
/// split it into words.
fn words_of(s: &[u8]) -> Option<(Vec<Vec<u8>>, &[u8])> {
    let (segs, rest) = split(s, true)?;
    let mut it = segs.into_iter();
    let first = it.next()?;
    Some((first, rest))
}

/// Splits a command into segments (at `;` and `&&` outside quotes), each
/// into words. `stop_at_sep`: stop at the first separator and hand back the
/// rest from it. A character a shell would act on outside quotes (`|`, `$`,
/// a backtick, `(`, `<`, a lone `&`, a newline, ...) refuses the whole.
/// The words of each segment of a command.
type Segments = Vec<Vec<Vec<u8>>>;

fn split(s: &[u8], stop_at_sep: bool) -> Option<(Segments, &[u8])> {
    let mut segs: Segments = vec![Vec::new()];
    let mut word: Option<Vec<u8>> = None;
    let mut i = 0;
    let flush = |segs: &mut Segments, word: &mut Option<Vec<u8>>| {
        if let Some(w) = word.take() {
            segs.last_mut().unwrap().push(w);
        }
    };
    while i < s.len() {
        let c = s[i];
        match c {
            b'\'' => {
                let w = word.get_or_insert_with(Vec::new);
                i += 1;
                loop {
                    let d = *s.get(i)?;
                    i += 1;
                    if d == b'\'' {
                        break;
                    }
                    w.push(d);
                }
                continue;
            }
            b'\\' => {
                // (only `\'`, as the quoting makes it)
                if s.get(i + 1) == Some(&b'\'') {
                    word.get_or_insert_with(Vec::new).push(b'\'');
                    i += 2;
                    continue;
                }
                return None;
            }
            b' ' | b'\t' => flush(&mut segs, &mut word),
            b';' => {
                flush(&mut segs, &mut word);
                if stop_at_sep {
                    return Some((segs, &s[i..]));
                }
                segs.push(Vec::new());
            }
            b'&' => {
                if s.get(i + 1) != Some(&b'&') {
                    return None;
                }
                flush(&mut segs, &mut word);
                if stop_at_sep {
                    return Some((segs, &s[i..]));
                }
                segs.push(Vec::new());
                i += 1;
            }
            b'|' | b'$' | b'`' | b'(' | b')' | b'<' | b'\n' | b'\r' | b'{' | b'}' | b'*' | b'?'
            | b'[' | b'~' | b'#' | b'"' | 0 => return None,
            _ => word.get_or_insert_with(Vec::new).push(c),
        }
        i += 1;
    }
    flush(&mut segs, &mut word);
    Some((segs, &s[s.len()..]))
}

const PROPS: &[&str] = &[
    "ro.serialno",
    "ro.build.fingerprint",
    "ro.product.model",
    "ro.product.manufacturer",
    "ro.product.device",
    "ro.product.name",
    "ro.build.version.release",
    "ro.build.version.sdk",
];

/// The companion's packages (kept equal to buddy-companion's by a test
/// there).
pub const COMPANION_PACKAGES: &[&str] = &[
    "io.github.c0decave.axross.companion",
    "io.github.c0decave.axross.companion.debug",
];

/// The most the link test may ask for before the answer (it asks for a
/// quarter of a MiB).
pub const MAX_PROBE_BYTES: u32 = 4 * 1024 * 1024;

const COMPANION_CLASSES: &[&str] = &[
    "CompanionService",
    "ShellStartActivity",
    "ScreenCaptureActivity",
    "ClipboardReadActivity",
];

/// The one file `sha256sum` may read before the answer: the companion's own
/// APK where the package manager keeps it - `/data/app/<pkg>-<x>/base.apk`
/// or, since Android 11, `/data/app/~~<x>/<pkg>-<y>/base.apk`, with `<pkg>`
/// one of [`COMPANION_PACKAGES`] (what `pm path` says for it); never a
/// file of anyone else's, nor another app's `base.apk`.
fn is_apk_path(p: &str) -> bool {
    let plain = |c: &str| {
        !c.is_empty()
            && c != ".."
            && c.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-.=".contains(&b))
    };
    let Some(rest) = p.strip_prefix("/data/app/") else {
        return false;
    };
    let parts: Vec<&str> = rest.split('/').collect();
    let (random, dir, file) = match parts.as_slice() {
        [dir, file] => (None, *dir, *file),
        [random, dir, file] => (Some(*random), *dir, *file),
        _ => return false,
    };
    file == "base.apk"
        && random.is_none_or(|r| r.strip_prefix("~~").is_some_and(plain))
        && plain(dir)
        && COMPANION_PACKAGES.iter().any(|pkg| {
            dir.strip_prefix(pkg)
                .and_then(|r| r.strip_prefix('-'))
                .is_some_and(|x| !x.is_empty())
        })
}

fn companion_component(c: &str) -> bool {
    COMPANION_PACKAGES.iter().any(|p| {
        c.strip_prefix(p)
            .and_then(|r| r.strip_prefix("/io.github.c0decave.axross.companion."))
            .is_some_and(|class| COMPANION_CLASSES.contains(&class))
    })
}

/// One segment (the words of a simple command).
fn segment(w: &[&str]) -> Option<usize> {
    // (a dropped error stream)
    let w = match w.split_last() {
        Some((&"2>/dev/null", rest)) => rest,
        _ => w,
    };
    match w {
        ["true"] => Some(0),
        ["getprop", k] if matches!(*k, "ro.serialno" | "ro.build.fingerprint") => Some(1),
        ["cat", "/proc/sys/kernel/random/boot_id"] => Some(1),
        ["echo", m]
            if m.starts_with("BUDDY")
                && m.len() <= 80
                && m.bytes().all(|c| c.is_ascii_alphanumeric()) =>
        {
            Some(1)
        }
        ["settings", "get", "secure", "android_id"] => Some(2),
        ["getprop", k] if PROPS.contains(k) => Some(3),
        ["head", "-c", n, "/dev/zero"]
            if !n.is_empty()
                && n.len() <= 8
                && n.bytes().all(|c| c.is_ascii_digit())
                && n.parse::<u32>().is_ok_and(|n| n <= MAX_PROBE_BYTES) =>
        {
            Some(4)
        }
        ["pm", "path", p] if COMPANION_PACKAGES.contains(p) => Some(5),
        ["sha256sum", "--", p] if is_apk_path(p) => Some(5),
        ["dumpsys", "package", p] if COMPANION_PACKAGES.contains(p) => Some(5),
        ["am", "get-current-user"] => Some(5),
        ["am", "start-foreground-service" | "start", "-n", c] if companion_component(c) => Some(6),
        [
            "am",
            "start-foreground-service" | "start",
            "-n",
            c,
            "--es",
            k,
            v,
        ] if companion_component(c)
            && matches!(*k, "token" | "show_optin")
            && !v.is_empty()
            && v.len() <= 128
            && v.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c)) =>
        {
            Some(6)
        }
        _ => None,
    }
}

fn classify_command(cmd: &[u8]) -> Option<usize> {
    let (segs, _) = split(cmd, false)?;
    let mut found = None;
    for words in &segs {
        let ws: Vec<&str> = words
            .iter()
            .map(|w| std::str::from_utf8(w).ok())
            .collect::<Option<_>>()?;
        if ws.is_empty() {
            return None;
        }
        let item = segment(&ws)?;
        found.get_or_insert(item);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(c: &str) -> Vec<u8> {
        format!("shell,v2,raw:{c}").into_bytes()
    }

    #[test]
    fn the_card_s_own_reads_pass() {
        for c in [
            "true",
            "getprop 'ro.serialno'; echo 'BUDDY0123abcd'; getprop 'ro.build.fingerprint'; echo 'BUDDY0123abcd'; cat '/proc/sys/kernel/random/boot_id'",
            "settings 'get' 'secure' 'android_id'",
            "getprop 'ro.product.model'",
            "pm path 'io.github.c0decave.axross.companion'",
            "sha256sum '--' '/data/app/~~x/io.github.c0decave.axross.companion-y/base.apk'",
        ] {
            // (the `~` of a real path is quoted: inert)
            assert!(classify(&sh(c)).is_some(), "{c}");
        }
        assert!(classify(b"exec:head '-c' '262144' '/dev/zero'").is_some());
        assert!(classify(b"usb:").is_some());
        assert!(classify(b"localabstract:axross-companion").is_some());
    }

    #[test]
    fn only_the_companion_s_own_apk_may_be_summed() {
        for ok in [
            "/data/app/~~x_y-z==/io.github.c0decave.axross.companion-q9==/base.apk",
            "/data/app/io.github.c0decave.axross.companion-1/base.apk",
            "/data/app/io.github.c0decave.axross.companion.debug-2/base.apk",
        ] {
            assert!(is_apk_path(ok), "{ok}");
        }
        assert!(!is_apk_path(
            "/data/app/io.github.c0decave.axross.companion.debug/base.apk"
        ));
        assert!(classify(b"exec:head '-c' '4194304' '/dev/zero'").is_some());
        assert!(classify(b"exec:head '-c' '4194305' '/dev/zero'").is_none());
    }

    #[test]
    fn nothing_else_passes() {
        for s in [
            &b"sync:"[..],
            b"shell:",
            b"shell,v2,raw:",
            b"shell,v2,TERM=xterm,pty:",
            b"reboot:bootloader",
            b"tcpip:5555",
            b"localabstract:other",
            b"exec:cat '/sdcard/x'",
            b"shell,v2,raw:ls '/sdcard'",
            b"shell,v2,raw:dumpsys 'accessibility'",
            b"shell,v2,raw:dumpsys 'wifi'",
            b"shell,v2,raw:cmd 'role' 'get-role-holders' 'x'",
            b"shell,v2,raw:pm 'path' 'com.other.app'",
            b"shell,v2,raw:pm 'list' 'packages'",
            b"shell,v2,raw:true; ls '/sdcard'",
            b"shell,v2,raw:true && cat '/sdcard/x'",
            b"shell,v2,raw:true | cat",
            b"shell,v2,raw:true `ls`",
            b"shell,v2,raw:true $(ls)",
            b"shell,v2,raw:getprop 'ro.serialno' > /sdcard/x",
            b"shell,v2,raw:getprop 'persist.sys.x'",
            b"shell,v2,raw:head '-c' '9' '/dev/zero' 2>/dev/null; ls",
            b"shell,v2,raw:am 'start' '-n' 'com.other/com.other.Main'",
            b"shell,v2,raw:sha256sum '--' '/sdcard/secret'",
            b"shell,v2,raw:sha256sum '--' '/data/app/../../x/base.apk'",
            b"shell,v2,raw:sha256sum '--' '/sdcard/Download/base.apk'",
            b"shell,v2,raw:sha256sum '--' '/data/app/com.other.app-1/base.apk'",
            b"shell,v2,raw:sha256sum '--' '/data/app/io.github.c0decave.axross.companion/base.apk'",
            b"shell,v2,raw:sha256sum '--' '/data/app/io.github.c0decave.axross.companion-1/other.apk'",
            b"shell,v2,raw:sha256sum '--' '/data/app/io.github.c0decave.axross.companion-1/../x/base.apk'",
            b"shell,v2,raw:sha256sum '--' '/data/app/~~a/b/io.github.c0decave.axross.companion-1/base.apk'",
            b"shell,v2,raw:sha256sum '--' '/data/app/x/io.github.c0decave.axross.companion-1/base.apk'",
            b"shell,v2,raw:sha256sum '--' '/data/data/io.github.c0decave.axross.companion-1/base.apk'",
            b"shell,v2,raw:head '-c' '4194305' '/dev/zero'",
            b"shell,v2,raw:head '-c' '99999999' '/dev/zero'",
            b"shell:sh -c 'ls /sdcard'; echo __BUDDY_RC_00__ $?",
            b"shell:sh -c 'true'; ls /sdcard; echo __BUDDY_RC_00__ $?",
        ] {
            assert!(
                classify(s).is_none(),
                "{} must not pass",
                String::from_utf8_lossy(s)
            );
        }
    }

    #[test]
    fn an_old_adbd_s_wrapper_is_unwrapped() {
        let s = b"shell:sh -c 'getprop '\\''ro.serialno'\\'''; echo __BUDDY_RC_0a1b__ $?";
        assert!(classify(s).is_some());
    }

    #[test]
    fn the_relay_s_word_outranks_the_window_s() {
        // (a serial of its own: the tables are the process's)
        let a = "127.0.0.1:40999";
        set(a, true);
        for (state, open, allowed) in [
            (Relay::Closed, false, false),
            (Relay::Verifying, false, true),
            (Relay::Sealed, true, true),
            (Relay::Carrier, false, true),
        ] {
            set_relay(a, Some(state));
            assert_eq!(is_open(a), open, "{state:?}");
            assert_eq!(check(a, b"sync:").is_ok(), open, "{state:?}");
            assert_eq!(check(a, b"shell,v2,raw:true").is_ok(), allowed, "{state:?}");
        }
        set(a, false);
        set_relay(a, Some(Relay::Sealed));
        assert!(is_open(a), "a window's no does not shut a sealed relay");
        set_relay(a, None);
        assert!(!is_open(a));
    }

    #[test]
    fn check_asks_the_window_s_answer() {
        let a = "192.168.99.7:5555";
        assert!(check(a, b"sync:").is_err(), "nobody said: closed");
        assert!(check(a, b"shell,v2,raw:true").is_ok());
        set(a, true);
        assert!(check(a, b"sync:").is_ok());
        set(a, false);
        assert!(check(a, b"sync:").is_err());
        // (one window's list does not wipe another's answer)
        let (w1, w2) = (new_owner(), new_owner());
        set_for(w1, a, true);
        retain_for(w2, &Default::default());
        assert!(check(a, b"sync:").is_ok());
        retain_for(w1, &Default::default());
        set(a, false);
        assert!(check(a, b"sync:").is_err());
        forget_all();
        assert!(check("R58M12345", b"sync:").is_ok(), "a cable is open");
    }
}
