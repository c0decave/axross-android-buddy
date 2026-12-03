//! Messenger apps on the phone, driven from the computer (WhatsApp, Signal,
//! Telegram, Threema, Element, the SMS app): what the live view needs to
//! know about them - their packages and names, whether Enter sends, how a
//! file is shared into one (the share intent the shell starts), and how to
//! tell a protected (FLAG_SECURE) black picture and explain it. Pure
//! functions: nothing here touches the phone.
//!
//! Screen security is a privacy feature of these apps: the program only
//! says why the picture is black and how the user can turn it off in the
//! app - it never works around it.

/// A messenger the live view knows by name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Messenger {
    pub package: &'static str,
    pub name: &'static str,
    /// Enter sends (the app's own "Enter is send" for a hardware keyboard):
    /// the default the live view starts with; the user can change it (the
    /// choice is kept). Off for every app: WhatsApp's "Enter is send" and
    /// Telegram's "Send by Enter" are off by default too, and a new line
    /// is the harmless failure (buddy review "messages", MR-L4).
    pub enter_sends: bool,
    /// Why the picture can be black, and what the user can do in the app.
    pub secure_help: &'static str,
}

/// The known messengers (generic ones too).
pub const KNOWN: &[Messenger] = &[
    Messenger {
        package: "com.whatsapp",
        name: "WhatsApp",
        enter_sends: false,
        secure_help: "WhatsApp protects view-once media and locked chats: they stay black on the computer. There is no setting for it; open them on the phone.",
    },
    Messenger {
        package: "com.whatsapp.w4b",
        name: "WhatsApp Business",
        enter_sends: false,
        secure_help: "WhatsApp protects view-once media and locked chats: they stay black on the computer. There is no setting for it; open them on the phone.",
    },
    Messenger {
        package: "org.thoughtcrime.securesms",
        name: "Signal",
        enter_sends: false,
        secure_help: "Signal's \"Screen security\" is on: Signal shows black to every screen capture. To see it here, turn it off on the phone in Signal → Settings → Privacy → Screen security. (View-once media stay black whatever it is set to.)",
    },
    Messenger {
        package: "im.molly.app",
        name: "Molly",
        enter_sends: false,
        secure_help: "Molly's \"Screen security\" is on: Molly shows black to every screen capture. To see it here, turn it off on the phone in Molly → Settings → Privacy → Screen security. (View-once media stay black whatever it is set to.)",
    },
    Messenger {
        package: "org.telegram.messenger",
        name: "Telegram",
        enter_sends: false,
        secure_help: TELEGRAM_HELP,
    },
    Messenger {
        package: "org.telegram.messenger.web",
        name: "Telegram",
        enter_sends: false,
        secure_help: TELEGRAM_HELP,
    },
    Messenger {
        package: "ch.threema.app",
        name: "Threema",
        enter_sends: false,
        secure_help: "Threema's screenshot protection is on: it shows black to screen capture. It can be turned off on the phone in Threema → Settings → Privacy → Screenshots.",
    },
    Messenger {
        package: "ch.threema.app.work",
        name: "Threema Work",
        enter_sends: false,
        secure_help: "Threema's screenshot protection is on: it shows black to screen capture. It can be turned off on the phone in Threema → Settings → Privacy → Screenshots.",
    },
    Messenger {
        package: "ch.threema.app.libre",
        name: "Threema Libre",
        enter_sends: false,
        secure_help: "Threema's screenshot protection is on: it shows black to screen capture. It can be turned off on the phone in Threema → Settings → Privacy → Screenshots.",
    },
    Messenger {
        package: "im.vector.app",
        name: "Element",
        enter_sends: false,
        secure_help: "Element's \"Prevent screenshots\" is on: it shows black to screen capture. It can be turned off on the phone in Element → Settings → Security & Privacy → Prevent screenshots of the application.",
    },
    // (Element's current app; its menus are not checked yet: the general
    // notice is said - review "messages", MR-L5)
    Messenger {
        package: "io.element.android.x",
        name: "Element X",
        enter_sends: false,
        secure_help: "",
    },
    Messenger {
        package: "com.google.android.apps.messaging",
        name: "Messages",
        enter_sends: false,
        secure_help: "",
    },
    Messenger {
        package: "com.samsung.android.messaging",
        name: "Samsung Messages",
        enter_sends: false,
        secure_help: "",
    },
];

pub fn known(package: &str) -> Option<&'static Messenger> {
    KNOWN.iter().find(|m| m.package == package)
}

/// Why Telegram (and the forks built on its Android code, which keep its
/// menus) shows a protected screen: the three causes, with what the user
/// can do about each. Never a way around it.
const TELEGRAM_HELP: &str = "To see Telegram here: Settings → Privacy and Security → Passcode Lock → turn on \"Show App Content in Task Switcher\" (the switch is there only while a passcode is set).\n\
Telegram protects a screen for one of three reasons:\n\
• Passcode Lock with \"Show App Content in Task Switcher\" off makes every screen protected (above).\n\
• Channels and groups with \"Restrict saving content\", set by their admins - only they can change it.\n\
• Secret chats are always protected - open them on the phone.";

/// Telegram's own packages and the known forks of Telegram for Android
/// (same settings, same protected screens), with the name they go by.
/// Telegram X (another client, other menus) is not one of them.
const TELEGRAM_FAMILY: &[(&str, &str)] = &[
    ("org.telegram.messenger", "Telegram"),
    ("org.telegram.messenger.web", "Telegram"),
    ("org.telegram.messenger.beta", "Telegram Beta"),
    ("org.telegram.plus", "Plus Messenger"),
    ("tw.nekomimi.nekogram", "Nekogram"),
    ("nekox.messenger", "NekoX"),
    ("xyz.nextalone.nagram", "Nagram"),
    ("com.exteragram.messenger", "exteraGram"),
    ("org.forkgram.messenger", "Forkgram"),
    ("it.octogram.android", "OctoGram"),
    ("uz.unnarsx.cherrygram", "Cherrygram"),
];

/// Telegram or a fork of it: the name it goes by.
fn telegram(package: &str) -> Option<&'static str> {
    TELEGRAM_FAMILY
        .iter()
        .find(|(p, _)| *p == package)
        .map(|(_, name)| *name)
}

/// Why the picture is black (FLAG_SECURE), for the app in front: never a
/// way around it.
pub fn secure_notice(package: &str) -> String {
    if let Some(name) = telegram(package) {
        // (Telegram's own builds - Beta too - by their name; a fork says
        // so: 012-correctness Info 4)
        let help = if name.starts_with("Telegram") {
            TELEGRAM_HELP.replace("Telegram", name)
        } else {
            TELEGRAM_HELP.replace("Telegram", &format!("{name} (a Telegram fork)"))
        };
        return format!(
            "The picture is black: {name} protects this screen from capture (Android's FLAG_SECURE).\n{help}\nTaps and typing still work. The program never works around it."
        );
    }
    match known(package).filter(|m| !m.secure_help.is_empty()) {
        Some(m) => format!(
            "The picture is black: {} protects this screen from capture (Android's FLAG_SECURE). {} Taps and typing still work. The program never works around it.",
            m.name, m.secure_help
        ),
        None if !package.is_empty() => format!(
            "The picture is black: the app in front ({package}) protects this screen from capture (Android's FLAG_SECURE). Only the app can allow it, in its own settings if it has one. Taps and typing still work. The program never works around it."
        ),
        None => "The picture is black: the app in front protects its screen from capture (Android's FLAG_SECURE), or the screen is off. Taps and typing still work. The program never works around it.".into(),
    }
}

/// Whether a picture (RGBA, `w` x `h`) is black: the samples of the app's
/// own part dark - the status bar at the top and the navigation bar at
/// the bottom (about 4 % each) are left out: SystemUI's icons, the clock
/// and the gesture handle are not secure layers and stay in a protected
/// app's capture (012-correctness F11) - and at least 98 % of those dark
/// (a dark-mode chat list still has text). Sampled on a grid, cheap enough
/// for every frame.
pub fn is_black(rgba: &[u8], w: usize, h: usize) -> bool {
    if w == 0 || h == 0 || rgba.len() < w * h * 4 {
        return false;
    }
    let (top, bottom) = (h * 6 / 100, h - h * 6 / 100);
    let (sx, sy) = ((w / 32).max(1), ((bottom - top) / 48).max(1));
    let (mut all, mut lit) = (0usize, 0usize);
    let mut y = top + sy / 2;
    while y < bottom {
        let mut x = sx / 2;
        while x < w {
            let i = (y * w + x) * 4;
            all += 1;
            if rgba[i] > 12 || rgba[i + 1] > 12 || rgba[i + 2] > 12 {
                lit += 1;
            }
            x += sx;
        }
        y += sy;
    }
    all > 0 && lit * 50 <= all
}

/// The MIME type a file is shared as, by its extension (else a generic
/// one: the app decides what it takes).
pub fn mime_of(name: &str) -> &'static str {
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "heic" => "image/heic",
        "mp4" | "m4v" => "video/mp4",
        "3gp" => "video/3gpp",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "ogg" | "opus" => "audio/ogg",
        "wav" => "audio/wav",
        "pdf" => "application/pdf",
        "txt" => "text/plain",
        "zip" => "application/zip",
        "vcf" => "text/x-vcard",
        _ => "application/octet-stream",
    }
}

/// The folder shared files go to on the phone (Download: the media store
/// indexes it, so the shared app can read it through a content URI).
pub const SHARE_DIR: &str = "/sdcard/Download/axross-share";
/// A shared file is removed once it is this old (the app has copied it by
/// then) - at the next share and when the live view stops.
pub const SHARE_KEEP_SECS: u64 = 3600;

/// A name for a shared file on the phone: the PC name's safe characters,
/// a stamp in front (never two alike, never a path).
pub fn share_name(pc_name: &str, stamp: u64) -> String {
    let clean: String = pc_name
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .take(80)
        .collect();
    let clean = clean.trim_start_matches('.');
    let clean = if clean.is_empty() { "file" } else { clean };
    format!("{stamp}-{clean}")
}

/// `am start` arguments that share `uri` (a content URI of the media
/// store) with `package` of `user` (the one in front: the same user the
/// file was looked up for - review 4, N4-L4): ACTION_SEND with the MIME
/// type, the URI as EXTRA_STREAM and a read grant; the app's own share
/// screen opens (the user picks the chat there).
pub fn share_args(package: &str, mime: &str, uri: &str, user: u32) -> Vec<String> {
    let user = user.to_string();
    [
        "start",
        "--user",
        &user,
        "-a",
        "android.intent.action.SEND",
        "-t",
        mime,
        "--eu",
        "android.intent.extra.STREAM",
        uri,
        "--grant-read-uri-permission",
        "-p",
        package,
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect()
}

/// A content URI from `content query`'s answer (`Row: 0 _id=123`).
pub fn media_uri(query_out: &str) -> Option<String> {
    let id = query_out
        .lines()
        .find_map(|l| l.split("_id=").nth(1))?
        .split(|c: char| !c.is_ascii_digit())
        .next()?;
    (!id.is_empty()).then(|| format!("content://media/external/file/{id}"))
}

/// Whether a package name is one the shell may be given (letters, digits,
/// dots, underscores).
pub fn valid_package(p: &str) -> bool {
    !p.is_empty()
        && p.len() <= 200
        && p.bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'.' || c == b'_')
        && !p.starts_with('.')
}

/// What Enter does for the app in front: (`enter_sends` for it) Enter
/// sends and Shift+Enter is a new line, or the other way round.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnterIs {
    /// KEYCODE_ENTER: the app sends (its "Enter is send" on).
    Send,
    /// A line break typed into the field.
    NewLine,
}

pub fn enter(enter_sends: bool, shift: bool) -> EnterIs {
    if enter_sends != shift {
        EnterIs::Send
    } else {
        EnterIs::NewLine
    }
}

/// Typed text gathered for a moment and sent as one piece (no key repeat
/// becomes a repeated request, nothing dropped or doubled).
#[derive(Debug, Default)]
pub struct TextBatch {
    text: String,
    since: Option<std::time::Instant>,
}

/// How long typed text waits to be sent with what follows.
pub const BATCH: std::time::Duration = std::time::Duration::from_millis(60);

impl TextBatch {
    pub fn push(&mut self, t: &str) {
        if t.is_empty() {
            return;
        }
        if self.text.is_empty() {
            self.since = Some(std::time::Instant::now());
        }
        self.text.push_str(t);
    }

    /// The text due now (or at once with `now`), taken.
    pub fn take(&mut self, now: bool) -> Option<String> {
        let due = self.since.is_some_and(|s| s.elapsed() >= BATCH);
        if !self.text.is_empty() && (now || due) {
            self.since = None;
            Some(std::mem::take(&mut self.text))
        } else {
            None
        }
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn share_args_per_app() {
        for (pkg, file, mime) in [
            ("com.whatsapp", "Urlaub.JPG", "image/jpeg"),
            ("org.thoughtcrime.securesms", "clip.mp4", "video/mp4"),
            ("org.telegram.messenger", "Rechnung.pdf", "application/pdf"),
            ("ch.threema.app", "voice.ogg", "audio/ogg"),
            ("im.vector.app", "data.bin", "application/octet-stream"),
        ] {
            assert_eq!(mime_of(file), mime);
            let a = share_args(pkg, mime_of(file), "content://media/external/file/42", 10);
            assert_eq!(a[1..3], ["--user".to_owned(), "10".to_owned()]);
            let at = |k: &str| &a[a.iter().position(|x| x == k).unwrap() + 1];
            assert_eq!(at("-a"), "android.intent.action.SEND");
            assert_eq!(at("-t"), mime);
            assert_eq!(at("-p"), pkg);
            assert_eq!(at("--eu"), "android.intent.extra.STREAM");
            assert!(a.contains(&"--grant-read-uri-permission".to_owned()));
        }
    }

    #[test]
    fn media_uris_and_names() {
        assert_eq!(
            media_uri("Row: 0 _id=1234\n").as_deref(),
            Some("content://media/external/file/1234")
        );
        assert_eq!(media_uri("No result found.\n"), None);
        assert_eq!(share_name("../../etc/passwd", 7), "7-etcpasswd");
        assert_eq!(share_name("Foto 1 (2).jpg", 7), "7-Foto12.jpg");
        assert_eq!(share_name("...", 7), "7-file");
        assert!(valid_package("org.thoughtcrime.securesms"));
        assert!(!valid_package("com.x; rm -rf /"));
        assert!(!valid_package(""));
    }

    #[test]
    fn enter_per_app() {
        assert_eq!(enter(true, false), EnterIs::Send);
        assert_eq!(enter(true, true), EnterIs::NewLine);
        assert_eq!(enter(false, false), EnterIs::NewLine);
        assert_eq!(enter(false, true), EnterIs::Send);
        // (as the apps ship: "Enter is send" / "Send by Enter" off - MR-L4)
        for m in KNOWN {
            assert!(!m.enter_sends, "{}", m.package);
        }
        for p in [
            "im.molly.app",
            "io.element.android.x",
            "ch.threema.app.work",
        ] {
            assert!(known(p).is_some(), "{p}");
        }
        assert!(!secure_notice("org.thoughtcrime.securesms").contains("by default"));
    }

    #[test]
    fn black_frames() {
        let (w, h) = (64, 96);
        let black = [0u8, 0, 0, 255].repeat(w * h);
        assert!(is_black(&black, w, h));
        let mut dark_ui = black.clone();
        // a line of grey text in a dark-mode list
        for y in h / 2..h / 2 + 4 {
            for x in 0..w {
                let i = (y * w + x) * 4;
                dark_ui[i..i + 3].copy_from_slice(&[180, 180, 180]);
            }
        }
        assert!(!is_black(&dark_ui, w, h));
        assert!(!is_black(&[], 0, 0));
        // a protected app's capture keeps SystemUI's status bar (white
        // icons, the clock) and the gesture handle: still black
        // (012-correctness F11)
        let mut bars = black.clone();
        for y in (0..2).chain(h - 2..h) {
            for x in (0..w).step_by(3) {
                let i = (y * w + x) * 4;
                bars[i..i + 3].copy_from_slice(&[255, 255, 255]);
            }
        }
        assert!(is_black(&bars, w, h));
    }

    #[test]
    fn the_secure_notice_says_who_and_how() {
        let n = secure_notice("org.thoughtcrime.securesms");
        assert!(n.contains("Signal") && n.contains("Screen security"), "{n}");
        assert!(n.contains("never works around"), "{n}");
        let g = secure_notice("com.example.bank");
        assert!(g.contains("com.example.bank"), "{g}");
    }

    #[test]
    fn the_secure_notice_names_telegrams_three_causes() {
        for (pkg, name) in [
            ("org.telegram.messenger", "Telegram"),
            ("org.telegram.messenger.web", "Telegram"),
            ("org.telegram.plus", "Plus Messenger"),
            ("tw.nekomimi.nekogram", "Nekogram"),
        ] {
            let n = secure_notice(pkg);
            assert!(n.contains(&format!("{name} protects this screen")), "{n}");
            // the action first, its exact path (only while a passcode is set)
            assert!(
                n.contains("Settings → Privacy and Security → Passcode Lock → turn on \"Show App Content in Task Switcher\""),
                "{n}"
            );
            assert!(n.contains("only while a passcode is set"), "{n}");
            // the three causes as a list
            assert!(n.contains("• Passcode Lock"), "{n}");
            assert!(
                n.contains(
                    "• Channels and groups with \"Restrict saving content\", set by their admins"
                ),
                "{n}"
            );
            assert!(n.contains("• Secret chats are always protected"), "{n}");
            assert!(
                n.contains("FLAG_SECURE") && n.contains("never works around"),
                "{n}"
            );
            // the old, wrong menu entry is gone
            assert!(!n.contains("Allow Screen Capture"), "{n}");
        }
        assert!(secure_notice("tw.nekomimi.nekogram").contains("(a Telegram fork)"));
        assert!(!secure_notice("org.telegram.messenger").contains("fork"));
        // Telegram's own beta is Telegram, not a fork (012-correctness Info 4)
        let b = secure_notice("org.telegram.messenger.beta");
        assert!(
            b.contains("Telegram Beta protects") && !b.contains("fork"),
            "{b}"
        );
        // other apps stay generic: no Telegram causes
        for pkg in [
            "com.example.bank",
            "org.thoughtcrime.securesms",
            "org.thunderdog.challegram",
            "",
        ] {
            let n = secure_notice(pkg);
            assert!(
                !n.contains("Passcode Lock") && !n.contains("Restrict saving content"),
                "{n}"
            );
            assert!(n.contains("never works around"), "{n}");
        }
    }

    #[test]
    fn typed_text_is_batched_whole() {
        let mut b = TextBatch::default();
        assert_eq!(b.take(true), None);
        b.push("Grü");
        b.push("ße 😀");
        assert_eq!(b.take(false), None, "too soon");
        assert_eq!(b.take(true).as_deref(), Some("Grüße 😀"));
        assert!(b.is_empty());
        b.push("x");
        std::thread::sleep(BATCH + std::time::Duration::from_millis(10));
        assert_eq!(b.take(false).as_deref(), Some("x"));
    }
}
