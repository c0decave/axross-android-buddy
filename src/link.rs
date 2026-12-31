//! The live view's worker: one supervisor per phone (axross review M1:H4:
//! one reconnect loop, never several). It connects to the companion (APK
//! pinned, a token from the shell, the mutual proof), asks for the
//! screen-capture consent, starts a JPEG stream on a session of its own,
//! decodes pictures on a thread of its own, and routes input: taps,
//! swipes and text through the companion when its "control" switch and
//! accessibility service are on; keys always through ADB. Without the
//! companion (not installed, not trusted, too old) it mirrors slowly with
//! `screencap` and taps with `adb shell input`. When the phone's user said
//! no - a switch off, the capture not allowed - it stops and says so
//! (buddy review 1, M2): mirroring over ADB then is the user's explicit
//! choice ("Mirror with ADB screenshots"), never a silent fallback; so is
//! the ADB fast mode (crate::fastmode: a helper with shell rights). The
//! pictures go through crate::media: decoded on a thread of their own, the
//! newest handed to the window through a slot of one (SPEC section 9) - a
//! slow window shows fewer pictures, never older.

use std::fs::File;
use std::io::BufWriter;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use buddy_adb::{Cancel, Ctl};
use buddy_companion::remote::{self, StreamParams};
use buddy_companion::setup::{self, SetupError, Trust};
use buddy_companion::{Error as CError, Session, Token};
use buddy_device::{Cmd, Device, SHORT, info};
use buddy_media::avi::MjpegWriter;
use crossbeam_channel::{Receiver, Sender, bounded};

use crate::jobs::{DeviceKey, Event, Jobs};

use crate::media::Media;
pub use crate::media::ViewFrame;

/// The companion's wake lock (it lasts 10 minutes) is renewed this often.
pub const AWAKE_RENEW: Duration = Duration::from_secs(4 * 60);

/// Black this long: the notice that the app protects its screen.
pub const SECURE_AFTER: Duration = Duration::from_millis(1500);

/// One piece of text for `adb shell input`: what each can type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextRun {
    /// Printable ASCII and spaces (`input text`).
    Ascii(String),
    /// A line break (Enter).
    NewLine,
    /// Anything else (the clipboard and paste).
    Other(String),
}

/// Text cut into what `adb shell input` can type and what it can't.
pub fn text_runs(t: &str) -> Vec<TextRun> {
    let mut out: Vec<TextRun> = Vec::new();
    for c in t.chars() {
        if c == '\n' {
            out.push(TextRun::NewLine);
            continue;
        }
        let ascii = c.is_ascii_graphic() || c == ' ';
        match (out.last_mut(), ascii) {
            (Some(TextRun::Ascii(s)), true) | (Some(TextRun::Other(s)), false) => s.push(c),
            (_, true) => out.push(TextRun::Ascii(c.to_string())),
            (_, false) => out.push(TextRun::Other(c.to_string())),
        }
    }
    out
}

/// Plain ASCII as the arguments of `input text` calls that type exactly it
/// (review 7, N7-L1). Android's `input text` turns `%s` into a space and
/// unescapes nothing else (a backslash would be typed): a space goes as
/// `%s`, a `%` as it is - and where a typed `%` is followed by a typed `s`
/// the text is cut between them, so no call holds that `%s`.
pub fn input_text_args(a: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut prev_pct = false;
    for c in a.chars() {
        if c == 's' && prev_pct {
            out.push(String::new());
        }
        let cur = out.last_mut().expect("one");
        if c == ' ' {
            cur.push_str("%s");
        } else {
            cur.push(c);
        }
        prev_pct = c == '%';
    }
    out.retain(|x| !x.is_empty());
    out
}

/// A file into the media store's Download and shared with `package`.
// gui-worker: the link's worker and its share job
fn share_one(
    dev: &Device,
    f: &std::path::Path,
    package: &str,
    cancel: &Cancel,
) -> Result<(), String> {
    let pc_name = f
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let meta = std::fs::metadata(f).map_err(|e| format!("{}: {e}", f.display()))?;
    if !meta.is_file() {
        return Err("only files can be shared".into());
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let name = crate::messenger::share_name(&pc_name, stamp);
    // the user in front: the media store is asked and the share sent for
    // that same one (review 4, N4-L4)
    let user = buddy_device::packages::current_user(dev).map_err(|e| e.to_string())?;
    let dir = crate::messenger::SHARE_DIR;
    let target = format!("{dir}/{name}");
    let ctl = Ctl::stall(Duration::from_secs(30)).with_cancel(cancel);
    dev.run_ok(&Cmd::new("mkdir").lit("-p").lit(dir), &Ctl::timeout(SHORT))
        .map_err(|e| e.to_string())?;
    let mut file = std::fs::File::open(f).map_err(|e| format!("{}: {e}", f.display()))?;
    let mut s = buddy_adb::sync::Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)
        .map_err(|e| e.to_string())?;
    s.send(
        target.as_bytes(),
        0o644,
        buddy_adb::sync::now_mtime(),
        &mut file,
        &mut |_| {},
    )
    .map_err(|e| e.to_string())?;
    s.quit();
    // its content URI from the media store (indexed when written; else a
    // scan is asked for, and asked again for a moment)
    let mut uri = None;
    for i in 0..12 {
        if cancel.is_cancelled() {
            return Err("stopped".into());
        }
        let out = dev
            .run_ok(
                &Cmd::new("content")
                    .lit("query")
                    .lit("--user")
                    .arg(&user.to_string())
                    .map_err(|e| e.to_string())?
                    .lit("--uri")
                    .lit("content://media/external/file")
                    .lit("--projection")
                    .lit("_id")
                    .lit("--where")
                    .arg(&format!(
                        "_data='/storage/emulated/0/Download/axross-share/{name}'"
                    ))
                    .map_err(|e| e.to_string())?,
                &Ctl::timeout(SHORT),
            )
            .map(|o| o.stdout_text())
            .unwrap_or_default();
        uri = crate::messenger::media_uri(&out);
        if uri.is_some() {
            break;
        }
        if i == 0 {
            let _ = dev.run(
                &Cmd::new("am")
                    .lit("broadcast")
                    .lit("-a")
                    .lit("android.intent.action.MEDIA_SCANNER_SCAN_FILE")
                    .lit("-d")
                    .arg(&format!("file://{target}"))
                    .map_err(|e| e.to_string())?,
                &Ctl::timeout(SHORT),
            );
        }
        thread::sleep(Duration::from_millis(250));
    }
    let uri = uri.ok_or("the phone's media store did not take the file in time: try again")?;
    let mime = crate::messenger::mime_of(&pc_name);
    let mut c = Cmd::new("am");
    for a in crate::messenger::share_args(package, mime, &uri, user) {
        c = c.arg(&a).map_err(|e| e.to_string())?;
    }
    dev.run_ok(&c, &Ctl::timeout(SHORT))
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Shared files the apps have had long enough (or all of them) removed
/// from the phone's share folder.
// gui-worker: the link's worker and its share job
fn clean_shares(dev: &Device, all: bool) {
    let dir = crate::messenger::SHARE_DIR.as_bytes();
    let Ok(list) = buddy_device::files::list(dev, dir, &Ctl::timeout(SHORT)) else {
        return;
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let old: Vec<Vec<u8>> = list
        .iter()
        .filter(|e| !e.is_dir())
        .filter(|e| all || now - e.stat.mtime > crate::messenger::SHARE_KEEP_SECS as i64)
        .map(|e| {
            let mut p = dir.to_vec();
            p.push(b'/');
            p.extend_from_slice(&e.name);
            p
        })
        .collect();
    if old.is_empty() {
        return;
    }
    let head = Cmd::new("rm").lit("-f").lit("--");
    if let Ok(cmds) = dev.with_paths(&head, &old) {
        for c in cmds {
            let _ = dev.run(&c, &Ctl::timeout(SHORT));
        }
    }
}

/// A new file `<stem>-<n>.<ext>` in `dir` (never over one there).
// gui-worker: the link's worker and its share job
fn new_file(dir: &std::path::Path, stem: &str, ext: &str) -> std::io::Result<PathBuf> {
    for n in 0..1000 {
        let p = dir.join(if n == 0 {
            format!("{stem}.{ext}")
        } else {
            format!("{stem}-{n}.{ext}")
        });
        if !p.exists() {
            return Ok(p);
        }
    }
    Err(std::io::Error::other("no free name"))
}

/// Keys go through ADB only on the phone's control switch read this
/// recently (review 3, N3-M1).
pub const SWITCH_FRESH: Duration = Duration::from_secs(1);

/// Input that waited this long here for its turn (behind a slow call) is
/// dropped (chaos BUG-15); on the way, the companion refuses it past
/// `session::INPUT_EXPIRY`. (A second: an `adb shell input` of the slow
/// mirror takes about half of one.)
pub const INPUT_QUEUE_EXPIRY: Duration = Duration::from_secs(1);

/// A piece of typing may wait this long here (the user's report after
/// 0.2.1: on a slow phone typing stopped again and again - its pieces
/// waited past [`INPUT_QUEUE_EXPIRY`] behind each other and were dropped,
/// and the run held). Only where it can't land anywhere else than where
/// the typing began: the companion checks it against the run's field right
/// before it is typed, or the app in front - looked at just now - is the
/// one the run began in ([`Supervisor::typing_may_wait`]). Taps, swipes and
/// the other keys keep [`INPUT_QUEUE_EXPIRY`] (chaos BUG-15).
pub const TYPING_QUEUE_EXPIRY: Duration = Duration::from_secs(5);

/// Typing that waited longer than this is said to be behind (the view
/// shows how far - every key still goes, in order).
pub const TYPING_BEHIND: Duration = Duration::from_millis(700);

/// The most text one piece carries when queued pieces are joined
/// ([`coalesce_text`]): well under what one message to the phone takes.
pub const TEXT_PIECE_MAX: usize = 1024;

/// The fast mode's and the views' heartbeat (review 020-robustness M1): a
/// helper silent this long is asked (PING), ...
pub const HELPER_PING_AFTER: Duration = Duration::from_secs(2);
/// ... and silent this long its session ends and is made again (the
/// picture is called stale from [`STALE_AFTER`] on).
pub const HELPER_GIVE_UP: Duration = Duration::from_secs(15);

/// The fast mode's and the views' stale point: the helper answers a PING
/// at once, so silence this long - the PING of HELPER_PING_AFTER
/// unanswered for 1.5 s - is a stale picture (confirmation review M3: 7 s
/// left a frozen picture "Streaming" while taps were made).
pub const HELPER_STALE_AFTER: Duration = Duration::from_millis(3500);

/// Read silence on the screen session after which the picture counts as
/// stale: the heartbeat's ping went and was not answered at once.
pub const STALE_AFTER: Duration =
    Duration::from_millis(buddy_companion::session::PING_AFTER.as_millis() as u64 + 2000);

/// The way the picture comes, as the link says it (the window shows it with
/// the live numbers): the fastest one available is taken by itself, in this
/// order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    /// The companion's MediaProjection stream, H.264 (OpenH264 here).
    CompanionH264,
    /// The companion's stream as JPEG.
    CompanionJpeg,
    /// The ADB fast mode's helper (H.264, shell rights; the user allowed it
    /// for this phone).
    FastH264,
    /// `screencap` over ADB: the last resort, and the only slow way.
    Screenshots,
}

/// What the user can do about a slower way than the best one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fix {
    /// The companion app is not on the phone.
    InstallCompanion,
    /// The companion is older than the live picture needs.
    UpdateCompanion,
    /// The companion is not a release this program knows.
    TrustCompanion,
}

/// The way in use, why it is not a faster one, and what can be done.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModeInfo {
    pub way: Way,
    /// One line: why a faster way is not in use ("" when it is the best).
    pub why: String,
    pub fix: Option<Fix>,
    /// The fast mode over ADB could be started from here (its notice asks
    /// first; allowed once, it is used by itself next time).
    pub can_fast: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkState {
    Starting,
    WaitingConsent,
    Streaming,
    Mirroring,
    Reconnecting,
    /// The phone's user said no (a switch off, the capture not allowed):
    /// nothing is shown or sent until the user asks again or chooses ADB.
    Declined,
    Stopped,
    Failed,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LinkInfo {
    pub revision: u64,
    pub release: Option<String>,
    pub screen: bool,
    pub control: bool,
    pub clipboard: bool,
    pub accessibility: bool,
    pub companion: bool,
    // revision 4 (messenger apps): the switches, and what the companion has
    pub clipboard_read: bool,
    pub share: bool,
    pub notifications: bool,
    /// input.focus: typing is checked against the focused field.
    pub focus: bool,
    pub clipboard_get: bool,
    pub foreground: bool,
    pub mirror: bool,
    /// Review 4: Enter in the bound field, clearing the clipboard, keeping
    /// the screen on (and its switch).
    pub enter: bool,
    pub clipboard_clear: bool,
    pub keep_awake_cap: bool,
    pub keep_awake: bool,
    /// Revision 5: the chat copy's switch (the Messages tab's RCS chats).
    pub chat_copy: bool,
    /// Review 5: input.check - an editing key is checked against the
    /// typing run's field before it goes.
    pub check: bool,
    /// Review 6: input.key - the companion makes an editing key's edit in
    /// the run's field itself, after its check, in one call.
    pub key: bool,
    /// optins.show: the companion opens its screen at a switch for the
    /// phone's user to tap ([`Cmd2::ShowSwitch`]); older ones can't.
    pub show_optin: bool,
    /// Touch goes as a stream (down, moves, up) - the fast mode's helper,
    /// or the companion's input.touch (where it offers it): the window sends
    /// [`Cmd2::Touch`] instead of finished gestures.
    pub touch: bool,
    /// The ADB fast mode runs (shell rights; the companion's switches do
    /// not apply).
    pub fast: bool,
    /// The fast mode's helper can make HID devices (/dev/uhid): the
    /// keyboard and the gamepad as real ones ([`Cmd2::Hid`]).
    pub hid: bool,
}

#[derive(Clone, Debug)]
pub enum LinkEvent {
    State(LinkState, String),
    /// The way the picture comes now ([`ModeInfo`]).
    Mode(ModeInfo),
    Info(LinkInfo),
    Done(String, Result<String, String>),
    Recording(Option<String>),
    PhoneRecording(bool),
    /// Whether taps, keys and typing go through ADB by the user's choice.
    AdbControl(bool),
    /// The installed companion is not a release: its SHA-256 (the user may
    /// accept it for this phone and run).
    Untrusted(String),
    // --- messenger apps ---
    /// The known messengers installed on the phone (packages).
    Messengers(Vec<String>),
    /// The app in front (as the focused field or window.foreground said).
    Foreground(String),
    /// The picture is black because the app in front protects it: why and
    /// what the user can do (None: not any more).
    Secure(Option<String>),
    /// The phone's clipboard text, for the computer's clipboard (never
    /// logged or kept).
    PhoneClipboard(String),
    /// The mirrored notifications now (memory only).
    Notes(Vec<buddy_companion::remote::Note>),
    /// The companion is missing or older than needed (why), or (None) it
    /// is the one needed: the view offers to install it.
    Companion(Option<String>),
    /// Something was refused because this switch is off on the phone (a
    /// name of `setup::SWITCHES`): the view offers to open it there. What
    /// was refused is not done later - the user repeats it.
    SwitchOff(&'static str),
    /// The fast mode's HID keyboard and gamepad are open on the phone.
    Hid {
        keyboard: bool,
        gamepad: bool,
    },
    /// Typing's state, said when it changes: how far behind the typed
    /// pieces go (ms; 0: in time), and whether the run is held (nothing
    /// more is typed until the user clicks into the view).
    Typing {
        behind_ms: u32,
        held: bool,
    },
}

/// The keyboard and the gamepad as real HID devices (the fast mode only).
#[derive(Clone, Debug, PartialEq)]
pub enum HidCmd {
    /// The keyboard opened or closed on the phone.
    Keyboard(bool),
    /// The keyboard's report (crate::hid::Keyboard): never dropped as
    /// late - a key let go must reach the phone.
    Report([u8; crate::hid::KEYBOARD_REPORT]),
    /// This computer's gamepad as the phone's, on or off.
    Gamepad(bool),
}

/// Points are fractions (0..1) of the picture; the worker maps them to
/// the display's pixels.
#[derive(Clone, Debug, PartialEq)]
pub enum Cmd2 {
    Tap(f32, f32),
    LongPress(f32, f32, u64),
    Swipe(Vec<(f32, f32)>, u64),
    Key(u32),
    /// One editing key `n` times: held-down repeats coalesced into one
    /// checked command (review 6, N6-L1). Made by the link, not the view.
    Keys(u32, u32),
    Global(&'static str),
    Text(String),
    Paste(String),
    ClipboardSet(String),
    /// Into a new file `<stem>[-n].avi` in the folder.
    StartRecording(PathBuf, String),
    StopRecording,
    PhoneRecording(bool, PathBuf),
    OpenAccessibility,
    /// The user's explicit choice: taps, keys and typing through
    /// `adb shell input` though the companion's control is off (review 2,
    /// N-M1). Off again with false.
    AdbControl(bool),
    // --- messenger apps ---
    /// Enter (or Shift+Enter): send or a new line, as the app in front
    /// takes it (EnterMap).
    Enter {
        shift: bool,
    },
    /// Whether Enter sends, per app (the user's choices).
    EnterMap(std::collections::BTreeMap<String, bool>),
    /// Files shared into an app (ACTION_SEND, the app's share screen).
    Share(Vec<PathBuf>, String),
    /// The phone's clipboard to the computer (an image into the folder).
    ClipboardGet(PathBuf),
    /// The notification mirror on or off (off by default; memory only).
    Mirror(bool),
    /// The view's "Keep the screen on" box, ticked or not (at once, also
    /// mid-view: review 5, N5-L2).
    KeepAwake(bool),
    NoteOpen(String),
    NoteReply(String, String),
    /// An app started from the launcher row.
    Launch(String),
    /// The companion's screen opened on the phone at this switch, marked,
    /// for the phone's user to tap (it changes nothing itself).
    ShowSwitch(&'static str),
    /// A touch as it happens (when [`LinkInfo::touch`]): down, moves, up.
    Touch(TouchPhase, f32, f32),
    /// The keyboard or gamepad as HID devices (when [`LinkInfo::hid`]).
    Hid(HidCmd),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchPhase {
    Down,
    Move,
    Up,
    Cancel,
}

impl Cmd2 {
    /// What it is called when it steers the phone (input), else None.
    /// Whether this chooses a field or a screen on the phone - a typing
    /// run ends with it (and a held Enter is let go). Editing keys, the
    /// volume and power keys don't (review 5, N5-M1).
    pub fn ends_run(&self) -> bool {
        match self {
            Cmd2::Tap(..)
            | Cmd2::LongPress(..)
            | Cmd2::Swipe(..)
            | Cmd2::Touch(TouchPhase::Down, ..)
            | Cmd2::Global(_)
            | Cmd2::Launch(_)
            | Cmd2::NoteOpen(_)
            // (a switch shown or the accessibility settings opened bring
            // another screen up: typing after them begins anew - review
            // 0.2.2 release, L-4)
            | Cmd2::ShowSwitch(_)
            | Cmd2::OpenAccessibility => true,
            Cmd2::Key(code) => !editing_key(*code) && !matches!(code, 24 | 25 | 26 | 164),
            Cmd2::Keys(code, _) => !editing_key(*code),
            _ => false,
        }
    }

    /// Part of a typed message: text, a paste, its Enter, an editing key.
    pub fn is_typing(&self) -> bool {
        match self {
            Cmd2::Text(_) | Cmd2::Paste(_) | Cmd2::Enter { .. } => true,
            Cmd2::Key(code) | Cmd2::Keys(code, _) => editing_key(*code),
            _ => false,
        }
    }

    pub fn input_name(&self) -> Option<&'static str> {
        Some(match self {
            Cmd2::Tap(..) => "Tap",
            Cmd2::LongPress(..) => "Long press",
            Cmd2::Swipe(..) => "Swipe",
            Cmd2::Touch(..) => "Touch",
            Cmd2::Key(_) | Cmd2::Keys(..) => "Key",
            Cmd2::Global(a) => a,
            Cmd2::Text(_) => "Typing",
            Cmd2::Paste(_) => "Paste",
            Cmd2::Enter { .. } => "Enter",
            Cmd2::NoteReply(..) => "Reply",
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkOptions {
    pub use_companion: bool,
    pub trust: Trust,
    pub params: StreamParams,
    /// The screenshot mirror: each of its two lanes' least time between
    /// screenshots.
    pub mirror_every: Duration,
    /// How long the user has to allow the capture on the phone.
    pub consent_wait: Duration,
    /// The phone's screen stays on while the view runs (restored after).
    pub keep_awake: bool,
    /// The ADB fast mode (the user's explicit choice: a helper with shell
    /// rights, the companion's switches do not apply).
    pub fast: bool,
    /// H.264 from the companion when a decoder is loaded (the user's
    /// OpenH264 switch); JPEG otherwise.
    pub h264: bool,
    /// The user allowed the fast mode for this phone (remembered): where
    /// the companion cannot stream, it starts by itself - never where the
    /// phone's user said no to the companion.
    pub fast_ok: bool,
}

impl Default for LinkOptions {
    fn default() -> Self {
        LinkOptions {
            use_companion: true,
            trust: Trust::default(),
            params: StreamParams::default(),
            mirror_every: Duration::from_millis(150),
            consent_wait: Duration::from_secs(90),
            keep_awake: false,
            fast: false,
            h264: true,
            fast_ok: false,
        }
    }
}

/// The GUI's side of a link.
pub struct LinkHandle {
    /// Its events carry this ([`crate::jobs::worker_id`]).
    pub id: u64,
    /// Each command with when it was given (input that waited too long is
    /// dropped, never done late: chaos BUG-15).
    pub cmds: Sender<(Instant, Cmd2)>,
    /// The pictures (the newest), the stream's numbers.
    pub media: Media,
    /// Wakes the window when a picture is ready (once a frame).
    pub repaint: buddy_rt::Repaint,
    pub cancel: Cancel,
}

impl LinkHandle {
    pub fn send(&self, c: Cmd2) -> bool {
        self.cmds.try_send((Instant::now(), c)).is_ok()
    }

    /// A command made at `at` (its wait counts from then), or - the queue
    /// full - the command back, for the caller to keep and send later in
    /// its order: input is never dropped on the way here.
    pub fn try_send_at(&self, at: Instant, c: Cmd2) -> Result<(), Cmd2> {
        self.cmds.try_send((at, c)).map_err(|e| e.into_inner().1)
    }

    pub fn stop(&self) {
        self.cancel.cancel();
    }
}

impl Drop for LinkHandle {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

pub fn start(jobs: &Jobs, key: DeviceKey, dev: Device, opts: LinkOptions) -> LinkHandle {
    let (cmd_tx, cmd_rx) = bounded(256);
    let cancel = Cancel::new();
    // (a picture wakes the window - once a frame, however many come)
    let j = jobs.clone();
    let repaint = buddy_rt::Repaint::new(move || j.repaint_once());
    let media = Media::new(Some(repaint.clone()));
    let m2 = media.clone();
    let c2 = cancel.clone();
    let id = crate::jobs::worker_id();
    jobs.spawn("link", move |jobs| {
        let mut sup = Supervisor {
            id,
            jobs: jobs.clone(),
            key,
            dev,
            opts,
            cancel: c2,
            cmds: cmd_rx,
            media: m2,
            fast: None,
            touch_down: false,
            touch_from: None,
            timed: Vec::new(),
            control: None,
            info: LinkInfo::default(),
            display: None,
            phone_rec: None,
            adb_input: false,
            adb_chosen: false,
            backoff: crate::backoff::Backoff::new(),
            switches_at: None,
            ping_seen: None,
            enter_map: std::collections::BTreeMap::new(),
            foreground: String::new(),
            secure_said: false,
            secure_app: String::new(),
            secure_checked: None,
            mirror_on: false,
            notes: Vec::new(),
            awake_at: None,
            run_field: None,
            run_broken: false,
            front_unknown: false,
            adb_looks: std::collections::VecDeque::new(),
            touch_verdict: None,
            run_password: String::new(),
            run_app: None,
            typing_last: None,
            typing_said: (0, false),
            enter_told: std::collections::BTreeSet::new(),
            inst: None,
            stale: false,
            no_session: None,
            fast_why: None,
            fast_streamed_at: None,
            own_checked: None,
            front_watch: None,
            held: Vec::new(),
            held_since: None,
            h264_off: None,
            hid_open: (false, false),
            want_pad: false,
            pad_stop: None,
        };
        sup.run();
        sup.emit(LinkEvent::State(LinkState::Stopped, String::new()));
    });
    LinkHandle {
        id,
        cmds: cmd_tx,
        media,
        repaint,
        cancel,
    }
}

struct PhoneRec {
    cancel: Cancel,
    done: Receiver<()>,
    path: Vec<u8>,
    into: PathBuf,
}

/// Said when the app did not send on Enter (CM-M1).
fn not_sent_on_enter(name: &str) -> String {
    format!(
        "{name} did not send on Enter: press its send button on the phone's picture (or turn on its own \"Enter is send\" / \"Send by Enter\")"
    )
}

/// A secret's bytes overwritten, then the string emptied (a password
/// field's text is not left in freed memory: 012-privacy I5; std only).
fn wipe(s: &mut String) {
    let mut v = std::mem::take(s).into_bytes();
    for b in v.iter_mut() {
        // (volatile: the writes are not optimised away)
        // SAFETY: a valid, aligned, exclusively borrowed byte
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    drop(v);
}

/// Input refused on the companion's own screen (012-security L4).
pub const OWN_SCREEN: &str = "the companion's own screen is in front: its switches are turned on by the phone's user on the phone itself, never from this computer - not sent";
/// The window in front could not be read (a look that timed out, and none
/// recent): input is not done - the companion's own screen could be in
/// front (review 0.2.2 release, L-2: never fail open).
pub const FRONT_UNKNOWN: &str = "the window in front could not be read just now (the companion's own screen is never typed or tapped into): not sent";

struct Supervisor {
    id: u64,
    jobs: Jobs,
    key: DeviceKey,
    dev: Device,
    opts: LinkOptions,
    cancel: Cancel,
    cmds: Receiver<(Instant, Cmd2)>,
    media: Media,
    /// The ADB fast mode's helper, while it runs.
    fast: Option<crate::fastmode::FastSession>,
    /// A touch stream is down (its moves and its up may follow).
    touch_down: bool,
    /// Where a touch went down (the ADB path makes a tap or a swipe of it).
    touch_from: Option<(f32, f32, Instant)>,
    /// Fast mode: control messages due later (a long press's release, a
    /// swipe's moves).
    timed: Vec<(Instant, crate::fastmode::wire::Control)>,
    control: Option<Session>,
    info: LinkInfo,
    /// The display's size in pixels, in the orientation it was read.
    display: Option<(u32, u32)>,
    phone_rec: Option<PhoneRec>,
    /// Taps and typing may go through `adb shell input`: only without the
    /// companion (absent, untrusted, too old, or ADB chosen by the user),
    /// never because the phone's user switched control off.
    adb_input: bool,
    /// The user chose "control over ADB" (review 2, N-M1).
    adb_chosen: bool,
    backoff: crate::backoff::Backoff,
    /// When the phone's switches were last read (keys need a fresh read).
    switches_at: Option<Instant>,
    /// The heartbeat's last answer, once applied.
    ping_seen: Option<serde_json::Value>,
    // --- messenger apps ---
    /// Whether Enter sends, per app (the user's choices over the defaults).
    enter_map: std::collections::BTreeMap<String, bool>,
    /// The app in front, as last seen.
    foreground: String,
    /// The protected-screen notice is shown, for which app, last checked.
    secure_said: bool,
    secure_app: String,
    secure_checked: Option<Instant>,
    /// The notification mirror (memory only, off by default).
    mirror_on: bool,
    notes: Vec<remote::Note>,
    /// The screen is kept on for this session (the companion's wake lock),
    /// and when it was last renewed.
    awake_at: Option<Instant>,
    /// Review 4, N4-M1: the typing run - the field it began in (the
    /// companion's token), whether it was broken by a refusal (then the rest
    /// of it and its Enter are dropped until the user acts on the view
    /// again), and a password field's text so far (only ever set whole).
    run_field: Option<remote::Field>,
    run_broken: bool,
    /// The last look at the window in front did not read (and none recent).
    front_unknown: bool,
    /// The link's own looks by `dumpsys` (each began, ended), the last
    /// few: the time input waited behind them is the phone's (C-1).
    adb_looks: std::collections::VecDeque<(Instant, Instant)>,
    /// The look the last touch_look answered by: (it began, the companion
    /// was asked).
    touch_verdict: Option<(Instant, bool)>,
    run_password: String,
    /// The app in front when this typing run's first piece went (as looked
    /// at then): a later piece may wait longer only into the same app
    /// ([`Supervisor::typing_may_wait`]).
    run_app: Option<String>,
    /// The last piece of typing that went: when, and how long it waited.
    typing_last: Option<(Instant, Duration)>,
    /// What the view was last told of typing (behind ms, held).
    typing_said: (u32, bool),
    /// The apps told once that the phone can't confirm a send by Enter
    /// (buddy review "messages", CM-M1 / MR-L4).
    enter_told: std::collections::BTreeSet<String>,
    /// The companion as found (for its shell-started activities).
    inst: Option<setup::Installed>,
    /// The stream is silent past the heartbeat's limit: the picture is
    /// stale, input is paused (chaos BUG-06, BUG-15).
    stale: bool,
    /// Why there is no companion session (an untrusted or unknown release,
    /// not installed, ...): said with everything that needs one, never
    /// just "needs the companion" (the user's U1).
    no_session: Option<String>,
    /// Why the fast mode runs without the user having asked (the companion
    /// cannot stream), and whether it streamed this round.
    fast_why: Option<String>,
    /// When the fast mode first streamed in this round.
    fast_streamed_at: Option<Instant>,
    /// The companion's own screen was in front (or not) when last looked
    /// at, and when: typing does not ask again per key. With the app seen
    /// then (None: no look answered - the last one known was used).
    own_checked: Option<OwnLook>,
    /// The window in front looked at by `dumpsys` on a worker of its own
    /// while the user steers the phone (no companion that says it): input
    /// does not wait for the look ([`FrontWatch`]).
    front_watch: Option<FrontWatch>,
    /// Commands held behind a touch whose look at the window in front is
    /// not here yet (the touch first; nothing overtakes it), and since when.
    held: Vec<(Instant, Cmd2)>,
    held_since: Option<Instant>,
    /// H.264 could not be decoded here (why): JPEG for the rest of this
    /// view (crate::media's decoder gave it up).
    h264_off: Option<String>,
    /// The fast mode's HID devices: open on the phone (keyboard, gamepad),
    /// the gamepad wanted, its pump's stop.
    hid_open: (bool, bool),
    want_pad: bool,
    pad_stop: Option<Arc<AtomicBool>>,
}

/// A look at the window in front: when it began and ended, whether it was
/// the companion's own screen, the app seen (None: no look answered).
#[derive(Clone, Debug)]
struct OwnLook {
    started: Instant,
    ended: Instant,
    own: bool,
    seen: Option<String>,
    /// The companion was asked (`window.foreground` - its answer can wait
    /// behind anything on the phone, and tells the window when the call
    /// began): never a credit for what waited behind it (R-3, C2-1).
    by_companion: bool,
}

/// A look at the window in front is used for input it ended at most this
/// long before (as before the front watch: the guard's own freshness).
pub const OWN_LOOK_FRESH: Duration = Duration::from_millis(300);
/// ... and for a piece of an ongoing typing run one begun at most this long
/// before: a run's pieces open no other screen (a tap, Back or Tab ends the
/// run), and `dumpsys window` itself takes up to [`ADB_FRONT_TIMEOUT`].
pub const OWN_LOOK_TYPING: Duration = Duration::from_millis(1200);
/// A touch held for a look at the window in front ([`Supervisor::touch_look`])
/// waits at most this long for one; then it is not done.
const TOUCH_LOOK_WAIT: Duration = Duration::from_millis(2000);
/// The front watch keeps looking this long after the last input.
const FRONT_WATCH_FOR: Duration = Duration::from_secs(5);
/// `dumpsys window windows`'s time limit - the link's own look's and the
/// front watch's (ahead of input on its own worker): a slow phone's - an
/// older one, ADB over Wi-Fi - answers in up to about 1.5 s. The time a
/// look takes is not counted against input's own limit (the look is the
/// phone's slowness, not the input's wait: review 0.2.2 confirmation, C-1).
const ADB_FRONT_TIMEOUT: Duration = Duration::from_millis(1500);
const ADB_FRONT_WATCH_TIMEOUT: Duration = ADB_FRONT_TIMEOUT;
/// A look that came stands in for one that did not (a slow phone) for a
/// typing run's window plus the watch's limit at most; older, the window
/// in front is not known and nothing goes (L-2). Other input: the watch's
/// limit only.
const LOOK_KEPT: Duration = OWN_LOOK_TYPING.saturating_add(ADB_FRONT_WATCH_TIMEOUT);

impl OwnLook {
    fn fresh(&self, typing: bool) -> bool {
        self.ended.elapsed() < OWN_LOOK_FRESH
            || (typing && self.started.elapsed() < OWN_LOOK_TYPING)
    }
}

/// The window in front by `dumpsys window windows`, looked at over and over
/// on a worker of its own while the user steers the phone (for
/// [`FRONT_WATCH_FOR`] after each input): the link's input then does not
/// wait for a look that takes a real phone 100-700 ms (the user's report
/// after 0.2.1: typing stopped, input to picture was slow). Ends with the
/// link.
struct FrontWatch {
    latest: Arc<Mutex<Option<OwnLook>>>,
    until: Arc<Mutex<Instant>>,
    stop: Arc<AtomicBool>,
    /// The companion's session to ask (`window.foreground`) where it says
    /// the window in front; else (or when it does not answer) `dumpsys`.
    companion: Arc<Mutex<Option<buddy_companion::Caller>>>,
}

impl FrontWatch {
    fn start(jobs: &Jobs, dev: Device, cancel: &Cancel) -> FrontWatch {
        let w = FrontWatch {
            latest: Arc::new(Mutex::new(None)),
            until: Arc::new(Mutex::new(Instant::now())),
            stop: Arc::new(AtomicBool::new(false)),
            companion: Arc::new(Mutex::new(None)),
        };
        let (latest, until, stop, cancel, companion) = (
            w.latest.clone(),
            w.until.clone(),
            w.stop.clone(),
            cancel.clone(),
            w.companion.clone(),
        );
        // gui-worker: the front watch's own job
        jobs.spawn("front-watch", move |_| {
            while !stop.load(Ordering::Acquire) && !cancel.is_cancelled() {
                if Instant::now() >= *until.lock().unwrap() {
                    thread::sleep(Duration::from_millis(15));
                    continue;
                }
                let started = Instant::now();
                let via = companion.lock().unwrap().clone().filter(|c| c.is_open());
                let by_companion = via.is_some();
                let seen = via
                    .and_then(|c| remote::foreground_via(&c).ok())
                    .or_else(|| adb_foreground(&dev, ADB_FRONT_WATCH_TIMEOUT));
                // (a look that did not come keeps a recent one that did: one
                // timeout never hides a good answer - L-2)
                let look = OwnLook {
                    started,
                    ended: Instant::now(),
                    own: false,
                    seen,
                    by_companion,
                };
                let mut l = latest.lock().unwrap();
                let keep = look.seen.is_none()
                    && l.as_ref()
                        .is_some_and(|p| p.seen.is_some() && p.started.elapsed() < LOOK_KEPT);
                if !keep {
                    *l = Some(look);
                }
                drop(l);
                // (a look every 250 ms at most - back to back on a phone
                // slower than that)
                let next = started + Duration::from_millis(250);
                if let Some(d) = next.checked_duration_since(Instant::now()) {
                    thread::sleep(d);
                }
            }
        });
        w
    }

    /// The companion's session to ask, or none (`dumpsys`).
    // gui-worker: the link's thread (touch_look)
    fn ask(&self, c: Option<buddy_companion::Caller>) {
        *self.companion.lock().unwrap() = c;
    }

    // gui-worker: the link's thread (own_screen)
    fn want(&self, for_: Duration) {
        *self.until.lock().unwrap() = Instant::now() + for_;
    }

    // gui-worker: the link's thread (own_screen)
    fn latest(&self) -> Option<OwnLook> {
        self.latest.lock().unwrap().clone()
    }

    /// A look made elsewhere (newer than the watch's): kept as the latest.
    // gui-worker: the link's thread (own_screen)
    fn put(&self, l: OwnLook) {
        let mut g = self.latest.lock().unwrap();
        // (a look that did not come never replaces a recent one that did -
        // L-2)
        let keep = l.seen.is_none()
            && g.as_ref()
                .is_some_and(|o| o.seen.is_some() && o.started.elapsed() < LOOK_KEPT);
        if !keep && g.as_ref().is_none_or(|o| o.started < l.started) {
            *g = Some(l);
        }
    }
}

impl Drop for FrontWatch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

enum Outcome {
    /// Try again after a pause.
    Again(String),
    /// The companion cannot be used: mirror.
    Mirror(String, Option<Fix>),
    /// The companion's session is there, its screen stream is not (a
    /// companion before revision 3): screenshots over ADB, the session
    /// kept for the clipboard, the messages and the rest.
    Screenshots(String, Option<Fix>),
    /// The phone's user said no: stop, and say so.
    Declined(String),
    /// Nothing more (an impostor; cancelled).
    End(Option<String>),
}

// gui-worker: the link's own thread (start() spawns it)
impl Supervisor {
    fn emit(&self, ev: LinkEvent) {
        self.jobs.send(
            Event::Link {
                key: self.key.clone(),
                link: self.id,
                ev,
            },
            Some(&self.cancel),
        );
    }

    fn state(&self, s: LinkState, detail: impl Into<String>) {
        self.emit(LinkEvent::State(s, detail.into()));
    }

    fn run(&mut self) {
        self.list_messengers();
        // (shares a view that ended by an unplug or a crash left behind:
        // removed at the next connect - review 4, N4-L4; and recordings
        // and staged installs a cut or a quit left: 012-privacy L3)
        clean_shares(&self.dev, true);
        let _ = buddy_device::files::sweep_tmp(&self.dev, &Cancel::new());
        self.run_link();
        wipe(&mut self.run_password);
        self.end_phone_rec();
        clean_shares(&self.dev, true);
    }

    fn run_link(&mut self) {
        let mut use_companion = self.opts.use_companion;
        if !use_companion {
            self.no_session =
                Some("it is switched off here in buddy, not on the phone - click \"Use the companion\" in the Screen tab".into());
        }
        while !self.cancel.is_cancelled() {
            let outcome = if self.opts.fast {
                self.fast_mode()
            } else if use_companion {
                self.companion()
            } else {
                let why = self.no_session.clone().unwrap_or_default();
                self.no_companion(&why, None)
            };
            match outcome {
                Outcome::End(None) => return,
                Outcome::End(Some(why)) => {
                    log::warn!("live view: ended: {why}");
                    self.state(LinkState::Failed, why);
                    // (input and keys still work through ADB)
                    self.idle();
                    return;
                }
                Outcome::Mirror(why, fix) => {
                    log::info!("live view: no companion session ({why}): screenshots over ADB");
                    use_companion = false;
                    self.control = None;
                    self.no_session = Some(why.clone());
                    if let Outcome::End(_) = self.no_companion(&why, fix) {
                        return;
                    }
                }
                Outcome::Screenshots(why, fix) => {
                    // (a trusted companion's session is kept - the trust and
                    // pin checks passed before it was made; only its screen
                    // stream is missing: the user's U1)
                    log::info!("live view: no screen stream ({why}): screenshots over ADB");
                    use_companion = false;
                    if let Outcome::End(_) = self.no_companion(&why, fix) {
                        return;
                    }
                }
                Outcome::Declined(why) => {
                    log::info!("live view: declined on the phone: {why}");
                    // (the control session stays: taps go through it when
                    // its own switch is on, never through ADB)
                    let screen_switch = !self.info.screen;
                    self.state(LinkState::Declined, why);
                    if self.wait_declined(screen_switch) {
                        log::info!("live view: screen sharing turned on on the phone");
                        continue;
                    }
                    return;
                }
                Outcome::Again(why) => {
                    // (reset only after a healthy stretch, with jitter:
                    // chaos BUG-09)
                    let pause = self.backoff.down();
                    log::info!("live view: connecting again in {pause:.1?}: {why}");
                    self.state(LinkState::Reconnecting, why);
                    if !self.wait(pause) {
                        return;
                    }
                    continue;
                }
            }
        }
    }

    /// The companion cannot stream (`why`): the fast mode over ADB where the
    /// user allowed it for this phone and a decoder is loaded - by itself,
    /// never after the phone's user said no to the companion - else, or
    /// when it fails, screenshots with the reason and what can be done.
    fn no_companion(&mut self, why: &str, fix: Option<Fix>) -> Outcome {
        let mut why_mirror = why.to_owned();
        let mut failed = false;
        if self.opts.fast_ok && buddy_media::h264_ready() {
            let done = {
                let cancel = self.cancel.clone();
                let this = std::cell::RefCell::new(&mut *self);
                fast_rounds(
                    || {
                        let mut me = this.borrow_mut();
                        me.fast_why = Some(why.to_owned());
                        me.fast_streamed_at = None;
                        let o = me.fast_mode();
                        me.fast_why = None;
                        (o, me.fast_streamed_at.map(|t| t.elapsed()))
                    },
                    |e| {
                        let mut me = this.borrow_mut();
                        let pause = me.backoff.down();
                        me.state(LinkState::Reconnecting, e);
                        me.wait(pause)
                    },
                    || cancel.is_cancelled(),
                )
            };
            match done {
                FastDone::Failed(w) => {
                    why_mirror = format!("{why}; {w}");
                    failed = true;
                }
                FastDone::Pass(o) => return o,
                FastDone::Cancelled => return Outcome::End(None),
                FastDone::Stopped => {}
            }
        }
        self.mirror(&why_mirror, fix, !failed)
    }

    /// Waits, taking commands meanwhile; false when cancelled.
    fn wait(&mut self, d: Duration) -> bool {
        let until = Instant::now() + d;
        while Instant::now() < until {
            if self.cancel.is_cancelled() {
                return false;
            }
            self.take_cmds(Duration::from_millis(50));
        }
        !self.cancel.is_cancelled()
    }

    fn idle(&mut self) {
        while !self.cancel.is_cancelled() {
            self.take_cmds(Duration::from_millis(100));
        }
    }

    fn companion(&mut self) -> Outcome {
        self.state(LinkState::Starting, "connecting to the companion");
        self.adb_input = false;
        let inst = match setup::find_with(&self.dev, self.opts.trust, &self.cancel) {
            Ok(i) => i,
            Err(SetupError::NotTrusted { sha256 }) => {
                self.emit(LinkEvent::Untrusted(sha256));
                // (its version, where the phone says it: a newer companion
                // than this buddy knows is the usual case)
                let v = buddy_device::packages::details(&self.dev, setup::PACKAGE)
                    .ok()
                    .map(|d| d.version_name)
                    .filter(|v| !v.is_empty());
                return Outcome::Mirror(
                    match v {
                        Some(v) => format!(
                            "the companion {} on the phone is not a release this buddy knows - update buddy, or accept this build",
                            buddy_adb::text::clean_line(&v, 40)
                        ),
                        None => "the companion on the phone is not a release this buddy knows - update buddy, or accept this build"
                            .into(),
                    },
                    Some(Fix::TrustCompanion),
                );
            }
            Err(SetupError::NotInstalled) => {
                self.emit(LinkEvent::Companion(Some(
                    "The companion app is not installed".into(),
                )));
                return Outcome::Mirror(
                    "the companion app is not installed".into(),
                    Some(Fix::InstallCompanion),
                );
            }
            Err(e) => return Outcome::Again(e.to_string()),
        };
        self.emit(LinkEvent::Companion(older(&inst)));
        self.inst = Some(inst.clone());
        let token = Token::generate();
        if let Err(e) = setup::start(&self.dev, &inst, &token) {
            return Outcome::Again(e.to_string());
        }
        let control = match setup::connect(
            &self.dev,
            &inst,
            &token,
            env!("CARGO_PKG_VERSION"),
            Duration::from_secs(8),
        ) {
            Ok(s) => s,
            Err(SetupError::Companion(CError::Impostor)) => {
                return Outcome::End(Some(CError::Impostor.to_string()));
            }
            Err(e) => return Outcome::Again(e.to_string()),
        };
        let h = control.hello.clone();
        self.info = LinkInfo {
            revision: h.revision,
            release: inst.release.map(str::to_owned),
            screen: h.optins.screen,
            control: h.optins.control,
            clipboard: h.optins.clipboard,
            accessibility: h.accessibility,
            companion: true,
            clipboard_read: h.optins.clipboard_read,
            share: h.optins.share,
            notifications: h.optins.notifications,
            focus: h.has("input.focus"),
            clipboard_get: h.has("clipboard.get"),
            foreground: h.has("window.foreground"),
            mirror: h.has("notifications"),
            enter: h.has("input.enter"),
            clipboard_clear: h.has("clipboard.clear"),
            keep_awake_cap: h.has("keep_awake"),
            keep_awake: h.optins.keep_awake,
            chat_copy: h.optins.chat_copy,
            check: h.has("input.check"),
            key: h.has("input.key"),
            show_optin: h.has("optins.show"),
            touch: h.has("input.touch"),
            fast: false,
            hid: false,
        };
        self.display = h.display.map(|d| (d.width, d.height));
        self.emit(LinkEvent::Info(self.info.clone()));
        self.control = Some(control);
        // (a new session: the old one's wake lock went with it - asked for
        // again at once, review 5, N5-L2)
        self.awake_at = None;
        self.no_session = None;
        if !h.has("screen.jpeg") {
            return Outcome::Screenshots(
                "the companion is too old for the live picture (revision 3 needed); its clipboard and the rest still work".into(),
                Some(Fix::UpdateCompanion),
            );
        }
        if !h.optins.screen {
            self.switch_off("screen");
            return Outcome::Declined(
                "screen sharing is off in the companion app on the phone".into(),
            );
        }
        let screen = match setup::connect(
            &self.dev,
            &inst,
            &token,
            env!("CARGO_PKG_VERSION"),
            Duration::from_secs(5),
        ) {
            Ok(s) => s,
            Err(e) => return Outcome::Again(e.to_string()),
        };
        // the consent
        let granted = match remote::screen_prepare(self.control.as_ref().unwrap()) {
            Ok(g) => g,
            Err(e) => return Outcome::Again(e.to_string()),
        };
        if !granted {
            self.state(
                LinkState::WaitingConsent,
                "allow the screen capture on the phone",
            );
            if let Err(e) = setup::ask_screen_consent(&self.dev, &inst) {
                return Outcome::Again(e.to_string());
            }
            match self.wait_consent() {
                Some(Ok(())) => {}
                Some(Err(why)) => return Outcome::Declined(why),
                None => return Outcome::End(None),
            }
        }
        // H.264 when the companion has it and a decoder is loaded (the
        // user's OpenH264), else JPEG
        let mut params = self.opts.params;
        let h264 = self.opts.h264
            && self.h264_off.is_none()
            && h.has("screen.h264")
            && buddy_media::h264_ready();
        params.codec = if h264 {
            remote::Codec::H264
        } else {
            remote::Codec::Jpeg
        };
        if h264 {
            // (H.264 costs the phone little more at 60 than at 30: the
            // encoder is hardware, a still screen sends little)
            params.max_fps = params.max_fps.max(60);
        }
        if let Err(e) = remote::screen_start(&screen, params) {
            return Outcome::Again(e.to_string());
        }
        log::info!(
            "live view: streaming through the companion ({})",
            if h264 { "H.264" } else { "JPEG" }
        );
        self.emit(LinkEvent::Mode(ModeInfo {
            way: if h264 {
                Way::CompanionH264
            } else {
                Way::CompanionJpeg
            },
            why: String::new(),
            fix: None,
            can_fast: false,
        }));
        self.state(LinkState::Streaming, "");
        self.backoff.up();
        self.stale = false;
        let screen = Arc::new(screen);
        let decoding = self.decoder(&screen);
        let mut said_silent = 0;
        // (where the companion offers them - screen.clock, screen.adapt: the
        // stream's clock - the latency from the encoder -
        // and live settings)
        let clocked = h.has("screen.clock");
        let mut clock_at: Option<Instant> = None;
        let mut adapt = crate::adapt::Adapt::new(params, h264 && h.has("screen.adapt"));
        // commands while the stream lives
        loop {
            if self.cancel.is_cancelled() {
                let _ = remote::screen_stop(self.control.as_ref().unwrap());
                decoding.store(false, Ordering::SeqCst);
                self.stale = false;
                return Outcome::End(None);
            }
            self.take_cmds(Duration::from_millis(50));
            // H.264 that does not decode here: JPEG from now on (a new
            // stream - the phone asks for its screen once more: one
            // consent is one stream)
            if h264 && let Some(why) = self.media.h264_broken.get().as_ref().clone() {
                let _ = remote::screen_stop(self.control.as_ref().unwrap());
                decoding.store(false, Ordering::SeqCst);
                self.stale = false;
                log::warn!("live view: H.264 does not decode here ({why}): JPEG from now on");
                let said = format!("H.264 could not be decoded here ({why}): JPEG from now on");
                self.h264_off = Some(why);
                return Outcome::Again(said);
            }
            // a key frame, once per gap (the queue dropped, a decode failed)
            // (asked again every second while it is waited for: a request
            // that failed or was lost is not the end of it - review of
            // companion 0.4.1, F2)
            if screen.media_gate().take_key_request()
                && let Err(e) = remote::screen_keyframe(&screen)
            {
                log::debug!("live view: a key frame asked for, not answered ({e}): asked again");
            }
            if clocked && clock_at.is_none_or(|t| t.elapsed() > CLOCK_EVERY) {
                clock_at = Some(Instant::now());
                self.read_clock(&screen);
            }
            if let Some(change) = adapt.tick(&self.media.stats.get(), screen.media_gate().dropped())
            {
                let _ = remote::screen_adapt(&screen, change);
            }
            let control_open = self.control.as_ref().is_some_and(Session::is_open);
            if !screen.is_open() || !control_open {
                decoding.store(false, Ordering::SeqCst);
                self.stale = false;
                let why = if screen.is_open() {
                    "the control connection ended".into()
                } else {
                    screen.reason()
                };
                log::info!("live view: the companion session closed: {why}");
                return Outcome::Again(why);
            }
            self.read_events();
            // (chaos BUG-06) the heartbeat asks after PING_AFTER of
            // silence; unanswered a moment later, the picture is stale:
            // never "Streaming" over it (it stays, marked), input paused
            self.check_secure();
            self.keep_awake_tick();
            let silent = screen.silent_for();
            if silent
                >= buddy_adb::ctl::stretch(
                    STALE_AFTER,
                    buddy_adb::ctl::link_factor(&self.key.serial),
                )
            {
                let secs = silent.as_secs();
                if !self.stale {
                    log::info!("live view: the heartbeat went unanswered ({secs} s silent)");
                }
                if !self.stale || secs != said_silent {
                    self.stale = true;
                    said_silent = secs;
                    self.state(
                        LinkState::Reconnecting,
                        format!("no answer from the phone for {secs} s"),
                    );
                }
            } else if self.stale {
                log::info!("live view: the phone answers again");
                self.stale = false;
                self.state(LinkState::Streaming, "");
            }
        }
    }

    /// (review 3, N3-M1) the phone's switches as the companion says them on
    /// its own - its event, or the heartbeat's answer - and the mirrored
    /// notifications, from the control session.
    fn read_events(&mut self) {
        let mut said: Vec<serde_json::Value> = Vec::new();
        let mut notes_said: Vec<(String, serde_json::Value)> = Vec::new();
        if let Some(c) = self.control.as_ref() {
            for e in c.events().try_iter() {
                match e.name.as_str() {
                    "optins.changed" => said.push(e.data.clone()),
                    "notification.posted" | "notification.removed" => {
                        notes_said.push((e.name.clone(), e.data.clone()))
                    }
                    _ => {}
                }
            }
            // (a ping answer once, when a new one came: an older one
            // never undoes a later read)
            if let Some(p) = c.last_ping()
                && Some(&p) != self.ping_seen.as_ref()
            {
                if let Some(o) = p.get("optins") {
                    said.insert(0, o.clone());
                }
                self.ping_seen = Some(p);
            }
        }
        for (name, data) in notes_said {
            self.note_event(&name, &data);
        }
        for o in said {
            self.apply_optins(Some(&o));
        }
    }

    /// Declined on the phone: commands are taken (input goes through the
    /// control session where its switch is on) and the switches followed,
    /// until the view ends (false) - or, when it was the screen switch
    /// (`screen_switch`), until the phone's user turns it on (true: the
    /// view goes on, and Android's capture dialog asks as always).
    fn wait_declined(&mut self, screen_switch: bool) -> bool {
        // (the control session is pinged while declined too: a companion
        // that restarted is connected again by the link's loop, so the view
        // comes back by itself once the switch is on - 012-robustness I4)
        let mut pinged = Instant::now();
        while !self.cancel.is_cancelled() {
            self.take_cmds(Duration::from_millis(100));
            self.read_events();
            if screen_switch && self.info.screen {
                return true;
            }
            if pinged.elapsed() >= Duration::from_secs(5) {
                pinged = Instant::now();
                let alive = self.control.as_ref().is_some_and(|c| {
                    c.is_open()
                        && c.call("ping", serde_json::json!({}), Duration::from_secs(3))
                            .is_ok()
                });
                if !alive {
                    log::info!(
                        "live view: the companion went away while declined: connecting again"
                    );
                    return true;
                }
            }
        }
        false
    }

    /// screen.state from the control session: Some(Ok) ready, Some(Err) why
    /// not, None when cancelled.
    fn wait_consent(&mut self) -> Option<Result<(), String>> {
        let until = Instant::now() + self.opts.consent_wait;
        while Instant::now() < until {
            if self.cancel.is_cancelled() {
                return None;
            }
            self.take_cmds(Duration::from_millis(20));
            let ev = self
                .control
                .as_ref()?
                .events()
                .recv_timeout(Duration::from_millis(80));
            if let Ok(ev) = ev
                && ev.name == "screen.state"
            {
                match ev.data.get("state").and_then(|s| s.as_str()) {
                    Some("ready") => return Some(Ok(())),
                    Some("denied") => {
                        if ev.data.get("reason").and_then(|r| r.as_str()) == Some("opt_in_required")
                        {
                            self.apply_optins(Some(&serde_json::json!({"screen": false})));
                            self.switch_off("screen");
                            return Some(Err(
                                "screen sharing is off in the companion app on the phone".into(),
                            ));
                        }
                        return Some(Err("the screen capture was not allowed on the phone".into()));
                    }
                    _ => {}
                }
            }
        }
        Some(Err("no answer on the phone to the screen capture".into()))
    }

    /// The decoder thread of a screen session: MEDIA in, pictures out
    /// (crate::media).
    fn decoder(&self, screen: &Arc<Session>) -> Arc<AtomicBool> {
        let on = Arc::new(AtomicBool::new(true));
        if let Err(e) = crate::media::spawn_decoder(
            self.media.clone(),
            screen.media().clone(),
            screen.media_gate().clone(),
            on.clone(),
        ) {
            log::warn!("live view: no decoder thread: {e}");
        }
        on
    }

    /// The phone's stream clock (the companion's screen.clock): one round
    /// trip's middle.
    fn read_clock(&mut self, s: &Session) {
        let sent = Instant::now();
        if let Ok(now_us) = remote::screen_clock(s) {
            let c = crate::media::PhoneClock::from_round_trip(sent, Instant::now(), now_us);
            self.media.clock.set(Some(c));
        }
    }

    /// The slow mirror: screenshots over ADB - raw `screencap` (no PNG to
    /// make on the phone), two requests in flight so the phone takes the
    /// next while this one travels, decoded on the decoder thread.
    fn mirror(&mut self, why: &str, fix: Option<Fix>, can_fast: bool) -> Outcome {
        self.adb_input = true;
        self.emit(LinkEvent::Mode(ModeInfo {
            way: Way::Screenshots,
            why: why.to_owned(),
            fix,
            can_fast,
        }));
        self.state(LinkState::Mirroring, why.to_owned());
        if self.display.is_none() {
            self.display = wm_size(&self.dev);
        }
        log::info!("live view: mirroring with screenshots over ADB (screencap, raw)");
        self.media.clock.set(None);
        // (one waiting picture: a newer one replaces it)
        let (tx, rx) = bounded(1);
        let gate = Arc::new(buddy_companion::frame::MediaGate::default());
        let on = Arc::new(AtomicBool::new(true));
        if let Err(e) =
            crate::media::spawn_decoder(self.media.clone(), rx.clone(), gate.clone(), on.clone())
        {
            return Outcome::End(Some(format!("no decoder thread: {e}")));
        }
        let shared = Arc::new(Capture {
            raw: AtomicBool::new(true),
            started: AtomicU64::new(0),
            delivered: AtomicU64::new(0),
            failed: Mutex::new(None),
            frames: AtomicU64::new(0),
        });
        let every = self.opts.mirror_every;
        for n in 0..MIRROR_LANES {
            let (dev, tx, rx, gate, on, cap, cancel) = (
                self.dev.clone(),
                tx.clone(),
                rx.clone(),
                gate.clone(),
                on.clone(),
                shared.clone(),
                self.cancel.clone(),
            );
            let spawned = thread::Builder::new()
                .name(format!("buddy-screencap-{n}"))
                .spawn(move || capture_lane(&dev, &tx, &rx, &gate, &on, &cap, &cancel, every));
            if let Err(e) = spawned {
                log::warn!("live view: no screenshot thread: {e}");
            }
        }
        drop(tx);
        let (mut said, mut since, mut counted) = (None::<String>, Instant::now(), 0u64);
        while !self.cancel.is_cancelled() {
            self.take_cmds(Duration::from_millis(100));
            if let Some(s) = self.media.size() {
                self.display.get_or_insert(s);
            }
            // (a failed screenshot is said and the loop goes on - it never
            // ends the view or loses the phone)
            let failed = shared.failed.lock().unwrap().take();
            if failed != said {
                if let Some(e) = &failed {
                    log::warn!("live view: a screenshot failed: {e}");
                    self.state(LinkState::Mirroring, format!("screenshot: {e}"));
                } else {
                    self.state(LinkState::Mirroring, why.to_owned());
                }
                said = failed;
            }
            if since.elapsed() >= Duration::from_secs(30) {
                let n = shared.frames.load(Ordering::Relaxed);
                log::debug!(
                    "live view: screencap {} pictures in {:.0?}",
                    n - counted,
                    since.elapsed()
                );
                (counted, since) = (n, Instant::now());
            }
        }
        on.store(false, Ordering::Release);
        Outcome::End(None)
    }

    /// What an open companion session says about the clipboard, for the fast
    /// mode running beside it; nothing without one.
    fn kept_clipboard(&self, before: &LinkInfo) -> LinkInfo {
        if !self.control.as_ref().is_some_and(Session::is_open) {
            return LinkInfo::default();
        }
        LinkInfo {
            clipboard: before.clipboard,
            clipboard_read: before.clipboard_read,
            clipboard_get: before.clipboard_get,
            clipboard_clear: before.clipboard_clear,
            ..LinkInfo::default()
        }
    }

    /// The ADB fast mode: the helper pushed, checked and started with shell
    /// rights (the user's explicit choice, said in the window), its H.264
    /// stream decoded here, input streamed to it.
    fn fast_mode(&mut self) -> Outcome {
        self.state(
            LinkState::Starting,
            "starting the fast mode (a helper with shell rights)",
        );
        if !buddy_media::h264_ready() {
            return Outcome::End(Some(
                "the fast mode needs H.264: turn on OpenH264 in the Screen tab first".into(),
            ));
        }
        let params = crate::fastmode::FastParams {
            max_size: self.opts.params.max_size,
            ..Default::default()
        };
        // (the helper from the companion's APK when it checks out; the jar
        // - the phone's companion release's, else the pinned one - only
        // when it is pushed: crate::helper_source)
        let (dev, cancel) = (self.dev.clone(), self.cancel.clone());
        let jar = move || {
            crate::companion_update::phone_jar(&dev, "mirror", &cancel)
                .or_else(crate::fastmode::find_jar)
        };
        let fs = match crate::fastmode::start(&self.dev, &jar, params.clone(), &self.cancel) {
            Ok(f) => f,
            Err(e) if e.fatal => return Outcome::End(Some(e.msg)),
            Err(e) => return Outcome::Again(e.msg),
        };
        self.media.clock.set(None);
        let on = Arc::new(AtomicBool::new(true));
        if let Err(e) = crate::media::spawn_decoder(
            self.media.clone(),
            fs.media.clone(),
            fs.gate.clone(),
            on.clone(),
        ) {
            return Outcome::End(Some(format!("no decoder thread: {e}")));
        }
        use crate::fastmode::wire;
        // (a companion session kept beside the fast mode still carries the
        // clipboard; what it could do is said again when the fast mode ends)
        let before = self.info.clone();
        self.info = LinkInfo {
            screen: true,
            control: fs.has(wire::CAP_TOUCH),
            touch: fs.has(wire::CAP_TOUCH),
            fast: true,
            hid: fs.has(wire::CAP_UHID),
            ..self.kept_clipboard(&before)
        };
        self.emit(LinkEvent::Info(self.info.clone()));
        // (keys and text the helper cannot do go through `adb shell input`:
        // the user chose shell rights already)
        self.adb_input = true;
        let how = format!("fast mode over ADB ({})", fs.way.label());
        self.fast = Some(fs);
        self.fast_streamed_at = Some(Instant::now());
        self.emit(LinkEvent::Mode(ModeInfo {
            way: Way::FastH264,
            why: self.fast_why.clone().unwrap_or_default(),
            fix: None,
            can_fast: false,
        }));
        self.touch_down = false;
        self.state(LinkState::Streaming, how.clone());
        self.backoff.up();
        let mut alive_at: Option<Instant> = None;
        let mut said_silent = 0u64;
        let mut said_late = false;
        self.stale = false;
        let mut adapt = crate::adapt::Adapt::new(
            buddy_companion::remote::StreamParams {
                codec: remote::Codec::H264,
                max_size: params.max_size,
                max_fps: params.max_fps,
                quality: 0,
                bit_rate: params.bit_rate,
            },
            true,
        );
        let outcome = loop {
            if self.cancel.is_cancelled() {
                break Outcome::End(None);
            }
            self.take_cmds(Duration::from_millis(30));
            let fs = self.fast.as_ref().unwrap();
            if !fs.is_open() {
                break Outcome::Again(fs.reason());
            }
            // (the fast mode is H.264 only: one that does not decode here
            // ends it, said - the view's other ways are the user's to start)
            if let Some(why) = self.media.h264_broken.get().as_ref().clone() {
                break Outcome::End(Some(format!(
                    "fast mode: H.264 could not be decoded here ({why}) - start the view without the fast mode"
                )));
            }
            if fs.gate.take_key_request() && !fs.send(&wire::Control::Keyframe) {
                log::debug!(
                    "fast mode: a key frame asked for, not sent (the helper is behind): asked again"
                );
            }
            fs.keep_clock();
            let mut clock = None;
            for (sent, now_us, at) in fs.pongs.try_iter() {
                clock = Some(crate::media::PhoneClock::from_round_trip(sent, at, now_us));
            }
            let late = (fs.input_late() != said_late).then(|| {
                said_late = !said_late;
                if said_late {
                    Err(crate::nextstep::Msg::InputLate.with_next())
                } else {
                    Ok(crate::nextstep::INPUT_IN_TIME.to_owned())
                }
            });
            // (review 020-robustness M1) the heartbeat, as the companion's
            // live view has it (chaos BUG-06/BUG-15): a helper that sent
            // nothing for HELPER_PING_AFTER is asked (it answers a PING at
            // once, before any picture); unanswered until HELPER_STALE_AFTER, the
            // picture is stale - never "Streaming" over it - input is
            // paused and what was queued for the phone dropped; silent
            // until HELPER_GIVE_UP, the session ends and is made again
            if fs.has(wire::CAP_CLOCK) {
                let silent = fs.silent_for();
                let f = buddy_adb::ctl::link_factor(&self.key.serial);
                let (ping_after, give_up, stale_after) = (
                    buddy_adb::ctl::stretch(HELPER_PING_AFTER, f),
                    buddy_adb::ctl::stretch(HELPER_GIVE_UP, f),
                    buddy_adb::ctl::stretch(HELPER_STALE_AFTER, f),
                );
                if silent >= ping_after
                    && alive_at.is_none_or(|t: Instant| t.elapsed() >= ping_after)
                {
                    alive_at = Some(Instant::now());
                    fs.send(&wire::Control::Ping(crate::fastmode::PING_ALIVE));
                }
                if silent >= give_up {
                    let secs = silent.as_secs();
                    log::info!("fast mode: no answer from the helper for {secs} s: made again");
                    fs.drop_queued();
                    break Outcome::Again(format!("no answer from the phone for {secs} s"));
                }
                if silent >= stale_after {
                    let secs = silent.as_secs();
                    if !self.stale {
                        log::info!("fast mode: the heartbeat went unanswered ({secs} s silent)");
                    }
                    let dropped = fs.drop_queued();
                    if dropped > 0 {
                        log::info!("fast mode: {dropped} queued control messages dropped");
                    }
                    if !self.stale || secs != said_silent {
                        self.stale = true;
                        said_silent = secs;
                        self.state(
                            LinkState::Reconnecting,
                            format!("no answer from the phone for {secs} s"),
                        );
                    }
                } else if self.stale {
                    log::info!("fast mode: the phone answers again");
                    self.stale = false;
                    self.state(LinkState::Streaming, how.clone());
                }
            }
            let errors: Vec<String> = fs.errors.try_iter().collect();
            if fs.has(wire::CAP_ADAPT)
                && let Some(c) = adapt.tick(&self.media.stats.get(), fs.gate.dropped())
            {
                if let Some(b) = c.bit_rate {
                    fs.send(&wire::Control::BitRate(b));
                }
                if let Some(m) = c.max_size {
                    fs.send(&wire::Control::MaxSize(m.min(4096) as u16));
                }
            }
            if let Some(f) = *fs.format.lock().unwrap() {
                self.display = Some((f.display_w, f.display_h));
            }
            if clock.is_some() {
                self.media.clock.set(clock);
            }
            for e in errors {
                self.emit(LinkEvent::Done("Fast mode".into(), Err(e)));
            }
            if let Some(r) = late {
                self.emit(LinkEvent::Done("Fast mode".into(), r));
            }
            self.fast_hid();
            // (a protected screen stays black in the helper's picture too -
            // FLAG_SECURE is never worked around: said as for the companion)
            self.check_secure();
        };
        on.store(false, Ordering::Release);
        self.stale = false;
        self.stop_pad();
        self.fast = None;
        self.touch_down = false;
        // (screenshots may follow in this same view: they are not the fast
        // mode; a switch turned meanwhile is kept)
        let now = std::mem::replace(&mut self.info, before);
        if self.control.as_ref().is_some_and(Session::is_open) {
            self.info.clipboard = now.clipboard;
            self.info.clipboard_read = now.clipboard_read;
        }
        self.emit(LinkEvent::Info(self.info.clone()));
        if self.hid_open != (false, false) {
            // (the helper removed them with its session)
            self.hid_open = (false, false);
            self.emit(LinkEvent::Hid {
                keyboard: false,
                gamepad: false,
            });
        }
        outcome
    }

    /// The fast mode's HID devices as the helper says they are; the
    /// gamepad's pump started once its device is open.
    fn fast_hid(&mut self) {
        let Some(fs) = self.fast.as_ref() else { return };
        let events: Vec<(u16, bool)> = fs.hid.try_iter().collect();
        if events.is_empty() {
            return;
        }
        for (id, open) in events {
            match id {
                crate::hid::KEYBOARD_ID => self.hid_open.0 = open,
                crate::hid::GAMEPAD_ID => {
                    if open && self.want_pad && self.pad_stop.is_none() {
                        let stop = Arc::new(AtomicBool::new(false));
                        let sender = self.fast.as_ref().unwrap().sender();
                        match crate::gamepad::pump(sender, crate::hid::GAMEPAD_ID, stop.clone()) {
                            Ok(()) => self.pad_stop = Some(stop),
                            Err(e) => {
                                self.emit(LinkEvent::Done("Gamepad".into(), Err(e)));
                                if let Some(fs) = self.fast.as_ref() {
                                    fs.send(&crate::fastmode::wire::Control::HidClose(id));
                                }
                            }
                        }
                    } else if !open {
                        self.stop_pad();
                    }
                    self.hid_open.1 = open && self.pad_stop.is_some();
                }
                _ => {}
            }
        }
        self.emit(LinkEvent::Hid {
            keyboard: self.hid_open.0,
            gamepad: self.hid_open.1,
        });
    }

    fn stop_pad(&mut self) {
        if let Some(s) = self.pad_stop.take() {
            s.store(true, Ordering::Release);
        }
    }

    fn take_cmds(&mut self, wait: Duration) {
        // (a timed message due sooner wakes the wait sooner)
        let wait = self
            .timed
            .iter()
            .map(|(t, _)| t.saturating_duration_since(Instant::now()))
            .min()
            .map_or(wait, |d| d.min(wait));
        // (a held touch is looked after often: its look may come any moment)
        let wait = if self.held_since.is_some() {
            wait.min(Duration::from_millis(10))
        } else {
            wait
        };
        if let Ok(first) = self.cmds.recv_timeout(wait) {
            // the rest that is waiting, without waiting again
            let mut all = vec![first];
            while let Ok(c) = self.cmds.try_recv() {
                all.push(c);
            }
            for (at, c) in coalesce_moves(coalesce_keys(coalesce_text(all))) {
                self.cmd_at(at, c);
            }
        }
        self.release_touch();
        self.say_typing();
        self.fast_timed();
        self.check_phone_rec();
    }

    /// Typing's state to the view when it changed: behind (in steps of a
    /// quarter second, so it is not said per piece), held.
    fn say_typing(&mut self) {
        let behind = match self.typing_last {
            // (a backlog's last piece said long ago: in time again)
            Some((at, waited))
                if waited >= TYPING_BEHIND && at.elapsed() < Duration::from_secs(3) =>
            {
                (waited.as_millis().min(60_000) as u32).div_ceil(250) * 250
            }
            _ => 0,
        };
        let now = (behind, self.run_broken);
        if now != self.typing_said {
            self.typing_said = now;
            self.emit(LinkEvent::Typing {
                behind_ms: behind,
                held: self.run_broken,
            });
        }
    }

    /// Whether a piece of typing may wait up to [`TYPING_QUEUE_EXPIRY`]: it
    /// can only land where the typing began. The companion checks it
    /// against the run's field right before it is typed (a checked run), or
    /// the app in front - looked at just now ([`Supervisor::own_screen`]) -
    /// is the one this run began in. Else [`INPUT_QUEUE_EXPIRY`] holds.
    fn typing_may_wait(&self) -> bool {
        // (only a run bound to a field already: the companion checks the
        // piece against that field - the first piece after a tap binds to
        // whatever field has the focus when it lands, which could be
        // another app's by then; review 0.2.2 release, R-3)
        if self.fast.is_none() && self.can_control() && self.info.focus && self.run_field.is_some()
        {
            return true;
        }
        let seen = self
            .own_checked
            .as_ref()
            .filter(|l| l.fresh(true))
            .and_then(|l| l.seen.as_ref());
        matches!((&self.run_app, seen), (Some(a), Some(b)) if a == b && !a.is_empty())
    }

    /// The display's pixels for a fraction of the picture.
    fn to_display(&self, fx: f32, fy: f32) -> (u32, u32) {
        let (fw, fh) = self.frame_size_now();
        let (mut dw, mut dh) = self.display.unwrap_or((fw, fh));
        // (the display as read may be in the other orientation than now)
        if (dw > dh) != (fw > fh) {
            std::mem::swap(&mut dw, &mut dh);
        }
        let x = (fx.clamp(0.0, 1.0) * dw as f32).min(dw.saturating_sub(1) as f32);
        let y = (fy.clamp(0.0, 1.0) * dh as f32).min(dh.saturating_sub(1) as f32);
        (x as u32, y as u32)
    }

    fn frame_size_now(&self) -> (u32, u32) {
        self.media.size().or(self.display).unwrap_or((1080, 1920))
    }

    fn can_control(&self) -> bool {
        self.control.as_ref().is_some_and(Session::is_open)
            && self.info.control
            && self.info.accessibility
    }

    /// Whether `adb shell input` may steer the phone now: no usable
    /// companion, the user's explicit choice, or the companion's control
    /// switch on (the phone's consent).
    fn input_by_adb(&self) -> bool {
        self.adb_input || self.adb_chosen
    }

    /// Whether keys may go (they go through ADB: the companion has none).
    /// With the companion, only on its switch read within the last
    /// [`SWITCH_FRESH`] (review 3, N3-M1: the phone's user may have turned
    /// control off mid-session; [`Supervisor::refresh_switches`] reads it).
    fn keys_allowed(&self) -> bool {
        self.input_by_adb()
            || (self.control.as_ref().is_some_and(Session::is_open)
                && self.info.control
                && self.switches_at.is_some_and(|t| t.elapsed() < SWITCH_FRESH))
    }

    /// The phone's switches, read again (`status`) unless read within
    /// [`SWITCH_FRESH`]: before keys, which go through ADB and which the
    /// companion therefore never sees. A failed read leaves keys off.
    fn refresh_switches(&mut self) {
        if self.input_by_adb() || self.switches_at.is_some_and(|t| t.elapsed() < SWITCH_FRESH) {
            return;
        }
        self.read_switches();
    }

    /// The phone's switches read now (`status`), whatever way input goes.
    fn read_switches(&mut self) {
        let Some(c) = self.control.as_ref().filter(|c| c.is_open()) else {
            return;
        };
        match c.call("status", serde_json::json!({}), Duration::from_secs(2)) {
            Ok(v) => {
                self.apply_optins(v.get("optins"));
                self.switches_at = Some(Instant::now());
            }
            Err(_) => self.switches_at = None,
        }
    }

    /// The switches as the companion said them (status, an event, a
    /// refusal): the view is told when they changed.
    fn apply_optins(&mut self, optins: Option<&serde_json::Value>) {
        let Some(o) = optins else { return };
        let b = |k: &str, was: bool| o.get(k).and_then(|v| v.as_bool()).unwrap_or(was);
        let before = self.info.clone();
        self.info.screen = b("screen", self.info.screen);
        self.info.control = b("control", self.info.control);
        self.info.clipboard = b("clipboard", self.info.clipboard);
        self.info.clipboard_read = b("clipboard_read", self.info.clipboard_read);
        self.info.share = b("share", self.info.share);
        self.info.notifications = b("notifications", self.info.notifications);
        self.info.keep_awake = b("keep_awake", self.info.keep_awake);
        self.info.chat_copy = b("chat_copy", self.info.chat_copy);
        if self.info.keep_awake != before.keep_awake {
            // (switched off: the companion let the lock go; on: asked for
            // at the next tick, not after AWAKE_RENEW)
            self.awake_at = None;
        }
        if self.info != before {
            self.emit(LinkEvent::Info(self.info.clone()));
        }
    }

    /// A refusal for a switch that is off: noted at once (N3-M1).
    fn note_refusal(&mut self, e: &CError) {
        if let CError::Remote { code, data, .. } = e
            && code == "opt_in_required"
            && let Some(name) = data.get("optin").and_then(|v| v.as_str())
        {
            self.apply_optins(Some(&serde_json::json!({ name: false })));
            if let Some(known) = setup::SWITCHES.iter().find(|s| **s == name) {
                self.switch_off(known);
            }
        }
    }

    /// Said to the view: refused because `switch` is off on the phone (it
    /// offers to open the switch there). Only with the companion: without
    /// it there is no switch.
    fn switch_off(&mut self, switch: &'static str) {
        if self.info.companion {
            self.emit(LinkEvent::SwitchOff(switch));
        }
    }

    /// The companion's screen at `switch`, for the phone's user to tap.
    fn show_switch(&mut self, switch: &'static str) -> Result<String, String> {
        let Some(inst) = self.inst.clone().filter(|_| self.info.companion) else {
            return Err(
                "the phone's switches are in the companion app, which is not connected".into(),
            );
        };
        if !self.info.show_optin {
            return Err(
                "this companion can't open its switches: open the companion app on the phone and turn the switch on there".into(),
            );
        }
        setup::show_optin(&self.dev, &inst, switch).map_err(|e| e.to_string())?;
        Ok("opened in the companion app on the phone: turn the switch on there (what was refused is not done by itself - do it again then)".into())
    }

    /// Why something that needs the companion's session can't go: the
    /// reason there is none (an unknown release, not installed, ...), not
    /// a bare "needs the companion" (the user's U1).
    fn needs_session(&self, what: &str) -> String {
        // (the fast mode chosen by hand has no companion session at all:
        // waiting does not help)
        if (self.fast.is_some() || self.opts.fast)
            && self.control.is_none()
            && self.no_session.is_none()
        {
            return format!(
                "{what} needs the companion, and the fast mode runs without it: click \"Leave the fast mode\", then try again"
            );
        }
        let why = match (&self.control, &self.no_session) {
            (Some(c), _) if !c.is_open() => {
                "the connection to the companion ended - stop and start the live view".to_owned()
            }
            (_, Some(why)) => why.clone(),
            (None, None) => {
                "it is not connected yet - wait a moment, or start the live view".into()
            }
            (Some(_), None) => "it does not answer".into(),
        };
        format!("{what} needs the companion: {why}")
    }

    /// Whether the companion's own screen is in front for a touch, from a
    /// look ended within [`OWN_LOOK_FRESH`] (the front watch's, or one made
    /// for a tap or a key) - None when there is none yet: never waited for
    /// here. The watch is asked to keep looking.
    fn touch_look(&mut self) -> Option<bool> {
        let via = self
            .control
            .as_ref()
            .filter(|c| c.is_open() && self.info.foreground)
            .map(Session::caller);
        let w = self
            .front_watch
            .get_or_insert_with(|| FrontWatch::start(&self.jobs, self.dev.clone(), &self.cancel));
        w.ask(via);
        w.want(FRONT_WATCH_FOR);
        let look = [w.latest(), self.own_checked.clone()]
            .into_iter()
            .flatten()
            .filter(|l| l.ended.elapsed() < OWN_LOOK_FRESH)
            .max_by_key(|l| l.ended)?;
        self.touch_verdict = Some((look.started, look.by_companion));
        // (a look that did not read: not known - the touch is not done)
        let p = look
            .seen
            .or_else(|| (!self.foreground.is_empty()).then(|| self.foreground.clone()));
        self.front_unknown = p.is_none();
        Some(p.is_none_or(|p| p == setup::PACKAGE || p == setup::DEBUG_PACKAGE))
    }

    /// A held touch, once a fresh look is here: refused (and what came
    /// behind it from the same stroke goes nowhere) on the companion's own
    /// screen, else done with everything held behind it, in order. Without
    /// a look within [`TOUCH_LOOK_WAIT`] it is not done, said.
    fn release_touch(&mut self) {
        let Some(since) = self.held_since else {
            return;
        };
        let verdict = self.touch_look();
        if verdict.is_none() && since.elapsed() < TOUCH_LOOK_WAIT {
            return;
        }
        self.held_since = None;
        let look = self.touch_verdict.take().filter(|_| verdict.is_some());
        let mut held = std::mem::take(&mut self.held).into_iter();
        // (the touch's down first)
        let Some((at, down)) = held.next() else {
            return;
        };
        let now = Instant::now();
        let credit = |a: Instant, c: &Cmd2| hold_credit(now, since, at, a, c, look);
        match verdict {
            Some(false) => {
                let k = credit(at, &down);
                self.cmd_after_look(at, down, k)
            }
            Some(true) => {
                self.hold_run();
                self.emit(LinkEvent::Done(
                    "Touch".into(),
                    Err(self.own_words().into()),
                ));
            }
            None => {
                self.hold_run();
                self.emit(LinkEvent::Done(
                    "Touch".into(),
                    Err(format!(
                        "the window in front could not be looked at in time - not done: {HELD_AFTER}"
                    )),
                ));
            }
        }
        // (the rest as it came: a refused down's moves and up go nowhere -
        // their down was never done)
        for (a, c) in held {
            let k = credit(a, &c);
            self.cmd_at_after(a, c, k);
        }
    }

    /// Whether the companion's own screen is in front (its switches): the
    /// computer never taps, types or presses keys there - those switches
    /// are turned on by the phone's user, on the phone (012-security L4).
    ///
    /// `typing`: a piece of an ongoing typing run (it can't open another
    /// screen - a tap, Back or Tab would have ended the run): a look by
    /// `dumpsys` begun within [`OWN_LOOK_TYPING`] will do. Anything else
    /// takes a look ended within [`OWN_LOOK_FRESH`], as before.
    /// Why input was refused by the last look: the companion's own screen,
    /// or a window in front not known.
    fn own_words(&self) -> &'static str {
        if self.front_unknown {
            FRONT_UNKNOWN
        } else {
            OWN_SCREEN
        }
    }

    fn own_screen(&mut self, typing: bool) -> bool {
        if let Some(l) = &self.own_checked
            && l.fresh(typing)
        {
            return l.own;
        }
        // (the window in front, never input.focus: that is the typing
        // run's own binding to its field)
        let started = Instant::now();
        let p = match self.control.as_ref().filter(|c| c.is_open()) {
            Some(c) if self.info.foreground => remote::foreground(c).ok(),
            _ => None,
        };
        // (no companion session that says it - ADB input, a companion
        // without window.foreground, an answer that did not come: the
        // window in front as `dumpsys window windows` says - looked at
        // ahead by the front watch while the user steers the phone, else
        // here on the link's thread - 012-confirmation N3)
        let by_companion = p.is_some();
        let (seen, started, ended) = match p {
            Some(p) => (Some(p), started, Instant::now()),
            None => self.adb_front(typing),
        };
        // (a look that did not come: the last one that did - the link's or
        // the front watch's - begun within a typing run's window, else not
        // known, and nothing goes: L-2)
        let recent = if typing {
            LOOK_KEPT
        } else {
            ADB_FRONT_WATCH_TIMEOUT
        };
        let watched = self.front_watch.as_ref().and_then(FrontWatch::latest);
        let before = [self.own_checked.clone(), watched]
            .into_iter()
            .flatten()
            .filter(|l| l.seen.is_some() && l.started.elapsed() < recent)
            .max_by_key(|l| l.ended);
        // (what was decided is kept with the times of the look it was
        // decided by: a stand-in's verdict is never reused for longer than
        // that look's own age allows - its bound is LOOK_KEPT, not more:
        // review 0.2.2 confirmation, L-d)
        let (known, started, ended, by_companion) = match (&seen, &before) {
            (Some(p), _) => (Some(p.clone()), started, ended, by_companion),
            (None, Some(b)) => (b.seen.clone(), b.started, b.ended, b.by_companion),
            (None, None) => (
                (!self.foreground.is_empty()).then(|| self.foreground.clone()),
                started,
                ended,
                by_companion,
            ),
        };
        let own = match &known {
            Some(p) => p == setup::PACKAGE || p == setup::DEBUG_PACKAGE,
            None => true,
        };
        self.front_unknown = known.is_none();
        self.own_checked = Some(OwnLook {
            started,
            ended,
            own,
            seen: if before.is_some() && seen.is_none() {
                known
            } else {
                seen
            },
            by_companion,
        });
        own
    }

    /// The window in front by `dumpsys`: the front watch's look when it is
    /// fresh enough ([`OwnLook::fresh`]), else one made now (and the watch
    /// asked to keep looking while the user steers the phone).
    fn adb_front(&mut self, typing: bool) -> (Option<String>, Instant, Instant) {
        let w = self
            .front_watch
            .get_or_insert_with(|| FrontWatch::start(&self.jobs, self.dev.clone(), &self.cancel));
        w.want(FRONT_WATCH_FOR);
        if let Some(l) = w.latest()
            && l.fresh(typing)
        {
            return (l.seen, l.started, l.ended);
        }
        let started = Instant::now();
        let seen = adb_foreground(&self.dev, ADB_FRONT_TIMEOUT);
        let ended = Instant::now();
        w.put(OwnLook {
            started,
            ended,
            own: false,
            seen: seen.clone(),
            by_companion: false,
        });
        if self.adb_looks.len() >= 8 {
            self.adb_looks.pop_front();
        }
        self.adb_looks.push_back((started, ended));
        (seen, started, ended)
    }

    /// Why a tap can't go: the companion is there, its control is not.
    fn no_control(&mut self) -> String {
        if !self.info.control {
            self.switch_off("control");
            "remote control is off in the companion app on the phone".into()
        } else if !self.info.accessibility {
            "remote control needs the companion's accessibility service on the phone".into()
        } else {
            // (both on: the switch could not be read again in time - review
            // 7, N7-L2: never "the service is off" when it isn't)
            "the phone's remote-control switch could not be read again just now: not sent".into()
        }
    }

    /// Input that waited longer than [`INPUT_QUEUE_EXPIRY`] (behind a slow call)
    /// or comes while the picture is stale is dropped and said - never
    /// done later on whatever the screen shows by then (chaos BUG-15).
    fn cmd_at(&mut self, at: Instant, c: Cmd2) {
        self.cmd_at_after(at, c, Duration::ZERO);
    }

    /// [`Supervisor::cmd_at`] for input that was held *credit* for a look
    /// (the phone's time, not counted as its wait - C-1).
    fn cmd_at_after(&mut self, at: Instant, c: Cmd2, credit: Duration) {
        // a keyboard report (the HID keyboard) that waited past the limit
        // with keys down: its keys are let go instead - never pressed late
        // on whatever the screen shows by then; a release always goes
        // (review 0.2.2 release, L-3)
        let c = match c {
            Cmd2::Hid(HidCmd::Report(r))
                if r.iter().any(|b| *b != 0)
                    && at.elapsed()
                        > buddy_adb::ctl::stretch(
                            INPUT_QUEUE_EXPIRY,
                            buddy_adb::ctl::link_factor(&self.key.serial),
                        ) =>
            {
                self.emit(LinkEvent::Done(
                    "Keyboard".into(),
                    Err(format!(
                        "dropped: a key waited {} ms for the phone - let go instead, never pressed late",
                        at.elapsed().as_millis()
                    )),
                ));
                Cmd2::Hid(HidCmd::Report([0; crate::hid::KEYBOARD_REPORT]))
            }
            c => c,
        };
        // (behind a held touch: nothing overtakes it)
        if self.held_since.is_some() {
            self.held.push((at, c));
            return;
        }
        // a touch as it happens (the fast mode, the companion's
        // input.touch) goes nowhere near the companion's own screen either
        // (012-security L4) - looked at ahead by the front watch, never
        // waited for on this thread: a stroke whose look is not fresh
        // waits, with everything after it, until one is (release_touch)
        if let Cmd2::Touch(TouchPhase::Down, ..) = c {
            match self.touch_look() {
                Some(true) => {
                    // (a touch not done chose nothing: typing after it is
                    // held - L-5)
                    self.hold_run();
                    self.emit(LinkEvent::Done(
                        "Touch".into(),
                        Err(self.own_words().into()),
                    ));
                    return;
                }
                Some(false) => {}
                None => {
                    self.held_since = Some(Instant::now());
                    self.held.push((at, c));
                    return;
                }
            }
        }
        self.cmd_after_look(at, c, credit);
    }

    /// [`Supervisor::cmd_at`] once a touch's look said yes.
    fn cmd_after_look(&mut self, at: Instant, c: Cmd2, credit: Duration) {
        let began = Instant::now();
        // (nothing the computer types, taps or presses reaches the
        // companion's own switches: 012-security L4)
        let checked = matches!(
            c,
            Cmd2::Tap(..)
                | Cmd2::LongPress(..)
                | Cmd2::Swipe(..)
                | Cmd2::Key(_)
                | Cmd2::Keys(..)
                | Cmd2::Text(_)
                | Cmd2::Paste(_)
                | Cmd2::Enter { .. }
        );
        let own =
            checked && self.own_screen(c.is_typing() && self.run_app.is_some() && !self.run_broken);
        if own {
            let what = c.input_name().unwrap_or("Input");
            if c.is_typing() || c.ends_run() {
                self.hold_run();
            }
            self.emit(LinkEvent::Done(what.into(), Err(self.own_words().into())));
            return;
        }
        let typing = c.is_typing();
        let mut waited = Duration::ZERO;
        if let Some(what) = c.input_name() {
            // (its wait here, less the time the link spent on its own
            // looks by `dumpsys` meanwhile - this input's and those of the
            // input before it: a slow phone's look takes up to
            // ADB_FRONT_TIMEOUT, the input is done right after the look
            // that let it go - and its wait behind a held touch's look
            // (hold_credit); together at most ADB_FRONT_TIMEOUT (input_age:
            // 2.5 s, a piece bound to its field 5 s + 1.5 s) - review 0.2.2
            // confirmation, C-1, C2-2, C3-2. `dumpsys` is credited because
            // without it a slow phone loses the typing after every click
            // (C-1), not because it is fresher: it samples at some unknown
            // point too, so on such a phone the first typing after a click
            // can go up to 2.5 s late, possibly into an app that came to
            // the front in between (C3-1). The companion's own look is never
            // taken off - C2-1. Where the companion's look failed (or it has
            // none) and `dumpsys` was asked instead, that `dumpsys` look is
            // taken off as for ADB input: typing through the companion then
            // can go up to 2.5 s late into the field in front, as ADB
            // input's does - C2-3)
            waited = input_age(at.elapsed(), self.adb_look_time(at), credit);
            // (typing may wait longer where it can only land where it
            // began - TYPING_QUEUE_EXPIRY; everything else: BUG-15's limit)
            let limit = buddy_adb::ctl::stretch(
                if typing && !self.run_broken && self.typing_may_wait() {
                    TYPING_QUEUE_EXPIRY
                } else {
                    INPUT_QUEUE_EXPIRY
                },
                buddy_adb::ctl::link_factor(&self.key.serial),
            );
            let why = if self.stale {
                Some("input paused: the phone does not answer - not done".to_owned())
            } else if waited > limit {
                Some(format!(
                    "dropped: it waited {} ms for the phone - input is never done late",
                    waited.as_millis()
                ))
            } else {
                None
            };
            if let Some(why) = why {
                // a dropped piece of typing (or its Enter, or an editing
                // key) is a hole in the message: the rest is not typed and
                // Enter is held, as after a refusal (review 5, N5-M2). A
                // dropped tap (or Back, Home, ...) chose a field or a
                // screen the phone never got: typing after it would go to
                // the one before - held too, until the user clicks again
                let why = if typing {
                    self.hold_run();
                    format!("{why}: {HELD}")
                } else if c.ends_run() {
                    self.hold_run();
                    format!("{why}: {HELD_AFTER}")
                } else {
                    why
                };
                self.emit(LinkEvent::Done(what.into(), Err(why)));
                return;
            }
        }
        let held = self.run_broken;
        let named = c.input_name().is_some();
        let checked = Instant::now();
        self.cmd(c);
        if named {
            // (for the view's "input to picture" by stage)
            self.media.input_marks.push(crate::media::InputMark {
                made: at,
                began,
                checked,
                done: Instant::now(),
            });
        }
        if typing && !held && !self.run_broken {
            self.typing_last = Some((Instant::now(), waited));
            // (the run's app: what was in front at its first piece)
            if self.run_app.is_none() {
                self.run_app = self
                    .own_checked
                    .as_ref()
                    .and_then(|l| l.seen.clone())
                    .filter(|a| !a.is_empty());
            }
        }
    }

    /// How long the link's own looks by `dumpsys` took since *at*.
    fn adb_look_time(&self, at: Instant) -> Duration {
        self.adb_looks
            .iter()
            .map(|(a, b)| b.saturating_duration_since((*a).max(at)))
            .sum()
    }

    fn cmd(&mut self, c: Cmd2) {
        let typing = c.is_typing();
        // (keys and the global actions may go through ADB: the phone's
        // switch is read first)
        if matches!(
            c,
            Cmd2::Key(_) | Cmd2::Keys(..) | Cmd2::Global(_) | Cmd2::Paste(_)
        ) {
            self.refresh_switches();
        }
        // the user chooses a field or a screen (a tap, a swipe, an app,
        // Back/Home/Recents, Tab): a new typing run begins with the next
        // text - bound to the field then. Editing keys (Backspace, the
        // arrows, ...) choose nothing: they never end a run, and never
        // release a held Enter (review 5, N5-M1)
        let ends = c.ends_run();
        if ends {
            self.end_run();
        }
        // (the fast mode's typing is held too: after a dropped piece or tap
        // the rest of the run and its Enter go nowhere - review 0.2.2
        // release, M-2)
        if typing && self.run_broken && self.fast.is_some() && fast_handles(&c) {
            return;
        }
        let (what, r): (String, Result<String, String>) = match c {
            c if self.fast.is_some() && fast_handles(&c) => self.fast_cmd(c),
            Cmd2::Hid(_) => (
                "Keyboard".into(),
                Err("a keyboard or gamepad as a real one needs the fast mode".into()),
            ),
            Cmd2::Touch(phase, x, y) => ("Touch".into(), self.touch(phase, x, y)),
            Cmd2::Tap(x, y) => {
                let (x, y) = self.to_display(x, y);
                ("Tap".into(), self.gesture_tap(x, y))
            }
            Cmd2::LongPress(x, y, ms) => {
                let (x, y) = self.to_display(x, y);
                ("Long press".into(), self.gesture_long(x, y, ms))
            }
            Cmd2::Swipe(pts, ms) => {
                let pts: Vec<(u32, u32)> =
                    pts.iter().map(|&(x, y)| self.to_display(x, y)).collect();
                ("Swipe".into(), self.gesture_swipe(&pts, ms))
            }
            Cmd2::Key(code) if editing_key(code) && self.checked_run() => {
                ("Key".into(), self.edit_key(code, 1))
            }
            Cmd2::Keys(code, n) if editing_key(code) && self.checked_run() => {
                ("Key".into(), self.edit_key(code, n))
            }
            Cmd2::Keys(code, n) => (
                "Key".into(),
                if self.keys_allowed() {
                    let codes: Vec<String> = (0..n.clamp(1, MAX_REPEAT))
                        .map(|_| code.to_string())
                        .collect();
                    let mut argv = vec!["keyevent"];
                    argv.extend(codes.iter().map(String::as_str));
                    adb_input(&self.dev, &argv)
                } else {
                    Err(self.no_control())
                },
            ),
            Cmd2::Key(code) => (
                "Key".into(),
                // (keys steer the phone as taps do: only with its consent -
                // the control switch on - or without a usable companion, or
                // by the user's explicit "control over ADB")
                if self.keys_allowed() {
                    adb_input(&self.dev, &["keyevent", &code.to_string()])
                } else {
                    Err(self.no_control())
                },
            ),
            Cmd2::AdbControl(on) => {
                self.adb_chosen = on;
                self.emit(LinkEvent::AdbControl(on));
                return;
            }
            Cmd2::Global(action) => {
                let r = if self.can_control() {
                    let r = remote::global(self.control.as_ref().unwrap(), action);
                    if let Err(e) = &r {
                        self.note_refusal(e);
                    }
                    r.map_err(|e| e.to_string())
                } else {
                    // (a key, as the hardware buttons: never the power key
                    // for the power dialog - that turns the screen off -
                    // and only where keys are allowed at all)
                    match global_key(action) {
                        Some(_) if !self.keys_allowed() => Err(self.no_control()),
                        Some(k) => adb_input(&self.dev, &["keyevent", &k.to_string()]).map(|_| ()),
                        None => Err(format!("{action} needs the companion's remote control")),
                    }
                };
                (action.to_owned(), r.map(|_| String::new()))
            }
            Cmd2::Text(t) => ("Typing".into(), self.type_text(&t)),
            Cmd2::Paste(t) => ("Paste".into(), self.paste(&t)),
            Cmd2::ClipboardSet(t) => ("Phone clipboard".into(), self.clipboard(&t)),
            Cmd2::StartRecording(dir, stem) => {
                ("Recording".into(), self.start_recording(dir, &stem))
            }
            Cmd2::StopRecording => {
                self.media.recorder.set(None);
                self.emit(LinkEvent::Recording(None));
                return;
            }
            Cmd2::PhoneRecording(on, into) => {
                ("Phone recording".into(), self.phone_recording(on, into))
            }
            Cmd2::Enter { shift } => ("Enter".into(), self.enter(shift)),
            Cmd2::EnterMap(m) => {
                self.enter_map = m;
                return;
            }
            Cmd2::Share(files, package) => ("Share".into(), self.share(files, package)),
            Cmd2::ClipboardGet(into) => ("Phone clipboard".into(), self.clipboard_get(into)),
            Cmd2::Mirror(on) => ("Notifications".into(), self.mirror_notes(on)),
            Cmd2::KeepAwake(on) => {
                self.opts.keep_awake = on;
                if !on
                    && self.awake_at.take().is_some()
                    && let Some(c) = self.control.as_ref().filter(|c| c.is_open())
                {
                    let _ = remote::keep_awake(c, false);
                }
                self.keep_awake_tick();
                return;
            }
            Cmd2::NoteOpen(key) => ("Open".into(), self.note_open(&key)),
            Cmd2::NoteReply(key, text) => ("Reply".into(), self.note_reply(&key, &text)),
            Cmd2::Launch(package) => ("Open app".into(), self.launch(&package)),
            Cmd2::ShowSwitch(switch) => ("Companion switch".into(), self.show_switch(switch)),
            Cmd2::OpenAccessibility => (
                "Accessibility settings".into(),
                setup::open_accessibility_settings(&self.dev)
                    .map(|_| "opened on the phone".into())
                    .map_err(|e| e.to_string()),
            ),
        };
        // a piece of typing (or its Enter, or an editing key) that failed
        // - refused, an error, nothing done - is a hole in the message:
        // the rest is not typed and Enter is held, as for a dropped one
        // (review 6, N6-M1)
        let r = match r {
            Err(e) if typing => {
                self.hold_run();
                if e.contains("Enter is held") {
                    Err(e)
                } else {
                    Err(format!("{e}: {HELD}"))
                }
            }
            // (a tap, Back, Tab ... that was not done chose nothing: what
            // is typed next would go to the field before - held; review
            // 0.2.2 release, L-5)
            Err(e) if ends => {
                self.hold_run();
                Err(format!("{e}: {HELD_AFTER}"))
            }
            r => r,
        };
        // (quiet when it worked: a tap needs no message)
        if r.is_err() || r.as_ref().is_ok_and(|s| !s.is_empty()) {
            self.emit(LinkEvent::Done(what, r));
        }
    }

    /// Input in the fast mode: to the helper (shell rights), never waiting
    /// for it.
    fn fast_cmd(&mut self, c: Cmd2) -> (String, Result<String, String>) {
        use crate::fastmode::wire::{Control, Touch, frac};
        let what = c.input_name().unwrap_or("Input").to_owned();
        let at = |action: Touch, x: f32, y: f32| Control::Touch {
            action,
            pointer: 0,
            x: frac(x),
            y: frac(y),
            pressure: if action == Touch::Up { 0 } else { u16::MAX },
        };
        let key = |code: u32, meta: u32| {
            [true, false].map(|down| Control::Key {
                down,
                code,
                repeat: 0,
                meta,
            })
        };
        let now = Instant::now();
        let mut msgs: Vec<Control> = Vec::new();
        match c {
            Cmd2::Touch(phase, x, y) => {
                // (a move or an up whose down was let go - late - goes too)
                let action = match phase {
                    TouchPhase::Down => Touch::Down,
                    TouchPhase::Move => Touch::Move,
                    TouchPhase::Up => Touch::Up,
                    TouchPhase::Cancel => Touch::Cancel,
                };
                if phase == TouchPhase::Down {
                    self.touch_down = true;
                } else if !self.touch_down {
                    return (what, Ok(String::new()));
                }
                if matches!(phase, TouchPhase::Up | TouchPhase::Cancel) {
                    self.touch_down = false;
                }
                msgs.push(at(action, x, y));
            }
            Cmd2::Tap(x, y) => {
                msgs.push(at(Touch::Down, x, y));
                msgs.push(at(Touch::Up, x, y));
            }
            Cmd2::LongPress(x, y, ms) => {
                msgs.push(at(Touch::Down, x, y));
                self.timed.push((
                    now + Duration::from_millis(ms.clamp(400, 10_000)),
                    at(Touch::Up, x, y),
                ));
            }
            Cmd2::Swipe(pts, ms) if !pts.is_empty() => {
                msgs.push(at(Touch::Down, pts[0].0, pts[0].1));
                let n = pts.len().max(2) - 1;
                let ms = ms.clamp(1, 10_000);
                for (i, p) in pts.iter().enumerate().skip(1) {
                    let t = now + Duration::from_millis(ms * i as u64 / n as u64);
                    self.timed.push((t, at(Touch::Move, p.0, p.1)));
                }
                let last = pts[pts.len() - 1];
                self.timed.push((
                    now + Duration::from_millis(ms),
                    at(Touch::Up, last.0, last.1),
                ));
            }
            Cmd2::Key(code) => msgs.extend(key(code, 0)),
            Cmd2::Keys(code, n) => {
                for _ in 0..n.clamp(1, MAX_REPEAT) {
                    msgs.extend(key(code, 0));
                }
            }
            Cmd2::Global(action) => match fast_global(action) {
                Some(code) => msgs.extend(key(code, 0)),
                None => {
                    return (what, Err(format!("{action}: not in the fast mode")));
                }
            },
            // (a TEXT carries at most 4096 bytes: longer text in pieces,
            // never cut)
            Cmd2::Text(t) | Cmd2::Paste(t) => {
                msgs.extend(text_chunks(&t, 4096).into_iter().map(Control::Text))
            }
            // (Shift+Enter: META_SHIFT_ON)
            Cmd2::Enter { shift } => msgs.extend(key(66, if shift { 1 } else { 0 })),
            Cmd2::Hid(h) => {
                use crate::hid::{GAMEPAD, GAMEPAD_ID, KEYBOARD, KEYBOARD_ID};
                match h {
                    HidCmd::Keyboard(true) => msgs.push(Control::HidOpen {
                        id: KEYBOARD_ID,
                        kind: KEYBOARD,
                    }),
                    HidCmd::Keyboard(false) => msgs.push(Control::HidClose(KEYBOARD_ID)),
                    HidCmd::Report(r) => msgs.push(Control::HidInput {
                        id: KEYBOARD_ID,
                        report: r.to_vec(),
                    }),
                    HidCmd::Gamepad(on) => {
                        self.want_pad = on;
                        if on {
                            msgs.push(Control::HidOpen {
                                id: GAMEPAD_ID,
                                kind: GAMEPAD,
                            });
                        } else {
                            self.stop_pad();
                            msgs.push(Control::HidClose(GAMEPAD_ID));
                        }
                    }
                }
                // (quiet: a key needs no message)
                let fs = self.fast.as_ref().unwrap();
                return if msgs.iter().all(|m| fs.send(m)) {
                    (what, Ok(String::new()))
                } else {
                    (
                        what,
                        Err("the fast mode's helper is behind: not done".into()),
                    )
                };
            }
            _ => {}
        }
        let fs = self.fast.as_ref().unwrap();
        if msgs.iter().all(|m| fs.send(m)) {
            (what, Ok(String::new()))
        } else {
            (
                what,
                Err("the fast mode's helper is behind: not done".into()),
            )
        }
    }

    /// The fast mode's timed messages that are due.
    fn fast_timed(&mut self) {
        let Some(fs) = self.fast.as_ref() else {
            self.timed.clear();
            return;
        };
        let now = Instant::now();
        self.timed.sort_by_key(|(t, _)| *t);
        while self.timed.first().is_some_and(|(t, _)| *t <= now) {
            let (_, m) = self.timed.remove(0);
            fs.send(&m);
        }
    }

    /// A touch as it happens: the companion's input.touch (its capability);
    /// over ADB a tap or a swipe made of it once it is up.
    fn touch(&mut self, phase: TouchPhase, fx: f32, fy: f32) -> Result<String, String> {
        if phase == TouchPhase::Down {
            self.touch_from = Some((fx, fy, Instant::now()));
            self.touch_down = true;
        } else if !self.touch_down {
            // (its down was let go - late, refused): nothing half-done
            return Ok(String::new());
        }
        if matches!(phase, TouchPhase::Up | TouchPhase::Cancel) {
            self.touch_down = false;
        }
        if self.can_control() && self.info.touch {
            let (x, y) = self.to_display(fx, fy);
            let action = match phase {
                TouchPhase::Down => "down",
                TouchPhase::Move => "move",
                TouchPhase::Up => "up",
                TouchPhase::Cancel => "cancel",
            };
            let r = remote::touch(self.control.as_ref().unwrap(), action, x, y);
            if r.is_err() {
                self.touch_down = false;
            }
            self.via_companion(r)?;
            return Ok(String::new());
        }
        if !self.input_by_adb() {
            self.touch_down = false;
            return Err(self.no_control());
        }
        if phase != TouchPhase::Up {
            return Ok(String::new());
        }
        let Some((x0, y0, t0)) = self.touch_from.take() else {
            return Ok(String::new());
        };
        let ms = t0.elapsed().as_millis() as u64;
        let (a, b) = (self.to_display(x0, y0), self.to_display(fx, fy));
        if (fx - x0).abs().max((fy - y0).abs()) < 0.015 {
            if ms >= 500 {
                self.gesture_long(a.0, a.1, ms)
            } else {
                self.gesture_tap(a.0, a.1)
            }
        } else {
            self.gesture_swipe(&[a, b], ms.clamp(50, 3000))
        }
    }

    /// A companion call's result; a refusal for a switch is noted.
    fn via_companion(&mut self, r: Result<(), CError>) -> Result<(), String> {
        if let Err(e) = &r {
            self.note_refusal(e);
        }
        r.map_err(|e| e.to_string())
    }

    fn gesture_tap(&mut self, x: u32, y: u32) -> Result<String, String> {
        if self.can_control() {
            let r = remote::tap(self.control.as_ref().unwrap(), x, y);
            self.via_companion(r)?;
        } else if self.input_by_adb() {
            adb_input(&self.dev, &["tap", &x.to_string(), &y.to_string()])?;
        } else {
            return Err(self.no_control());
        }
        Ok(String::new())
    }

    fn gesture_long(&mut self, x: u32, y: u32, ms: u64) -> Result<String, String> {
        if self.can_control() {
            let r = remote::long_press(self.control.as_ref().unwrap(), x, y, ms);
            self.via_companion(r)?;
        } else if !self.input_by_adb() {
            return Err(self.no_control());
        } else {
            let (xs, ys, ms) = (
                x.to_string(),
                y.to_string(),
                ms.clamp(400, 10_000).to_string(),
            );
            adb_input(&self.dev, &["swipe", &xs, &ys, &xs, &ys, &ms])?;
        }
        Ok(String::new())
    }

    fn gesture_swipe(&mut self, pts: &[(u32, u32)], ms: u64) -> Result<String, String> {
        if pts.len() < 2 {
            return Ok(String::new());
        }
        if self.can_control() {
            let r = remote::swipe(self.control.as_ref().unwrap(), pts, ms);
            self.via_companion(r)?;
        } else if !self.input_by_adb() {
            return Err(self.no_control());
        } else {
            let (a, b) = (pts[0], pts[pts.len() - 1]);
            adb_input(
                &self.dev,
                &[
                    "swipe",
                    &a.0.to_string(),
                    &a.1.to_string(),
                    &b.0.to_string(),
                    &b.1.to_string(),
                    &ms.clamp(1, 10_000).to_string(),
                ],
            )?;
        }
        Ok(String::new())
    }

    /// A typing run ends: the next text binds to the field focused then.
    fn end_run(&mut self) {
        self.run_field = None;
        self.run_broken = false;
        self.run_app = None;
        wipe(&mut self.run_password);
    }

    /// The field this typing run is bound to (taken at its first piece).
    fn run_target(&mut self) -> Result<remote::Field, String> {
        if let Some(f) = &self.run_field {
            return Ok(f.clone());
        }
        let f = remote::focus(self.control.as_ref().unwrap()).map_err(|e| e.to_string())?;
        let Some(f) = f else {
            return Err("no text field has the focus on the phone: tap into one first".into());
        };
        self.seen_foreground(&f.package);
        self.run_field = Some(f.clone());
        // (said where the chat can't be told apart: review 5, N5-L4)
        if matches!(
            f.conversation,
            remote::Conversation::Window | remote::Conversation::None
        ) {
            self.emit(LinkEvent::Done("Typing".into(), Ok(WEAK_CHAT.into())));
        }
        Ok(f)
    }

    /// A refusal for this run: the rest of it (and its Enter) is dropped
    /// until the user acts on the view again, and that is said once.
    fn break_run(&mut self) -> String {
        self.hold_run();
        format!("the phone's focus moved to another field or chat: {HELD}")
    }

    /// The rest of this run is dropped and its Enter held, until the user
    /// chooses a field again ([`Cmd2::ends_run`]).
    fn hold_run(&mut self) {
        self.run_broken = true;
        wipe(&mut self.run_password);
    }

    /// Typing is checked against a run's field (and one is bound or held).
    fn checked_run(&self) -> bool {
        self.can_control() && self.info.focus && (self.run_field.is_some() || self.run_broken)
    }

    /// An editing key inside a checked typing run (review 5, N5-M1): it
    /// goes only while the run's field (and chat) still has the focus -
    /// checked by the companion right before the key - and never after a
    /// refusal. In a password field (set whole from here) Backspace takes
    /// the last character off and sets the field again (N5-L1).
    fn edit_key(&mut self, code: u32, n: u32) -> Result<String, String> {
        let n = n.clamp(1, MAX_REPEAT);
        if self.run_broken {
            return Err(format!("the key was not sent: {HELD}"));
        }
        let Some(f) = self.run_field.clone() else {
            return Err("no typing run".into());
        };
        let c = self.control.as_ref().unwrap();
        if f.password {
            if code != KEY_BACKSPACE {
                return Err(
                    "in a password field only Backspace goes from the computer (the field is set whole from here)"
                        .into(),
                );
            }
            let kept = self.run_password.chars().count();
            if kept > n as usize {
                let whole: String = self.run_password.chars().take(kept - n as usize).collect();
                return match remote::text_set_in(c, &whole, &f.name) {
                    Ok(()) => {
                        wipe(&mut self.run_password);
                        self.run_password = whole;
                        Ok(String::new())
                    }
                    Err(CError::Remote { code, .. }) if code == "focus_changed" => {
                        Err(self.break_run())
                    }
                    Err(e) => {
                        self.note_refusal(&e);
                        Err(e.to_string())
                    }
                };
            }
            // (the field emptied: below, as a key, checked)
        }
        // the companion makes the edit itself, after its check, in one
        // call: no gap between the check and the key (review 6, N6-L2)
        if let Some(name) = key_name(code).filter(|_| self.info.key && !f.password) {
            return match remote::key_in(c, &f.name, name, n) {
                Ok(()) => Ok(String::new()),
                Err(CError::Remote { code, .. }) if code == "focus_changed" => {
                    Err(self.break_run())
                }
                Err(e) => {
                    self.note_refusal(&e);
                    Err(e.to_string())
                }
            };
        }
        let codes: Vec<String> = (0..n).map(|_| code.to_string()).collect();
        let mut argv = vec!["keyevent"];
        argv.extend(codes.iter().map(String::as_str));
        if !self.info.check {
            // (no way to check it: the key goes, the run is held - nothing
            // more is typed and Enter waits for a click)
            self.hold_run();
            self.refresh_switches();
            let sent = if self.keys_allowed() {
                adb_input(&self.dev, &argv)
            } else {
                Err(self.no_control())
            };
            sent?;
            return Err(format!(
                "this companion can't check a key against the typing's field: {HELD}"
            ));
        }
        // (an older companion: checked, then the key by ADB - the gap is one
        // `adb shell input` call)
        match remote::check_in(c, &f.name) {
            Ok(()) => {}
            Err(CError::Remote { code, .. }) if code == "focus_changed" => {
                return Err(self.break_run());
            }
            Err(e) => {
                self.note_refusal(&e);
                return Err(e.to_string());
            }
        }
        // (read again right before the key: the check may have taken until
        // the last read is stale - review 7, N7-L2)
        self.refresh_switches();
        if !self.keys_allowed() {
            return Err(self.no_control());
        }
        adb_input(&self.dev, &argv)?;
        if f.password {
            wipe(&mut self.run_password);
        }
        Ok(String::new())
    }

    fn type_text(&mut self, t: &str) -> Result<String, String> {
        // (a held run - a refusal or a dropped piece: nothing more is
        // typed until the user chooses a field again)
        if self.run_broken {
            return Ok(String::new());
        }
        if self.can_control() {
            if self.info.focus {
                // (review 4, N4-M1) bound to the field the typing began in:
                // never continued in another field or chat
                if self.run_broken {
                    return Ok(String::new());
                }
                let f = self.run_target()?;
                let r = if f.password {
                    // a password field: only ever set whole, through the
                    // companion - never `adb input`, never the clipboard
                    // (N4-L1)
                    let mut whole = self.run_password.clone();
                    whole.push_str(t);
                    let r = remote::text_set_in(self.control.as_ref().unwrap(), &whole, &f.name);
                    if r.is_ok() {
                        wipe(&mut self.run_password);
                        self.run_password = whole;
                    }
                    r
                } else {
                    remote::text_into(self.control.as_ref().unwrap(), t, &f.name)
                };
                return match r {
                    Ok(()) => Ok(String::new()),
                    Err(CError::Remote { code, .. }) if code == "focus_changed" => {
                        Err(self.break_run())
                    }
                    Err(e) => {
                        self.note_refusal(&e);
                        Err(e.to_string())
                    }
                };
            }
            match remote::text(self.control.as_ref().unwrap(), t, true) {
                Ok(()) => return Ok(String::new()),
                // a password field takes no "append": never typed as keys
                // or through the clipboard (N4-L1)
                Err(CError::Remote { code, data, .. })
                    if code == "bad_request"
                        && data.get("field").and_then(|f| f.as_str()) == Some("mode") =>
                {
                    return Err(
                        "this is a password field: it is not typed from the computer with this companion - type it on the phone".into(),
                    );
                }
                Err(e) => return Err(e.to_string()),
            }
        } else if !self.input_by_adb() {
            return Err(self.no_control());
        }
        self.type_by_keys(t)
    }

    /// Text as keys (`adb shell input`): plain ASCII as `input text` (see
    /// [`input_text_args`]), a line break as Enter, every other character
    /// through the phone's clipboard and paste (with its switch) - else the
    /// whole piece is refused.
    fn type_by_keys(&mut self, t: &str) -> Result<String, String> {
        self.refresh_switches();
        if !self.keys_allowed() {
            return Err(self.no_control());
        }
        let runs = text_runs(t);
        // the whole piece can go this way, or none of it goes (review 6,
        // N6-M1: never "sch" of "schöne" and then Enter)
        let clip = self
            .control
            .as_ref()
            .is_some_and(|s| s.is_open() && self.info.clipboard);
        if !clip && runs.iter().any(|r| matches!(r, TextRun::Other(_))) {
            return Err("this text has characters beyond plain ASCII, which need the companion (its remote control, or its clipboard switch): none of it was typed".into());
        }
        for run in runs {
            match run {
                TextRun::Ascii(a) => {
                    for arg in input_text_args(&a) {
                        adb_input(&self.dev, &["text", &arg])?;
                    }
                }
                TextRun::NewLine => {
                    adb_input(&self.dev, &["keyevent", "66"])?;
                }
                TextRun::Other(o) => {
                    if !self.control.as_ref().is_some_and(|c| c.is_open()) {
                        return Err(self.needs_session("typing other than plain ASCII"));
                    }
                    let s = self
                        .control
                        .as_ref()
                        .filter(|s| s.is_open() && self.info.clipboard)
                        .ok_or("typing other than plain ASCII needs the companion's remote control (or its clipboard switch)")?;
                    remote::clipboard_set(s, &o).map_err(|e| e.to_string())?;
                    let pasted = adb_input(&self.dev, &["keyevent", "279"]);
                    // (what went through the clipboard does not stay there)
                    if self.info.clipboard_clear {
                        let _ = remote::clipboard_clear(s);
                    }
                    pasted?;
                }
            }
        }
        Ok(String::new())
    }

    /// The app in front, said to the view when it changed.
    fn seen_foreground(&mut self, package: &str) {
        if !package.is_empty() && package != self.foreground {
            self.foreground = package.to_owned();
            self.emit(LinkEvent::Foreground(package.to_owned()));
        }
    }

    /// The app in front now: the focused field's, else the active window's.
    fn front_app(&mut self) -> String {
        let Some(c) = self.control.as_ref().filter(|c| c.is_open()) else {
            return self.foreground.clone();
        };
        let p = if self.info.focus && self.info.control {
            remote::focus(c).ok().flatten().map(|f| f.package)
        } else {
            None
        };
        let p = match p {
            Some(p) if !p.is_empty() => Some(p),
            _ if self.info.foreground && self.info.screen => remote::foreground(c).ok(),
            _ => None,
        };
        if let Some(p) = p {
            self.seen_foreground(&p);
        }
        self.foreground.clone()
    }

    /// Enter in the live view: send or a new line, as the app in front
    /// takes Enter (the user's choice per app, else the app's default).
    /// With the companion's field check, Enter goes to the typing run's
    /// field only - never after a refusal, never by raw ADB (review 4).
    fn enter(&mut self, shift: bool) -> Result<String, String> {
        let checked = self.can_control() && self.info.focus;
        if self.run_broken {
            return Ok(String::new());
        }
        let app = if checked {
            self.run_target()?.package
        } else {
            self.front_app()
        };
        let sends = self
            .enter_map
            .get(&app)
            .copied()
            .or_else(|| crate::messenger::known(&app).map(|m| m.enter_sends))
            .unwrap_or(true);
        match crate::messenger::enter(sends, shift) {
            crate::messenger::EnterIs::NewLine => self.type_text("\n"),
            crate::messenger::EnterIs::Send if checked => {
                let f = self.run_target()?;
                if !self.info.enter {
                    return Err("this companion can't press Enter in the checked field: press send on the phone's picture".into());
                }
                let name = crate::messenger::known(&app)
                    .map(|m| m.name.to_owned())
                    .unwrap_or_else(|| "the app".to_owned());
                match remote::enter_in(self.control.as_ref().unwrap(), &f.name) {
                    // (the companion watched the field: it emptied)
                    Ok(Some(true)) => {
                        // (sent: the next text is a new message, the same
                        // field)
                        wipe(&mut self.run_password);
                        Ok(String::new())
                    }
                    Ok(Some(false)) => Err(not_sent_on_enter(&name)),
                    // (a companion that only pressed the action: 0.2.1 and
                    // older - checked as far as it can be)
                    Ok(None) => {
                        wipe(&mut self.run_password);
                        self.enter_unconfirmed(&f.name, &app, &name)
                    }
                    Err(CError::Remote { code, .. }) if code == "gesture_failed" => {
                        Err(not_sent_on_enter(&name))
                    }
                    Err(CError::Remote { code, .. }) if code == "focus_changed" => {
                        Err(self.break_run())
                    }
                    Err(CError::Remote { code, .. }) if code == "not_implemented" => Err(
                        "Enter can't be checked on this phone (Android 11 needed): press send on the phone's picture"
                            .into(),
                    ),
                    Err(e) => {
                        self.note_refusal(&e);
                        Err(e.to_string())
                    }
                }
            }
            crate::messenger::EnterIs::Send => {
                self.refresh_switches();
                if !self.keys_allowed() {
                    return Err(self.no_control());
                }
                adb_input(&self.dev, &["keyevent", "66"])
            }
        }
    }

    /// Enter went as the field's keyboard action and the companion can't
    /// say whether the app sent (CM-M1: WhatsApp and Telegram may take it
    /// as "done" and only hide the keyboard). What can be checked is: the
    /// field still has the focus (`input.check`) - if it lost it, the app
    /// took Enter for something else and did not send. Otherwise it is
    /// said once per app that the phone can't confirm it: never "sent".
    fn enter_unconfirmed(&mut self, field: &str, app: &str, name: &str) -> Result<String, String> {
        if self.info.check
            && let Some(c) = self.control.as_ref().filter(|c| c.is_open())
        {
            // (the app's answer to the action: a moment)
            thread::sleep(Duration::from_millis(250));
            if let Err(CError::Remote { code, .. }) = remote::check_in(c, field)
                && code == "focus_changed"
            {
                return Err(format!(
                    "{} - its message field lost the focus after Enter",
                    not_sent_on_enter(name)
                ));
            }
        }
        if self.enter_told.insert(app.to_owned()) {
            Ok(format!(
                "Enter went to {name} as its keyboard's action; the phone can't confirm that it sent. If the text is still in the field, {name} did not send: press its send button on the phone's picture (or turn on its own \"Enter is send\")."
            ))
        } else {
            Ok(String::new())
        }
    }

    /// Files into an app's share screen (the user picks the chat there):
    /// pushed into Download (the media store indexes it), then ACTION_SEND
    /// with its content URI, one file after another, on a worker. Needs the
    /// companion's "share" switch.
    fn share(&mut self, files: Vec<PathBuf>, package: String) -> Result<String, String> {
        if !crate::messenger::valid_package(&package) {
            return Err("not an app".into());
        }
        if !self.info.companion || !self.control.as_ref().is_some_and(|c| c.is_open()) {
            return Err(self.needs_session("sharing"));
        }
        if !self.info.share {
            self.switch_off("share");
            return Err("sharing is off on the phone: turn on \"Let the computer share files into apps\" in the companion app".into());
        }
        if files.is_empty() {
            return Ok(String::new());
        }
        let (dev, jobs, key, id, cancel) = (
            self.dev.clone(),
            self.jobs.clone(),
            self.key.clone(),
            self.id,
            self.cancel.clone(),
        );
        let n = files.len();
        self.jobs.spawn("share", move |_| {
            let emit = |ev: LinkEvent| {
                jobs.send(
                    Event::Link {
                        key: key.clone(),
                        link: id,
                        ev,
                    },
                    Some(&cancel),
                );
            };
            clean_shares(&dev, false);
            for f in files {
                let name = f
                    .file_name()
                    .map(|x| x.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let r = share_one(&dev, &f, &package, &cancel);
                emit(LinkEvent::Done(
                    format!("Share {name}"),
                    r.map(|_| {
                        "the app's share screen is open on the phone: pick the chat there".into()
                    }),
                ));
                if cancel.is_cancelled() {
                    break;
                }
            }
        });
        Ok(format!("sending {n} file(s) to the phone…"))
    }

    /// The phone's clipboard to this computer: text into its clipboard, an
    /// image into the folder. Never logged or kept.
    fn clipboard_get(&mut self, into: PathBuf) -> Result<String, String> {
        let (Some(c), Some(inst)) = (
            self.control.as_ref().filter(|c| c.is_open()),
            self.inst.clone(),
        ) else {
            return Err(self.needs_session("reading the phone's clipboard"));
        };
        if !self.info.clipboard_get {
            return Err("this companion can't read the clipboard (revision 4 needed)".into());
        }
        if !self.info.clipboard_read {
            self.switch_off("clipboard_read");
            return Err("reading the clipboard is off on the phone: turn on \"Let the computer read the clipboard\" in the companion app".into());
        }
        // (only the app in front may read it: the shell puts the
        // companion's reader there while the call waits)
        let dev = self.dev.clone();
        let _ = thread::Builder::new()
            .name("buddy-clip".into())
            .spawn(move || {
                thread::sleep(Duration::from_millis(150));
                let _ = setup::ask_clipboard_read(&dev, &inst);
            });
        let r = remote::clipboard_get(c, Duration::from_secs(8));
        match r {
            Ok(remote::Clip::None) => Ok("the phone's clipboard is empty".into()),
            Ok(remote::Clip::Sensitive) => {
                Ok("the phone marks its clipboard sensitive (a password?): not copied".into())
            }
            Ok(remote::Clip::Text(t)) => {
                let n = t.chars().count();
                self.emit(LinkEvent::PhoneClipboard(t));
                Ok(format!("copied to this computer ({n} characters)"))
            }
            Ok(remote::Clip::Image(mime, bytes)) => {
                let ext = match mime.as_str() {
                    "image/jpeg" => "jpg",
                    "image/gif" => "gif",
                    "image/webp" => "webp",
                    _ => "png",
                };
                let p = new_file(&into, "phone-clipboard", ext).map_err(|e| e.to_string())?;
                let mut f = crate::ops::private_create_new(&p)
                    .map_err(|e| format!("{}: {e}", p.display()))?;
                std::io::Write::write_all(&mut f, &bytes)
                    .map_err(|e| format!("{}: {e}", p.display()))?;
                Ok(format!("an image: saved as {}", p.display()))
            }
            Err(CError::Remote { code, .. }) if code == "unavailable" => Err(
                "the phone's clipboard could not be read: unlock the phone and try again".into(),
            ),
            Err(e) => {
                self.note_refusal(&e);
                Err(e.to_string())
            }
        }
    }

    /// The notification mirror on or off (memory only).
    fn mirror_notes(&mut self, on: bool) -> Result<String, String> {
        if !on {
            self.mirror_on = false;
            self.notes.clear();
            if let Some(c) = self.control.as_ref().filter(|c| c.is_open()) {
                let _ = c.call(
                    "unsubscribe",
                    serde_json::json!({"events": ["notification.posted", "notification.removed"]}),
                    Duration::from_secs(5),
                );
            }
            self.emit(LinkEvent::Notes(Vec::new()));
            return Ok(String::new());
        }
        if !self.control.as_ref().is_some_and(|c| c.is_open()) {
            return Err(self.needs_session("the notification mirror"));
        }
        let Some(c) = self.control.as_ref().filter(|c| c.is_open()) else {
            return Err(self.needs_session("the notification mirror"));
        };
        if !self.info.mirror {
            return Err("this companion has no notification mirror (revision 4 needed)".into());
        }
        if !self.info.notifications {
            self.switch_off("notifications");
            return Err("the notification mirror is off on the phone: turn on \"Show these apps' notifications on the computer\" in the companion app (and tick the apps)".into());
        }
        c.call(
            "subscribe",
            serde_json::json!({"events": ["notification.posted", "notification.removed"]}),
            Duration::from_secs(5),
        )
        .map_err(|e| e.to_string())?;
        let notes = remote::notifications(c).map_err(|e| e.to_string())?;
        self.mirror_on = true;
        self.notes = notes;
        self.emit(LinkEvent::Notes(self.notes.clone()));
        Ok(String::new())
    }

    fn note_event(&mut self, name: &str, data: &serde_json::Value) {
        if !self.mirror_on {
            return;
        }
        match name {
            "notification.posted" => {
                if let Some(n) = remote::Note::from_value(data) {
                    self.notes.retain(|x| x.key != n.key);
                    self.notes.push(n);
                    if self.notes.len() > 200 {
                        self.notes.remove(0);
                    }
                }
            }
            _ => {
                let key = data.get("key").and_then(|k| k.as_str()).unwrap_or("");
                self.notes.retain(|x| x.key != key);
            }
        }
        self.emit(LinkEvent::Notes(self.notes.clone()));
    }

    /// Opening or answering a notification acts as the phone's user: it
    /// needs the control switch, read fresh (review 4, N4-M2).
    fn note_act_allowed(&mut self) -> Result<(), String> {
        // (read even when input goes by ADB: opening and replying go
        // through the companion, under its control switch - N5-L3)
        self.switches_at = None;
        self.read_switches();
        if !self.info.control || self.switches_at.is_none() {
            if !self.info.control {
                self.switch_off("control");
            }
            return Err("answering or opening a notification is remote control: turn on \"Let the computer tap, swipe and type\" in the companion app (the mirror only shows otherwise)".into());
        }
        Ok(())
    }

    fn note_open(&mut self, key: &str) -> Result<String, String> {
        self.note_act_allowed()?;
        let c = self
            .control
            .as_ref()
            .filter(|c| c.is_open())
            .ok_or("the companion is not connected")?;
        remote::notification_open(c, key).map_err(|e| e.to_string())?;
        Ok(String::new())
    }

    fn note_reply(&mut self, key: &str, text: &str) -> Result<String, String> {
        self.note_act_allowed()?;
        let c = self
            .control
            .as_ref()
            .filter(|c| c.is_open())
            .ok_or("the companion is not connected")?;
        remote::notification_reply(c, key, text).map_err(|e| e.to_string())?;
        Ok("sent as the notification's reply".into())
    }

    /// An app started from the launcher row (it steers the phone: only
    /// where keys may go).
    fn launch(&mut self, package: &str) -> Result<String, String> {
        if !crate::messenger::valid_package(package) {
            return Err("not an app".into());
        }
        self.refresh_switches();
        if !self.keys_allowed() {
            return Err(self.no_control());
        }
        self.dev
            .run_ok(
                &Cmd::new("monkey")
                    .lit("-p")
                    .arg(package)
                    .map_err(|e| e.to_string())?
                    .lit("-c")
                    .lit("android.intent.category.LAUNCHER")
                    .lit("1"),
                &Ctl::timeout(Duration::from_secs(10)),
            )
            .map(|_| String::new())
            .map_err(|e| e.to_string())
    }

    /// The known messengers installed on the phone, for the launcher row.
    fn list_messengers(&mut self) {
        let Ok(o) = self.dev.run_ok(
            &Cmd::new("pm").lit("list").lit("packages"),
            &Ctl::timeout(Duration::from_secs(15)).with_cancel(&self.cancel),
        ) else {
            return;
        };
        let text = o.stdout_text();
        let have: Vec<String> = crate::messenger::KNOWN
            .iter()
            .filter(|m| {
                text.lines()
                    .any(|l| l.trim().strip_prefix("package:") == Some(m.package))
            })
            .map(|m| m.package.to_owned())
            .collect();
        self.emit(LinkEvent::Messengers(have));
    }

    /// The screen kept on while the view runs: the companion's wake lock
    /// for this session (its "keep_awake" switch, off by default), renewed
    /// every few minutes, gone with the session - an unplug or a crash
    /// here included (review 4, N4-L5). No system setting is changed.
    fn keep_awake_tick(&mut self) {
        if !self.opts.keep_awake || !self.info.keep_awake_cap || !self.info.keep_awake {
            return;
        }
        if self.awake_at.is_some_and(|t| t.elapsed() < AWAKE_RENEW) {
            return;
        }
        if let Some(c) = self.control.as_ref().filter(|c| c.is_open())
            && remote::keep_awake(c, true).is_ok()
        {
            self.awake_at = Some(Instant::now());
        }
    }

    /// A black picture for a moment: the app in front protects its screen
    /// (FLAG_SECURE). Said with what the user can do - never worked around.
    fn check_secure(&mut self) {
        let since = *self.media.black_since.get();
        match since {
            Some(t) if t.elapsed() >= SECURE_AFTER => {
                // (said once, then looked at again every 2 s: another
                // protected app in front gets its own notice - 012-ui I1)
                if self.secure_said
                    && self
                        .secure_checked
                        .is_some_and(|c| c.elapsed() < Duration::from_secs(2))
                {
                    return;
                }
                let app = if self.info.foreground && self.info.screen {
                    self.control
                        .as_ref()
                        .and_then(|c| remote::foreground(c).ok())
                        .unwrap_or_default()
                } else {
                    self.foreground.clone()
                };
                self.secure_checked = Some(Instant::now());
                self.seen_foreground(&app);
                if !self.secure_said || app != self.secure_app {
                    self.secure_said = true;
                    self.emit(LinkEvent::Secure(Some(crate::messenger::secure_notice(
                        &app,
                    ))));
                    self.secure_app = app;
                }
            }
            None if self.secure_said => {
                self.secure_said = false;
                self.emit(LinkEvent::Secure(None));
            }
            _ => {}
        }
    }

    fn clipboard(&mut self, t: &str) -> Result<String, String> {
        if !self.info.clipboard {
            self.switch_off("clipboard");
        }
        if !self.control.as_ref().is_some_and(|c| c.is_open()) {
            return Err(self.needs_session("setting the phone's clipboard"));
        }
        let s = self
            .control
            .as_ref()
            .filter(|s| s.is_open() && self.info.clipboard)
            .ok_or("the phone's clipboard needs \"Let the computer set the clipboard\" on in the companion app")?;
        let r = remote::clipboard_set(s, t);
        self.via_companion(r)?;
        Ok("set on the phone".into())
    }

    /// The text into the phone's clipboard, then KEYCODE_PASTE; without
    /// the clipboard switch it is typed.
    fn paste(&mut self, t: &str) -> Result<String, String> {
        if self.run_broken {
            return Ok(String::new());
        }
        // with the field check: the text goes as typing, into the run's
        // field only - never the clipboard and a raw paste key (review 4)
        if self.can_control() && self.info.focus {
            return self.type_text(t);
        }
        if self.control.as_ref().is_some_and(Session::is_open) && self.info.clipboard {
            self.clipboard(t)?;
            // (the paste key steers the phone: only where keys may go)
            if !self.keys_allowed() {
                if !self.info.control {
                    self.switch_off("control");
                }
                return Ok(
                    "set in the phone's clipboard: paste it there (remote control is off)".into(),
                );
            }
            adb_input(&self.dev, &["keyevent", "279"])?;
            return Ok(String::new());
        }
        self.type_text(t)
    }

    fn start_recording(&mut self, dir: PathBuf, stem: &str) -> Result<String, String> {
        let (tx, rx) = bounded::<ViewFrame>(64);
        let fps = self.opts.params.max_fps.max(1);
        // a new file, never over another
        let (file, path) = (0..1000)
            .find_map(|n| {
                let p = dir.join(if n == 0 {
                    format!("{stem}.avi")
                } else {
                    format!("{stem}-{n}.avi")
                });
                crate::ops::private_create_new(&p).ok().map(|f| (f, p))
            })
            .ok_or_else(|| format!("no new file in {}", dir.display()))?;
        let jobs = self.jobs.clone();
        let key = self.key.clone();
        let link = self.id;
        let p2 = path.clone();
        thread::Builder::new()
            .name("buddy-record".into())
            .spawn(move || {
                let r = record(rx, BufWriter::new(file), fps);
                let text = match r {
                    Ok(n) => Ok(format!("{n} pictures saved to {}", p2.display())),
                    Err(e) => Err(e),
                };
                jobs.send(
                    Event::Link {
                        key,
                        link,
                        ev: LinkEvent::Done("Recording".into(), text),
                    },
                    None,
                );
            })
            .map_err(|e| e.to_string())?;
        // (the picture the view shows now: a still screen sends no new one,
        // and the file would stay empty)
        if let Some(f) = self.media.slot.latest() {
            let _ = tx.try_send((*f).clone());
        }
        self.media.recorder.set(Some(tx));
        self.emit(LinkEvent::Recording(Some(path.display().to_string())));
        Ok(String::new())
    }

    /// `screenrecord` on the phone (at most 3 minutes), then pulled.
    fn phone_recording(&mut self, on: bool, into: PathBuf) -> Result<String, String> {
        if on {
            if self.phone_rec.is_some() {
                return Ok(String::new());
            }
            let path = format!(
                "/data/local/tmp/buddy-rec-{}.mp4",
                &buddy_adb::shell::marker()[..12]
            )
            .into_bytes();
            let cancel = Cancel::new();
            let (done_tx, done_rx) = bounded(1);
            let (dev, p, c) = (self.dev.clone(), path.clone(), cancel.clone());
            thread::Builder::new()
                .name("buddy-screenrecord".into())
                .spawn(move || {
                    let cmd = Cmd::new("screenrecord")
                        .lit("--time-limit")
                        .lit("180")
                        .path(&p);
                    if let Ok(cmd) = cmd {
                        let _ = dev.run(
                            &cmd,
                            &Ctl::timeout(Duration::from_secs(200)).with_cancel(&c),
                        );
                    }
                    let _ = done_tx.send(());
                })
                .map_err(|e| e.to_string())?;
            self.phone_rec = Some(PhoneRec {
                cancel,
                done: done_rx,
                path,
                into,
            });
            self.emit(LinkEvent::PhoneRecording(true));
            Ok(String::new())
        } else {
            // SIGINT to this recording only (its own file in its command
            // line): screenrecord finishes the file; another tool's
            // recording is left alone
            let Some(r) = &self.phone_rec else {
                return Ok(String::new());
            };
            let pattern = String::from_utf8_lossy(&r.path).into_owned();
            let _ = self.dev.run(
                &Cmd::new("pkill")
                    .lit("-2")
                    .lit("-f")
                    .arg(&pattern)
                    .map_err(|e| e.to_string())?,
                &Ctl::timeout(SHORT),
            );
            Ok(String::new())
        }
    }

    fn check_phone_rec(&mut self) {
        let finished = self
            .phone_rec
            .as_ref()
            .is_some_and(|r| r.done.try_recv().is_ok());
        if !finished {
            return;
        }
        let r = self.phone_rec.take().unwrap();
        self.finish_phone_rec(r);
    }

    /// A phone recording that ended: pulled (0600 here), then removed
    /// from the phone; one the pull missed stays and says where (swept at
    /// a later connect: [`buddy_device::files::sweep_tmp`]).
    fn finish_phone_rec(&mut self, r: PhoneRec) {
        r.cancel.cancel();
        let mut got = Vec::new();
        let res = buddy_device::files::pull_many(
            &self.dev,
            std::slice::from_ref(&r.path),
            &r.into,
            &buddy_device::files::Opts {
                record: true,
                ..buddy_device::files::Opts::new(buddy_device::files::Conflict::Skip)
            },
            &Cancel::new(),
            &mut |_| {},
            &mut buddy_device::files::Report::default(),
            &mut got,
        )
        .map(|_| format!("saved to {}", r.into.display()))
        .map_err(|e| {
            format!(
                "{e} (the recording stays on the phone: {})",
                String::from_utf8_lossy(&r.path)
            )
        });
        // (the user's alone: 012-privacy L5)
        #[cfg(unix)]
        for c in &got {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&c.pc, std::fs::Permissions::from_mode(0o600));
        }
        // (removed from the phone only once it is here)
        if res.is_ok()
            && let Ok(rm) = Cmd::new("rm").lit("-f").lit("--").path(&r.path)
        {
            let _ = self.dev.run(&rm, &Ctl::timeout(SHORT));
        }
        self.emit(LinkEvent::PhoneRecording(false));
        self.emit(LinkEvent::Done("Phone recording".into(), res));
    }

    /// The view ends with a phone recording running: it is stopped,
    /// pulled and removed - never left in /data/local/tmp for whoever
    /// has ADB next (012-privacy L3).
    fn end_phone_rec(&mut self) {
        let Some(r) = self.phone_rec.take() else {
            return;
        };
        let pattern = String::from_utf8_lossy(&r.path).into_owned();
        if let Ok(c) = Cmd::new("pkill").lit("-2").lit("-f").arg(&pattern) {
            let _ = self.dev.run(&c, &Ctl::timeout(SHORT));
        }
        // (screenrecord ends the file after SIGINT: a moment for it)
        let _ = r.done.recv_timeout(Duration::from_secs(5));
        self.finish_phone_rec(r);
    }
}

/// The pictures into an MJPEG AVI until the sender is dropped; how many.
// gui-worker: the recording thread
/// The recording: at `fps` pictures a second, each the newest one then
/// (a still screen - no new pictures - repeats the last, so the file keeps
/// the real time). Ends when its sender goes.
fn record(rx: Receiver<ViewFrame>, out: BufWriter<File>, fps: u32) -> Result<u32, String> {
    let mut w: Option<MjpegWriter<BufWriter<File>>> = None;
    let mut out = Some(out);
    let mut size = [0, 0];
    let period = Duration::from_secs_f64(1.0 / fps.max(1) as f64);
    let mut next = Instant::now();
    let mut last: Option<(Arc<Vec<u8>>, [u32; 2])> = None;
    let mut newest: Option<ViewFrame> = None;
    let mut ended = false;
    while !ended {
        match rx.recv_timeout(next.saturating_duration_since(Instant::now())) {
            Ok(f) => {
                newest = Some(f);
                continue;
            }
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
            // (stopped before the first picture was written - a busy machine
            // starts this thread late: the newest one still goes in)
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                ended = true;
                if w.is_some() || newest.is_none() {
                    break;
                }
            }
        }
        next += period;
        if let Some(f) = newest.take() {
            let jpeg = match &f.jpeg {
                Some(j) => j.clone(),
                None => {
                    let rgba = buddy_media::Rgba {
                        width: f.size[0],
                        height: f.size[1],
                        pixels: f.image.as_raw().to_vec(),
                    };
                    Arc::new(buddy_media::encode_jpeg(&rgba, 80)?)
                }
            };
            last = Some((jpeg, f.size));
        }
        let Some((jpeg, fsize)) = &last else {
            continue;
        };
        if w.is_none() {
            size = *fsize;
            w = Some(
                MjpegWriter::new(out.take().unwrap(), size[0], size[1], fps)
                    .map_err(|e| e.to_string())?,
            );
        }
        // (a picture of another size - a rotation - ends the file's run of
        // that size: AVI has one size per stream)
        if *fsize != size {
            continue;
        }
        let writer = w.as_mut().unwrap();
        if !writer.fits(jpeg.len()) {
            break;
        }
        writer.add(jpeg).map_err(|e| e.to_string())?;
    }
    match w {
        Some(w) => {
            let n = w.frames();
            w.finish().map_err(|e| e.to_string())?;
            Ok(n)
        }
        None => Ok(0),
    }
}

/// How often the phone's stream clock is read again (screen.clock; the fast
/// mode's is [`crate::fastmode::HELPER_CLOCK_EVERY`]).
pub const CLOCK_EVERY: Duration = Duration::from_secs(5);

/// Screenshots in flight at once (the phone takes the next while one
/// travels).
const MIRROR_LANES: usize = 2;

/// How many times in a row the fast mode may fail to start by itself
/// before the view goes on with screenshots (said, with the reason).
/// The count of failed fast-mode starts after one more failure: streamed
/// for `streamed` before it failed (None: never). Only sustained streaming
/// starts the count again - a helper that dies after one frame is not
/// a working one, and ends in screenshots.
fn next_fails(fails: u32, streamed: Option<Duration>) -> u32 {
    if streamed.is_some_and(|d| d >= FAST_SUSTAINED) {
        1
    } else {
        fails + 1
    }
}

enum FastDone {
    /// Screenshots then, with this reason.
    Failed(String),
    /// Another outcome of the helper's run: passed on.
    Pass(Outcome),
    /// Cancelled while waiting to try again.
    Cancelled,
    /// Cancelled before a run.
    Stopped,
}

/// The fast mode's tries: `run` is one run (its outcome, how long it
/// streamed), `pause` waits before the next (false: cancelled). Three
/// fails in a row (`next_fails`) end in screenshots.
fn fast_rounds(
    mut run: impl FnMut() -> (Outcome, Option<Duration>),
    mut pause: impl FnMut(String) -> bool,
    cancelled: impl Fn() -> bool,
) -> FastDone {
    let mut fails = 0;
    while !cancelled() {
        let (o, streamed) = run();
        match o {
            Outcome::Again(e) => {
                // (only sustained streaming earns a fresh count: a helper that
                // dies after one frame must still end in screenshots)
                fails = next_fails(fails, streamed);
                if fails >= FAST_AUTO_TRIES {
                    log::info!("live view: the fast mode did not start ({e}): screenshots");
                    return FastDone::Failed(format!("the fast mode did not start: {e}"));
                }
                if !pause(e) {
                    return FastDone::Cancelled;
                }
            }
            Outcome::End(Some(e)) => {
                log::info!("live view: the fast mode ended ({e}): screenshots");
                return FastDone::Failed(format!("the fast mode: {e}"));
            }
            other => return FastDone::Pass(other),
        }
    }
    FastDone::Stopped
}

/// How long the fast mode must have streamed before a failure counts as new
/// (not as one more of the same).
const FAST_SUSTAINED: Duration = Duration::from_secs(30);

const FAST_AUTO_TRIES: u32 = 3;

/// The screenshot lanes' shared state.
struct Capture {
    /// Raw `screencap` works on this phone (else PNG).
    raw: AtomicBool,
    /// Requests started; the newest picture handed over (by start order).
    started: AtomicU64,
    delivered: AtomicU64,
    failed: Mutex<Option<String>>,
    frames: AtomicU64,
}

/// One screenshot lane: requests one after another, at most one each
/// `every`; a picture older than one already handed over is let go.
// gui-worker: the screenshot threads (Supervisor::mirror)
#[allow(clippy::too_many_arguments)]
fn capture_lane(
    dev: &Device,
    tx: &Sender<buddy_companion::MediaFrame>,
    rx: &Receiver<buddy_companion::MediaFrame>,
    gate: &buddy_companion::frame::MediaGate,
    on: &AtomicBool,
    cap: &Capture,
    cancel: &Cancel,
    every: Duration,
) {
    while on.load(Ordering::Acquire) && !cancel.is_cancelled() {
        let t0 = Instant::now();
        let n = cap.started.fetch_add(1, Ordering::SeqCst) + 1;
        let raw = cap.raw.load(Ordering::Acquire);
        let ctl = Ctl::timeout(Duration::from_secs(20)).with_cancel(cancel);
        let r = if raw {
            info::screenshot_raw(dev, &ctl)
        } else {
            info::screenshot(dev)
        };
        match r {
            Ok(data) if raw && !buddy_media::pic::screencap_raw_fits(&data) => {
                // (a format this phone's screencap gives that is not read
                // here: PNG from now on)
                log::info!("live view: raw screencap not readable here: PNG from now on");
                cap.raw.store(false, Ordering::Release);
            }
            Ok(data) => {
                if cap.delivered.fetch_max(n, Ordering::SeqCst) < n {
                    let kind = if raw {
                        buddy_companion::MediaType::ScreencapRaw
                    } else {
                        buddy_companion::MediaType::Png
                    };
                    gate.offer(tx, rx, crate::media::local_frame(kind, data));
                    cap.frames.fetch_add(1, Ordering::Relaxed);
                    *cap.failed.lock().unwrap() = None;
                }
            }
            Err(e) => {
                if cancel.is_cancelled() {
                    return;
                }
                *cap.failed.lock().unwrap() = Some(e.to_string());
            }
        }
        while t0.elapsed() < every && on.load(Ordering::Acquire) && !cancel.is_cancelled() {
            thread::sleep(Duration::from_millis(10).min(every));
        }
    }
}

/// Fast mode: the global actions as keys (KEYCODE_BACK, HOME, APP_SWITCH,
/// NOTIFICATION, SLEEP, SYSRQ); the others have none.
fn fast_global(action: &str) -> Option<u32> {
    Some(match action {
        "back" => 4,
        "home" => 3,
        "recents" => 187,
        "notifications" => 83,
        "lock_screen" => 223,
        "screenshot" => 120,
        _ => return None,
    })
}

/// What the fast mode's helper does itself (the rest goes the usual way).
fn fast_handles(c: &Cmd2) -> bool {
    matches!(
        c,
        Cmd2::Touch(..)
            | Cmd2::Tap(..)
            | Cmd2::LongPress(..)
            | Cmd2::Swipe(..)
            | Cmd2::Key(_)
            | Cmd2::Keys(..)
            | Cmd2::Global(_)
            | Cmd2::Text(_)
            | Cmd2::Paste(_)
            | Cmd2::Enter { .. }
            | Cmd2::Hid(_)
    )
}

/// A drag's moves that wait together: only the newest of each run goes (a
/// down, an up, anything else is kept, in order).
pub fn coalesce_moves(cmds: Vec<(Instant, Cmd2)>) -> Vec<(Instant, Cmd2)> {
    let mut out: Vec<(Instant, Cmd2)> = Vec::with_capacity(cmds.len());
    for (at, c) in cmds {
        if matches!(c, Cmd2::Touch(TouchPhase::Move, ..))
            && let Some((last_at, last)) = out.last_mut()
            && matches!(last, Cmd2::Touch(TouchPhase::Move, ..))
        {
            // (the move keeps the time of the first: its wait counts)
            let _ = last_at;
            *last = c;
            continue;
        }
        out.push((at, c));
    }
    out
}

/// `wm size`: the display's pixels.
fn wm_size(dev: &Device) -> Option<(u32, u32)> {
    let t = dev.text(&Cmd::new("wm").lit("size")).ok()?;
    let line = t.lines().rev().find(|l| l.contains("size:"))?;
    let (w, h) = line.rsplit(':').next()?.trim().split_once('x')?;
    Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
}

/// The package of the window in front as `dumpsys window windows` says it, for
/// the own-screen guard where no companion session says it
/// (012-confirmation N3). None where the phone does not say.
// gui-worker: the link's thread (own_screen, at most every 300 ms)
fn adb_foreground(dev: &Device, within: Duration) -> Option<String> {
    // (input is never done late - INPUT_QUEUE_EXPIRY counts this look
    // too: a phone slower than this keeps the last app seen)
    let c = Cmd::new("dumpsys").lit("window").lit("windows");
    let o = dev.run_ok(&c, &Ctl::timeout(within)).ok()?;
    // (an answer that names no window in front: "" - known, and not the
    // companion; None is a look that did not come: not known - L-2)
    Some(window_focus(&o.stdout_text()).unwrap_or_default())
}

/// `mCurrentFocus=Window{4f2a1b3 u0 com.app/com.app.Main}`'s package (a
/// window without an activity: its name), else `mFocusedApp=`'s
/// (`ActivityRecord{1c2d u0 com.app/.Main t42}`) - the first of each.
pub fn window_focus(dumpsys: &str) -> Option<String> {
    let of = |key: &str| -> Option<String> {
        let line = dumpsys.lines().find(|l| l.trim_start().starts_with(key))?;
        let inner = line.split_once('{')?.1.split('}').next()?;
        let word = inner
            .split_whitespace()
            .find(|w| w.contains('/'))
            .or_else(|| inner.split_whitespace().last())?;
        let p = word.split('/').next()?.trim();
        (!p.is_empty()).then(|| p.to_owned())
    };
    of("mCurrentFocus=").or_else(|| of("mFocusedApp="))
}

/// `input <args>` through ADB (keys always; taps where the companion
/// cannot).
// gui-worker: the link's commands run on its worker
fn adb_input(dev: &Device, args: &[&str]) -> Result<String, String> {
    let mut c = Cmd::new("input");
    for a in args {
        c = c.arg(a).map_err(|e| e.to_string())?;
    }
    dev.run_ok(&c, &Ctl::timeout(SHORT))
        .map(|_| String::new())
        .map_err(|e| e.to_string())
}

/// The key for a global action, where there is one.
fn global_key(action: &str) -> Option<u32> {
    Some(match action {
        "back" => 4,
        "home" => 3,
        "recents" => 187,
        "notifications" => 83,
        "lock_screen" => 223,
        "screenshot" => 120,
        _ => return None,
    })
}

/// The time an input held behind a touch (held since *since*, let go
/// *now*, its stroke's down made at *down_at*) waited for that touch's
/// look that is the phone's, not its own age (review 0.2.2 confirmation 2,
/// C2-1/C2-2): only what it waited behind the hold itself, and only
/// - for the touch's own stroke, where the look that let it go began after
///   the touch was made;
/// - for anything else behind it (typing, keys, taps), where that look was
///   by `dumpsys`, as for ADB input's own look - never the companion's
///   `window.foreground` (C2-1: there the first piece of typing, bound to
///   no field, keeps its own 1 s - R-3).
///
/// Why `dumpsys` is credited at all (confirmation 3, C3-1): without it a
/// slow phone (a look over about 1 s) loses the typing after every click
/// (C-1) - not because its look is fresher: `dumpsys` too samples the
/// window at some unknown point while it runs. The exposure, plainly: on
/// such a phone the first typing after a click (and the click) can be done
/// up to 2.5 s after it was made, possibly into an app that came to the
/// front in between (as up to 1 s before). The guard against the
/// companion's own screen still holds for what the look saw.
fn hold_credit(
    now: Instant,
    since: Instant,
    down_at: Instant,
    at: Instant,
    c: &Cmd2,
    look: Option<(Instant, bool)>,
) -> Duration {
    let Some((started, by_companion)) = look else {
        return Duration::ZERO;
    };
    let ok = match c {
        Cmd2::Touch(..) => started >= down_at,
        _ => !by_companion,
    };
    if ok {
        now.saturating_duration_since(at.max(since))
    } else {
        Duration::ZERO
    }
}

/// An input's age when it is about to be done: the time since it was
/// made, less the phone's time - the link's own `dumpsys` looks meanwhile
/// (*looks*) and its wait for a touch's look (*held*) - together at most
/// [`ADB_FRONT_TIMEOUT`] (C2-2). So an input is sent at most 1 s + 1.5 s
/// = 2.5 s after it was made - except a piece of a typing run already
/// bound to its field through the companion, whose limit is
/// [`TYPING_QUEUE_EXPIRY`] (5 s, + 1.5 s): the companion checks that
/// piece against its field (confirmation 3, C3-2). The injection's own
/// time on the phone comes on top.
fn input_age(since_made: Duration, looks: Duration, held: Duration) -> Duration {
    since_made.saturating_sub(looks.saturating_add(held).min(ADB_FRONT_TIMEOUT))
}

/// What is said when a typing run is held (a refusal, a dropped piece).
const HELD: &str =
    "the rest of this typing was not typed and Enter is held - click into the view to type again";

/// What is said when a dropped tap (or Back, Home, ...) holds typing.
const HELD_AFTER: &str = "typing is held too (where it would go is not sure any more) - click into the view to type again";

const KEY_BACKSPACE: u32 = 67;

/// The most repeats of one key sent as one command.
const MAX_REPEAT: u32 = 64;

/// An editing key's name for the companion's input.key (review 6).
fn key_name(code: u32) -> Option<&'static str> {
    Some(match code {
        67 => "backspace",
        112 => "delete",
        21 => "left",
        22 => "right",
        19 => "up",
        20 => "down",
        122 => "home",
        123 => "end",
        _ => return None,
    })
}

/// Queued commands with runs of one editing key (a held-down key's
/// repeats) made one [`Cmd2::Keys`] each, timed by its newest press: one
/// checked command instead of one per repeat, none of them late (review
/// 6, N6-L1). Everything else keeps its place and order.
pub fn coalesce_keys(cmds: Vec<(Instant, Cmd2)>) -> Vec<(Instant, Cmd2)> {
    let mut out: Vec<(Instant, Cmd2)> = Vec::with_capacity(cmds.len());
    for (at, c) in cmds {
        let key = match c {
            Cmd2::Key(k) if editing_key(k) => Some((k, 1)),
            Cmd2::Keys(k, n) if editing_key(k) => Some((k, n)),
            _ => None,
        };
        if let (Some((k, n)), Some((last_at, last))) = (key, out.last_mut()) {
            let merged = match last {
                Cmd2::Key(j) if *j == k => Some(1 + n),
                Cmd2::Keys(j, m) if *j == k => Some(*m + n),
                _ => None,
            };
            if let Some(m) = merged.filter(|m| *m <= MAX_REPEAT) {
                *last = Cmd2::Keys(k, m);
                *last_at = at;
                continue;
            }
        }
        out.push((at, c));
    }
    out
}

/// Queued pieces of typed text that follow each other made one, up to
/// [`TEXT_PIECE_MAX`] bytes, timed by the first (its wait counts): one
/// call to the phone instead of one per piece - typing faster than the
/// phone takes a piece no longer queues up (the user's report after
/// 0.2.1). Everything else keeps its place and order; nothing is lost.
pub fn coalesce_text(cmds: Vec<(Instant, Cmd2)>) -> Vec<(Instant, Cmd2)> {
    let mut out: Vec<(Instant, Cmd2)> = Vec::with_capacity(cmds.len());
    for (at, c) in cmds {
        if let Cmd2::Text(t) = &c
            && let Some((_, Cmd2::Text(last))) = out.last_mut()
            && last.len() + t.len() <= TEXT_PIECE_MAX
        {
            last.push_str(t);
            continue;
        }
        out.push((at, c));
    }
    out
}

/// Text in pieces of at most `max` bytes, cut between characters only
/// (`max` at least 4: one character fits).
pub fn text_chunks(t: &str, max: usize) -> Vec<String> {
    let max = max.max(4);
    let mut out = Vec::new();
    let mut rest = t;
    while !rest.is_empty() {
        let mut end = rest.len().min(max);
        while !rest.is_char_boundary(end) {
            end -= 1;
        }
        out.push(rest[..end].to_owned());
        rest = &rest[end..];
    }
    out
}

/// Said when a typing run binds to a field whose chat the companion can't
/// name (review 5, N5-L4).
pub const WEAK_CHAT: &str = "bound to this field only - this app shows no chat title the companion can read, so another chat opened in the same view would not be noticed";

/// Keys that edit inside the focused field and choose no other one:
/// Backspace, Delete, the arrows, Home/End, PageUp/PageDown (review 5,
/// N5-M1). Tab moves to another field: not one of them.
pub fn editing_key(code: u32) -> bool {
    matches!(code, 67 | 112 | 19..=22 | 122 | 123 | 92 | 93)
}

/// egui's key to Android's KEYCODE_*, for the keys typed into the view.
pub fn keycode(k: egui::Key) -> Option<u32> {
    use egui::Key as K;
    Some(match k {
        K::Enter => 66,
        K::Backspace => 67,
        K::Delete => 112,
        K::Tab => 61,
        K::Escape => 4,
        K::ArrowUp => 19,
        K::ArrowDown => 20,
        K::ArrowLeft => 21,
        K::ArrowRight => 22,
        K::Home => 122,
        K::End => 123,
        K::PageUp => 92,
        K::PageDown => 93,
        _ => return None,
    })
}

/// "older than needed" when the installed companion is a pinned release
/// before the one this program needs.
pub fn older(inst: &setup::Installed) -> Option<String> {
    let needed = setup::NEEDED_RELEASE;
    let v = inst.release?;
    let parse = |s: &str| -> Vec<u32> { s.split('.').filter_map(|p| p.parse().ok()).collect() };
    (parse(v) < parse(needed)).then(|| {
        format!("The companion app on the phone is {v}, older than the {needed} this program needs")
    })
}

#[cfg(test)]
mod credit_tests {
    use super::*;

    /// Review 0.2.2 confirmation 2, C2-1/C2-2: the hold's credit goes to
    /// each input for its own wait behind the hold only; typing behind a
    /// touch let go by the companion's look gets none; the stroke only
    /// when its look began after it; the whole credit at most 1.5 s.
    #[test]
    fn the_holds_credit_is_each_inputs_own_wait_and_bounded() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let (since, now) = (t0 + ms(10), t0 + ms(1900));
        let down = Cmd2::Touch(TouchPhase::Down, 0.5, 0.5);
        let text = Cmd2::Text("secret".into());
        let by_dumpsys = Some((t0 + ms(20), false));
        let by_companion = Some((t0 + ms(20), true));
        // the stroke: its look began after it
        assert_eq!(
            hold_credit(now, since, t0, t0, &down, by_companion),
            ms(1890)
        );
        // ... a look begun before the touch: no credit
        let early = Some((t0 - ms(100), false));
        assert_eq!(
            hold_credit(now, since, t0, t0, &down, early),
            Duration::ZERO
        );
        // typing behind it: by dumpsys only, never the companion's look
        assert_eq!(hold_credit(now, since, t0, t0, &text, by_dumpsys), ms(1890));
        assert_eq!(
            hold_credit(now, since, t0, t0, &text, by_companion),
            Duration::ZERO
        );
        // an input made just before the release: its own few ms
        let late = now - ms(30);
        assert_eq!(hold_credit(now, since, t0, late, &text, by_dumpsys), ms(30));
        // no look: nothing
        assert_eq!(hold_credit(now, since, t0, t0, &down, None), Duration::ZERO);
        // the bound: 1 s of its own + at most 1.5 s of the phone's
        assert_eq!(input_age(ms(4000), ms(1500), ms(2000)), ms(2500));
        assert_eq!(input_age(ms(1200), ms(0), ms(1100)), ms(100));
        assert_eq!(input_age(ms(3000), ms(800), ms(800)), ms(1500));
    }

    /// C2-1's scenario with a mocked clock, at any speed: typing made with
    /// a click (or after it) and held behind the click's touch while the
    /// companion's look takes *look* gets no credit, so at whatever moment
    /// it is let go - however late a slow machine gets there - its age is
    /// its own, at least *look* when made with the click: past its 1 s,
    /// dropped. Only typing made within the last 1 s before it goes can go
    /// (R-3's own window - what a slow runner's late frame made in CI run
    /// 48549086145, not a credit).
    #[test]
    fn typing_behind_a_companion_look_keeps_its_own_age_at_any_speed() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let text = Cmd2::Text("secret".into());
        for look in [ms(1100), ms(1400), ms(1900)] {
            // the look began with the touch (the watch is asked then)
            let by_companion = Some((t0 + ms(1), true));
            // let go as the look ends - or any time later (a slow machine)
            for late in [0, 1, 50, 300, 1000, 5000] {
                let now = t0 + look + ms(late);
                let since = t0 + ms(1);
                let k = hold_credit(now, since, t0, t0, &text, by_companion);
                assert_eq!(k, Duration::ZERO, "{look:?} +{late} ms");
                let age = input_age(now - t0, Duration::ZERO, k);
                assert!(age >= look && age > INPUT_QUEUE_EXPIRY, "{look:?}: {age:?}");
            }
        }
        // typing made 0.6 s after the click (a late frame), let go at 1.4 s:
        // 0.8 s old - within its own 1 s, no credit taken
        let (made, now) = (t0 + ms(600), t0 + ms(1400));
        let k = hold_credit(now, t0 + ms(1), t0, made, &text, Some((t0 + ms(1), true)));
        assert_eq!(k, Duration::ZERO);
        assert_eq!(input_age(now - made, Duration::ZERO, k), ms(800));
    }
}

#[cfg(test)]
mod fast_retry_tests {
    use super::*;

    #[test]
    fn one_frame_then_death_does_not_reset_the_count() {
        let mut fails = 0;
        let mut rounds = 0;
        while fails < FAST_AUTO_TRIES {
            fails = next_fails(fails, Some(Duration::from_millis(40)));
            rounds += 1;
            assert!(rounds <= FAST_AUTO_TRIES, "never reaches screenshots");
        }
        assert_eq!(rounds, FAST_AUTO_TRIES);
    }

    fn run_script(script: Vec<Option<Duration>>) -> (FastDone, usize, usize) {
        let mut runs = 0;
        let mut pauses = 0;
        let mut it = script.into_iter();
        let done = fast_rounds(
            || {
                runs += 1;
                (Outcome::Again("died".into()), it.next().unwrap_or(None))
            },
            |_| {
                pauses += 1;
                true
            },
            || false,
        );
        (done, runs, pauses)
    }

    #[test]
    fn the_loop_ends_in_screenshots_after_three_short_lives() {
        let one_frame = Some(Duration::from_millis(40));
        let (done, runs, pauses) = run_script(vec![one_frame; 10]);
        assert!(matches!(done, FastDone::Failed(w) if w.contains("did not start: died")));
        assert_eq!((runs, pauses), (3, 2));
    }

    #[test]
    fn the_loop_gives_a_sustained_stream_a_fresh_count() {
        let long = Some(FAST_SUSTAINED);
        // two sustained runs do not add up; three short ones after still end
        let (done, runs, _) = run_script(vec![long, long, None, None, None, None]);
        assert!(matches!(done, FastDone::Failed(_)));
        assert_eq!(runs, 4, "long, long (count 1), then two short ones reach 3");
    }

    #[test]
    fn the_loop_stops_when_cancelled_and_passes_other_outcomes() {
        let done = fast_rounds(|| (Outcome::Again("x".into()), None), |_| false, || false);
        assert!(matches!(done, FastDone::Cancelled));
        let done = fast_rounds(
            || (Outcome::Declined("no".into()), None),
            |_| true,
            || false,
        );
        assert!(matches!(done, FastDone::Pass(Outcome::Declined(_))));
        let done = fast_rounds(|| unreachable!(), |_| true, || true);
        assert!(matches!(done, FastDone::Stopped));
    }

    #[test]
    fn sustained_streaming_starts_the_count_again() {
        assert_eq!(next_fails(2, Some(FAST_SUSTAINED)), 1);
        assert_eq!(next_fails(2, None), 3);
    }
}
