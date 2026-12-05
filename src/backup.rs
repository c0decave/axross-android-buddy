//! The incremental media backup (0.2.0): new photos and videos copied from
//! the phone to this computer, verified, never twice.
//!
//! - **Sources** are folders of the phone's shared storage (DCIM, the
//!   screenshots, Movies, the messengers' media folders, or any the user
//!   adds), found per phone ([`detect`]). Each is resolved on the phone
//!   (`readlink -f`, `stat -L`: [`files::resolve`]) and kept to the shared
//!   storage; one inside another is backed up once, with the outer one.
//! - **Incremental**: a manifest per phone on this computer
//!   (`<target>/<phone>/.buddy-backup/manifest.jsonl`: the phone's path,
//!   size, time, SHA-256 and the copy's place) says what was copied. Only
//!   files that are new, or changed since (size or time), are copied; a
//!   changed one goes under a new name beside the old copy. Nothing on
//!   this computer is ever overwritten or deleted - not when a file is
//!   deleted on the phone, not when it changed - except a copy this run
//!   made itself that did not verify.
//! - **Verified**: each copy's SHA-256 (read back from this computer's
//!   disk) is compared with the phone's own (`sha256sum`, many files a
//!   command - the file manager's verify, [`fileops::sha256_many`]); only
//!   then is it in the manifest. Copies land under a part name of their own
//!   (`.buddy-part-<random>`) and are put in place only while the name is
//!   free ([`transfer::place_local`]); names that are one name on this
//!   computer get a number ([`Fold::LOCAL`]).
//! - **Resume**: a cut cable or a cancel stops the run; what was verified
//!   is in the manifest, the next run copies the rest. A copy made but not
//!   verified yet is found by its name and size and hashed, not copied
//!   again.
//! - **Never modifies the phone**: listings and reads through the sync
//!   service, `sha256sum`, `readlink` and `stat` - nothing that writes.
//! - **Privacy**: the log gets counts only, never a file's name or path.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use buddy_adb::sync::Sync;
use buddy_adb::{AdbError, Cancel, Ctl};
use buddy_device::Device;
use buddy_device::files::{self, MAX_ENTRIES, STALL};
use buddy_device::info::human_bytes;
use buddy_device::transfer::{Fold, MAX_ITEMS, place_local};
use buddy_device::{Cmd, fileops};
use serde::{Deserialize, Serialize};

/// The folders looked for on each phone: (label, path). The label names
/// the source's folder on this computer, so each is one of its own.
pub const KNOWN: &[(&str, &str)] = &[
    ("Camera", "/sdcard/DCIM"),
    ("Screenshots", "/sdcard/Pictures/Screenshots"),
    ("Movies", "/sdcard/Movies"),
    (
        "WhatsApp",
        "/sdcard/Android/media/com.whatsapp/WhatsApp/Media",
    ),
    ("WhatsApp (old folder)", "/sdcard/WhatsApp/Media"),
    (
        "WhatsApp Business",
        "/sdcard/Android/media/com.whatsapp.w4b/WhatsApp Business/Media",
    ),
    ("Signal pictures", "/sdcard/Pictures/Signal"),
    ("Signal videos", "/sdcard/Movies/Signal"),
    (
        "Telegram",
        "/sdcard/Android/media/org.telegram.messenger/Telegram",
    ),
    ("Telegram (old folder)", "/sdcard/Telegram"),
    ("Telegram pictures", "/sdcard/Pictures/Telegram"),
    ("Telegram videos", "/sdcard/Movies/Telegram"),
];

/// Copies verified by the phone's `sha256sum` this many at a time.
const VERIFY_BATCH: usize = 32;
/// The lanes (sync connections) a run copies on.
pub const LANES: usize = 3;
/// The manifest's folder and file under the phone's folder.
pub const MANIFEST_DIR: &str = ".buddy-backup";
pub const MANIFEST: &str = "manifest.jsonl";

/// One source as configured.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceCfg {
    pub label: String,
    /// The phone's path (UTF-8: a folder the user names or one of
    /// [`KNOWN`]).
    pub path: String,
    pub on: bool,
    /// Found on the phone when last looked for (None: not looked yet).
    #[serde(default)]
    pub present: Option<bool>,
    /// Added by the user (else one of [`KNOWN`]).
    #[serde(default)]
    pub custom: bool,
}

/// A phone's backup settings (kept per phone, [`state_file`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// The folder on this computer (each phone gets a folder in it).
    pub target: Option<PathBuf>,
    /// `<source>/<year>/<year-month>/<name>` instead of the original path.
    pub by_date: bool,
    /// Run when this phone connects (opt-in).
    pub auto: bool,
    pub sources: Vec<SourceCfg>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            target: None,
            by_date: false,
            auto: false,
            sources: KNOWN
                .iter()
                .map(|(l, p)| SourceCfg {
                    label: (*l).into(),
                    path: (*p).into(),
                    on: true,
                    present: None,
                    custom: false,
                })
                .collect(),
        }
    }
}

/// What a phone's state file holds: its settings and how the last run
/// ended.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PhoneState {
    pub config: Config,
    /// The last run stopped before its end (a cut cable, a cancel, the
    /// program closed): the next connect offers to resume.
    pub interrupted: bool,
    /// The last run's summary line, and when it ended (seconds).
    pub last: Option<(String, u64)>,
}

/// Who the phone is, for its folders (read on the worker).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhoneId {
    /// The phone's hardware serial and android_id, hashed: the key of
    /// its state and the tail of its folder's name (never the serial
    /// itself on disk).
    pub hash: String,
    pub model: String,
}

impl PhoneId {
    pub fn new(serialno: &str, android_id: &str, model: &str) -> PhoneId {
        let d = ring::digest::digest(
            &ring::digest::SHA256,
            format!("axross-android-buddy backup:{serialno}:{android_id}").as_bytes(),
        );
        let hash: String = d.as_ref()[..8].iter().map(|b| format!("{b:02x}")).collect();
        PhoneId {
            hash,
            model: model.to_owned(),
        }
    }

    /// The phone's folder name: "<model> <first 8 of the hash>".
    pub fn folder(&self) -> String {
        let model: String = self
            .model
            .replace('_', " ")
            .chars()
            .filter(|c| c.is_alphanumeric() || " -.()".contains(*c))
            .take(40)
            .collect();
        let model = model.trim().trim_end_matches('.').trim();
        if model.is_empty() {
            format!("phone {}", &self.hash[..8])
        } else {
            format!("{model} {}", &self.hash[..8])
        }
    }
}

// --- files of this computer, private ------------------------------------

/// Where the program keeps state (`BUDDY_STATE_DIR`, else the user's data
/// folder).
// gui-worker: env and dirs only, called by workers
pub fn state_root() -> PathBuf {
    std::env::var_os("BUDDY_STATE_DIR")
        .map(PathBuf::from)
        .or_else(dirs::data_local_dir)
        .unwrap_or_else(crate::settings::fallback_dir)
        .join("axross-android-buddy")
}

/// A phone's backup state file.
// gui-worker: a path only
pub fn state_file(phone: &PhoneId) -> PathBuf {
    state_root()
        .join("backup")
        .join(format!("{}.json", phone.hash))
}

/// A folder made (with its parents) and, on Unix, the user's alone.
// gui-worker: file system
pub fn private_dir(dir: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// A new file, the user's alone on Unix (0600); never over one there.
// gui-worker: file system
pub fn create_private(path: &Path) -> std::io::Result<fs::File> {
    let mut o = fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(path)
}

/// `bytes` written whole to `path` (0600): a part file renamed into place.
// gui-worker: file system
pub fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let part = path.with_file_name(format!(".buddy-part-{}", &buddy_adb::shell::marker()[..16]));
    let r = (|| {
        let mut f = create_private(&part)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        fs::rename(&part, path)
    })();
    if r.is_err() {
        let _ = fs::remove_file(&part);
    }
    r
}

/// The phone's state, read (the defaults when there is none or it can't
/// be read).
// gui-worker: file system
pub fn load_state(phone: &PhoneId) -> PhoneState {
    let p = state_file(phone);
    match fs::read(&p) {
        Ok(b) if b.len() < 4 * 1024 * 1024 => serde_json::from_slice(&b).unwrap_or_default(),
        _ => PhoneState::default(),
    }
}

// gui-worker: file system
pub fn save_state(phone: &PhoneId, st: &PhoneState) -> Result<(), String> {
    let p = state_file(phone);
    if let Some(d) = p.parent() {
        private_dir(d).map_err(|e| format!("the backup settings can't be kept: {e}"))?;
    }
    let b = serde_json::to_vec_pretty(st).map_err(|e| e.to_string())?;
    write_private(&p, &b).map_err(|e| format!("the backup settings can't be kept: {e}"))
}

// --- dates ----------------------------------------------------------------

/// (year, month, day, hour, minute, second) of a Unix time, UTC.
pub fn civil(secs: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // (Howard Hinnant's days_from_civil, inverted)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = if m <= 2 { y + 1 } else { y };
    (
        y,
        m,
        d,
        (rem / 3600) as u32,
        (rem % 3600 / 60) as u32,
        (rem % 60) as u32,
    )
}

/// "2026-12-04 13:05:22 UTC".
pub fn utc_text(secs: i64) -> String {
    let (y, mo, d, h, mi, s) = civil(secs);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02} UTC")
}

pub fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

// --- the manifest -----------------------------------------------------------

/// One file copied and verified.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub phone: Vec<u8>,
    pub size: u64,
    pub mtime: i64,
    pub sha256: String,
    /// The copy, relative to the phone's folder.
    pub pc: PathBuf,
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|c| format!("{c:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

/// A path's bytes (on Unix exactly; elsewhere as text).
fn os_bytes(p: &Path) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        p.as_os_str().as_bytes().to_vec()
    }
    #[cfg(not(unix))]
    {
        p.to_string_lossy().replace('\\', "/").into_bytes()
    }
}

fn os_path(b: &[u8]) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        PathBuf::from(std::ffi::OsStr::from_bytes(b))
    }
    #[cfg(not(unix))]
    {
        PathBuf::from(String::from_utf8_lossy(b).into_owned())
    }
}

/// Bytes as JSON: text where it is UTF-8, else hex under the other key.
fn put_bytes(m: &mut serde_json::Map<String, serde_json::Value>, k: &str, b: &[u8]) {
    match std::str::from_utf8(b) {
        Ok(s) => m.insert(k.into(), s.into()),
        Err(_) => m.insert(format!("{k}x"), hex(b).into()),
    };
}

fn get_bytes(v: &serde_json::Value, k: &str) -> Option<Vec<u8>> {
    if let Some(s) = v.get(k).and_then(serde_json::Value::as_str) {
        return Some(s.as_bytes().to_vec());
    }
    unhex(v.get(format!("{k}x"))?.as_str()?)
}

impl Entry {
    pub fn to_line(&self) -> String {
        let mut m = serde_json::Map::new();
        put_bytes(&mut m, "p", &self.phone);
        m.insert("s".into(), self.size.into());
        m.insert("m".into(), self.mtime.into());
        m.insert("h".into(), self.sha256.clone().into());
        put_bytes(&mut m, "f", &os_bytes(&self.pc));
        serde_json::Value::Object(m).to_string()
    }

    pub fn parse(line: &str) -> Option<Entry> {
        let v: serde_json::Value = serde_json::from_str(line).ok()?;
        let pc = os_path(&get_bytes(&v, "f")?);
        // (a copy's place is inside the phone's folder: never `..` or a
        // root, whatever the file says)
        if pc.is_absolute()
            || pc
                .components()
                .any(|c| !matches!(c, std::path::Component::Normal(_)))
        {
            return None;
        }
        let sha256 = v.get("h")?.as_str()?.to_owned();
        if sha256.len() != 64 || !sha256.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        Some(Entry {
            phone: get_bytes(&v, "p")?,
            size: v.get("s")?.as_u64()?,
            mtime: v.get("m")?.as_i64()?,
            sha256,
            pc,
        })
    }
}

/// The manifest of one phone's folder: the last entry of each phone path.
#[derive(Debug, Default)]
pub struct Manifest {
    pub entries: HashMap<Vec<u8>, Entry>,
    /// Lines read (superseded ones too): compacted when far more than
    /// the entries.
    pub lines: usize,
    /// Lines that could not be read (a cut write): skipped.
    pub bad: usize,
}

// gui-worker: the manifest is read and written by the backup's worker
impl Manifest {
    pub fn path(phone_dir: &Path) -> PathBuf {
        phone_dir.join(MANIFEST_DIR).join(MANIFEST)
    }

    pub fn load(phone_dir: &Path) -> Result<Manifest, String> {
        let p = Self::path(phone_dir);
        let f = match fs::File::open(&p) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Manifest::default()),
            Err(e) => return Err(format!("the backup's manifest can't be read: {e}")),
        };
        let mut m = Manifest::default();
        for line in std::io::BufReader::new(f).split(b'\n') {
            let line = line.map_err(|e| format!("the backup's manifest can't be read: {e}"))?;
            if line.is_empty() {
                continue;
            }
            m.lines += 1;
            match std::str::from_utf8(&line).ok().and_then(Entry::parse) {
                Some(e) => {
                    m.entries.insert(e.phone.clone(), e);
                }
                None => m.bad += 1,
            }
        }
        Ok(m)
    }

    /// Rewritten with one line per entry (a part file renamed into place).
    pub fn compact(&mut self, phone_dir: &Path) -> Result<(), String> {
        let mut out = String::new();
        let mut all: Vec<&Entry> = self.entries.values().collect();
        all.sort_by(|a, b| a.phone.cmp(&b.phone));
        for e in all {
            out.push_str(&e.to_line());
            out.push('\n');
        }
        write_private(&Self::path(phone_dir), out.as_bytes())
            .map_err(|e| format!("the backup's manifest can't be written: {e}"))?;
        self.lines = self.entries.len();
        self.bad = 0;
        Ok(())
    }

    /// The copies of this computer the manifest names (folded as this
    /// computer compares names).
    fn owned(&self) -> HashSet<String> {
        self.entries
            .values()
            .map(|e| Fold::LOCAL.key(&e.pc.to_string_lossy()))
            .collect()
    }
}

/// Appends verified entries to the manifest (each batch flushed to disk
/// before the run goes on: a cut power keeps what was verified).
struct Appender {
    file: fs::File, // gui-ok: a type only (the appender is the worker's)
}

// gui-worker: the backup's worker
impl Appender {
    fn open(phone_dir: &Path) -> Result<Appender, String> {
        let dir = phone_dir.join(MANIFEST_DIR);
        private_dir(&dir).map_err(|e| format!("the backup's manifest can't be made: {e}"))?;
        let p = dir.join(MANIFEST);
        let mut o = fs::OpenOptions::new();
        o.append(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        let file = o
            .open(&p)
            .map_err(|e| format!("the backup's manifest can't be written: {e}"))?;
        Ok(Appender { file })
    }

    fn add(&mut self, entries: &[Entry]) -> Result<(), String> {
        if entries.is_empty() {
            return Ok(());
        }
        let mut s = String::new();
        for e in entries {
            s.push_str(&e.to_line());
            s.push('\n');
        }
        self.file
            .write_all(s.as_bytes())
            .and_then(|()| self.file.sync_data())
            .map_err(|e| format!("the backup's manifest can't be written: {e}"))
    }
}

// --- the sources ------------------------------------------------------------

/// Which of the sources are on the phone (a STAT each: nothing is read or
/// changed). The config's sources get `present` set; known folders the
/// config lacks are added.
// gui-worker: the backup's worker
pub fn detect(dev: &Device, cfg: &mut Config, cancel: &Cancel) -> Result<(), String> {
    for (l, p) in KNOWN {
        if !cfg.sources.iter().any(|s| s.path == *p) {
            cfg.sources.push(SourceCfg {
                label: (*l).into(),
                path: (*p).into(),
                on: true,
                present: None,
                custom: false,
            });
        }
    }
    let ctl = Ctl::timeout(Duration::from_secs(20)).with_cancel(cancel);
    let mut s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl).map_err(|e| e.to_string())?;
    for src in &mut cfg.sources {
        let st = s.stat(src.path.as_bytes()).map_err(|e| e.to_string())?;
        src.present = Some(st.is_some_and(|st| st.is_dir()));
    }
    if s.usable() {
        s.quit();
    }
    Ok(())
}

/// Whether a phone path is in the shared storage (the only place a
/// backup reads from).
pub fn in_storage(path: &[u8]) -> bool {
    let n = fileops::normalize(path);
    let under =
        |root: &[u8]| n == root || (n.starts_with(root) && n.get(root.len()) == Some(&b'/'));
    under(b"/sdcard") || under(b"/storage") || under(b"/data/media") || under(b"/mnt/sdcard")
}

/// A source left out of a run: (its label, why).
pub type Left = (String, String);

/// A source as the run uses it: its label, the path as configured and
/// as the phone resolves it.
#[derive(Clone, Debug)]
pub struct Resolved {
    pub label: String,
    pub path: Vec<u8>,
    pub real: Vec<u8>,
}

/// The sources switched on, resolved on the phone and guarded: one
/// outside the shared storage (as given or as resolved) or not there is
/// left with why; one inside another is left too (backed up with the
/// outer one), and so is the second of two that are one folder.
// gui-worker: the backup's worker
pub fn resolve_sources(
    dev: &Device,
    cfg: &Config,
    cancel: &Cancel,
) -> Result<(Vec<Resolved>, Vec<Left>), String> {
    let on: Vec<&SourceCfg> = cfg.sources.iter().filter(|s| s.on).collect();
    let mut left = Vec::new();
    let paths: Vec<Vec<u8>> = on.iter().map(|s| s.path.as_bytes().to_vec()).collect();
    let real = files::resolve(dev, &paths, cancel).map_err(|e| e.to_string())?;
    let mut ok: Vec<(Resolved, Option<(u64, u64)>)> = Vec::new();
    for (s, r) in on.iter().zip(real) {
        if !in_storage(s.path.as_bytes()) || (!r.path.is_empty() && !in_storage(&r.path)) {
            left.push((
                s.label.clone(),
                "not in the phone's shared storage: only /sdcard (/storage) is backed up".into(),
            ));
            continue;
        }
        if r.path.is_empty() && r.id.is_none() {
            left.push((s.label.clone(), "not on this phone".into()));
            continue;
        }
        let real = if r.path.is_empty() {
            fileops::normalize(s.path.as_bytes())
        } else {
            fileops::normalize(&r.path)
        };
        ok.push((
            Resolved {
                label: s.label.clone(),
                path: s.path.as_bytes().to_vec(),
                real,
            },
            r.id,
        ));
    }
    let mut out: Vec<Resolved> = Vec::new();
    for (k, (r, id)) in ok.iter().enumerate() {
        let same = ok[..k]
            .iter()
            .find(|(o, oid)| (id.is_some() && id == oid) || o.real == r.real);
        if let Some((o, _)) = same {
            left.push((r.label.clone(), format!("the same folder as {}", o.label)));
            continue;
        }
        if let Some((o, _)) = ok
            .iter()
            .find(|(o, _)| o.real != r.real && fileops::into_itself(&o.real, &r.real))
        {
            left.push((
                r.label.clone(),
                format!("inside {}: backed up with it", o.label),
            ));
            continue;
        }
        out.push(r.clone());
    }
    Ok((out, left))
}

// --- the plan ---------------------------------------------------------------

/// Why a file is in the plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Not in the manifest.
    New,
    /// In it, with another size or time: copied beside the old copy.
    Changed,
    /// In it, but its copy is gone from this computer: copied again.
    Missing,
    /// A file of its name and size is in its place already (a copy an
    /// earlier run made but did not verify, or the user's): hashed, and
    /// taken when it is the same; else copied under another name.
    Adopt,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub src: Vec<u8>,
    pub size: u64,
    pub mtime: i64,
    /// The place on this computer (absolute).
    pub dst: PathBuf,
    pub kind: Kind,
    /// The source's label.
    pub source: usize,
}

/// What a run would do.
#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub phone_dir: PathBuf,
    pub sources: Vec<String>,
    pub items: Vec<Item>,
    /// Files backed up already and unchanged.
    pub unchanged: u64,
    pub unchanged_bytes: u64,
    /// Sources left out, and why.
    pub left: Vec<(String, String)>,
    /// Hidden files and folders (a dot first: thumbnails, the trash,
    /// files still being written) and links left out.
    pub hidden: u64,
    pub links: u64,
    /// Files per source (all of them, backed up or not).
    pub per_source: Vec<u64>,
}

impl Plan {
    pub fn bytes(&self) -> u64 {
        self.items.iter().map(|i| i.size).sum()
    }

    pub fn count(&self, k: Kind) -> usize {
        self.items.iter().filter(|i| i.kind == k).count()
    }

    /// One line: "12 new, 1 changed (34 MB); 400 backed up already".
    pub fn summary(&self) -> String {
        let new = self.count(Kind::New) + self.count(Kind::Adopt);
        let changed = self.count(Kind::Changed);
        let missing = self.count(Kind::Missing);
        let mut s = format!(
            "{new} new, {changed} changed{} ({}); {} backed up already",
            if missing > 0 {
                format!(", {missing} whose copy is gone from this computer")
            } else {
                String::new()
            },
            human_bytes(self.bytes()),
            self.unchanged
        );
        if !self.left.is_empty() {
            s.push_str(&format!("; {} source(s) left out", self.left.len()));
        }
        s
    }
}

/// A phone name's path under the source's folder (each part mapped to a
/// name this computer takes).
fn local_rel(rel: &[u8]) -> PathBuf {
    let mut p = PathBuf::new();
    for part in rel.split(|&c| c == b'/').filter(|p| !p.is_empty()) {
        p.push(files::local_name(part).0);
    }
    p
}

/// The names in a folder of this computer, folded: (key -> the name).
// gui-worker: the backup's worker
fn names_in(dir: &Path) -> HashMap<String, std::ffi::OsString> {
    let mut m = HashMap::new();
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            let n = e.file_name();
            m.insert(Fold::LOCAL.key_os(&n), n);
        }
    }
    m
}

/// Picks the places on this computer, folder by folder.
struct Places {
    /// Per folder: the names there before the run (folded).
    existing: HashMap<PathBuf, HashMap<String, std::ffi::OsString>>,
    /// Per folder: the names this plan gave out (folded).
    taken: HashMap<PathBuf, HashSet<String>>,
    /// The manifest's copies (folded, relative to the phone's folder).
    owned: HashSet<String>,
    phone_dir: PathBuf,
}

// gui-worker: the backup's worker
impl Places {
    /// The place for a file named `name` in `dir`, and whether a file of
    /// its name is there that the manifest does not know (an adopt
    /// candidate, when its size is the same).
    fn pick(&mut self, dir: &Path, name: std::ffi::OsString, size: u64) -> (PathBuf, bool) {
        let existing = self
            .existing
            .entry(dir.to_path_buf())
            .or_insert_with(|| names_in(dir));
        let taken = self.taken.entry(dir.to_path_buf()).or_default();
        let key = Fold::LOCAL.key_os(&name);
        if !taken.contains(&key) {
            match existing.get(&key) {
                None => {
                    taken.insert(key);
                    return (dir.join(name), false);
                }
                Some(there) => {
                    let p = dir.join(there);
                    let rel = p
                        .strip_prefix(&self.phone_dir)
                        .map(|r| Fold::LOCAL.key(&r.to_string_lossy()))
                        .unwrap_or_default();
                    let same_size =
                        fs::symlink_metadata(&p).is_ok_and(|m| m.is_file() && m.len() == size);
                    if !self.owned.contains(&rel) && same_size {
                        taken.insert(key);
                        return (p, true);
                    }
                }
            }
        }
        // a free name: `name (2).ext`, ... - free of the plan's names and
        // of those there
        let s = name.to_string_lossy().into_owned();
        let (stem, ext) = buddy_device::transfer::split_ext(&s);
        for k in 2u32.. {
            let c = std::ffi::OsString::from(format!("{stem} ({k}){ext}"));
            let ck = Fold::LOCAL.key_os(&c);
            if !taken.contains(&ck) && !existing.contains_key(&ck) {
                taken.insert(ck);
                return (dir.join(c), false);
            }
        }
        unreachable!()
    }
}

/// What the plan's walk saw, for the status line.
pub type OnStatus<'a> = &'a mut dyn FnMut(&str);

/// Lists the sources on the phone and decides what to copy. Reads only.
// gui-worker: the backup's worker
pub fn plan(
    dev: &Device,
    phone: &PhoneId,
    cfg: &Config,
    cancel: &Cancel,
    on_status: OnStatus<'_>,
) -> Result<Plan, String> {
    let target = cfg
        .target
        .clone()
        .filter(|t| t.is_absolute())
        .ok_or("choose the folder on this computer the backup goes to")?;
    let phone_dir = target.join(phone.folder());
    let manifest = Manifest::load(&phone_dir)?;
    on_status("resolving the folders on the phone");
    let (sources, left) = resolve_sources(dev, cfg, cancel)?;
    if sources.is_empty() {
        return Err(if left.is_empty() {
            "no folder is chosen to back up".into()
        } else {
            format!(
                "none of the chosen folders can be backed up ({})",
                left.iter()
                    .map(|(l, w)| format!("{l}: {w}"))
                    .collect::<Vec<_>>()
                    .join("; ")
            )
        });
    }
    let mut places = Places {
        existing: HashMap::new(),
        taken: HashMap::new(),
        owned: manifest.owned(),
        phone_dir: phone_dir.clone(),
    };
    let mut plan = Plan {
        phone_dir: phone_dir.clone(),
        sources: sources.iter().map(|s| s.label.clone()).collect(),
        left,
        per_source: vec![0; sources.len()],
        ..Default::default()
    };
    let ctl = Ctl::stall(STALL).with_cancel(cancel);
    let mut s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl).map_err(|e| e.to_string())?;
    let mut seen = 0usize;
    // (each source's folder names: two labels that map to one name here
    // get a number)
    let mut labels: HashSet<String> = HashSet::new();
    for (k, src) in sources.iter().enumerate() {
        on_status(&format!("listing {}", src.label));
        let (label_name, _) = buddy_device::transfer::unique_name(
            &mut labels,
            files::local_name(src.label.as_bytes()).0,
            Fold::LOCAL,
        );
        let base = phone_dir.join(label_name);
        // (listed as configured: the manifest's paths stay the same
        // whatever the phone resolves them to)
        let mut stack: Vec<(Vec<u8>, Vec<u8>)> = vec![(src.path.clone(), Vec::new())];
        while let Some((dir, rel)) = stack.pop() {
            if cancel.is_cancelled() {
                return Err("cancelled".into());
            }
            let list = match s.list(&dir, MAX_ENTRIES) {
                Ok(l) => l,
                Err(e) if e.is_connection() || e == AdbError::Cancelled => {
                    return Err(e.to_string());
                }
                // (a folder the shell may not read: left, the rest goes on)
                Err(_) => {
                    if rel.is_empty() {
                        plan.left
                            .push((src.label.clone(), "it can't be read on this phone".into()));
                    }
                    if !s.usable() {
                        s = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl)
                            .map_err(|e| e.to_string())?;
                    }
                    continue;
                }
            };
            for e in list {
                seen += 1;
                if seen > MAX_ITEMS {
                    return Err("over a million files in the chosen folders".into());
                }
                if e.name.first() == Some(&b'.') {
                    plan.hidden += 1;
                    continue;
                }
                let path = files::join(&dir, &e.name);
                let rel = if rel.is_empty() {
                    e.name.clone()
                } else {
                    files::join(&rel, &e.name)
                };
                if e.stat.is_dir() {
                    stack.push((path, rel));
                    continue;
                }
                if !e.stat.is_file() {
                    plan.links += 1;
                    continue;
                }
                plan.per_source[k] += 1;
                let (size, mtime) = (e.stat.size, e.stat.mtime);
                let known = manifest.entries.get(&path);
                let kind = match known {
                    Some(m) if m.size == size && m.mtime == mtime => {
                        let there = fs::symlink_metadata(phone_dir.join(&m.pc))
                            .is_ok_and(|x| x.is_file() && x.len() == m.size);
                        if there {
                            plan.unchanged += 1;
                            plan.unchanged_bytes += size;
                            continue;
                        }
                        Kind::Missing
                    }
                    Some(_) => Kind::Changed,
                    None => Kind::New,
                };
                let (dir_pc, name) = if cfg.by_date {
                    let (y, m, ..) = civil(mtime);
                    (
                        base.join(format!("{y:04}")).join(format!("{y:04}-{m:02}")),
                        files::local_name(&e.name).0,
                    )
                } else {
                    let r = local_rel(&rel);
                    let name = r.file_name().map(|n| n.to_os_string()).unwrap_or_default();
                    (
                        r.parent()
                            .map(|p| base.join(p))
                            .unwrap_or_else(|| base.clone()),
                        name,
                    )
                };
                let (dst, adopt) = places.pick(&dir_pc, name, size);
                let kind = if adopt && kind == Kind::New {
                    Kind::Adopt
                } else {
                    kind
                };
                plan.items.push(Item {
                    src: path,
                    size,
                    mtime,
                    dst,
                    kind,
                    source: k,
                });
            }
        }
    }
    if s.usable() {
        s.quit();
    }
    // (oldest first: an interrupted run has the older files)
    plan.items
        .sort_by(|a, b| a.mtime.cmp(&b.mtime).then(a.src.cmp(&b.src)));
    Ok(plan)
}

// --- the run ------------------------------------------------------------------

/// How far a run is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub phase: String,
    pub files_done: u64,
    pub files_total: u64,
    pub bytes_done: u64,
    pub bytes_total: u64,
    /// The file now (for the pane only; never logged).
    pub current: String,
}

/// What a run did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    pub copied: u64,
    pub bytes: u64,
    /// Files found here already and verified the same (not copied).
    pub adopted: u64,
    pub unchanged: u64,
    /// Copies that did not verify (removed again: copied next run).
    pub not_verified: u64,
    /// Files that failed, each with why (the pane only; at most 1000).
    pub errors: Vec<(String, String)>,
    pub errors_more: u64,
    /// The run stopped before its end (why).
    pub stopped: Option<String>,
    pub left: Vec<(String, String)>,
    pub phone_dir: PathBuf,
}

impl Outcome {
    fn error(&mut self, what: String, why: String) {
        if self.errors.len() < 1000 {
            self.errors.push((what, why));
        } else {
            self.errors_more += 1;
        }
    }

    pub fn failed(&self) -> u64 {
        self.errors.len() as u64 + self.errors_more
    }

    pub fn summary(&self) -> String {
        let mut s = format!(
            "{} copied ({}), {} backed up already",
            self.copied,
            human_bytes(self.bytes),
            self.unchanged + self.adopted
        );
        if self.not_verified > 0 {
            s.push_str(&format!(
                ", {} did not verify (copied again next run)",
                self.not_verified
            ));
        }
        if self.failed() > 0 {
            s.push_str(&format!(", {} failed", self.failed()));
        }
        if let Some(w) = &self.stopped {
            s.push_str(&format!(" - stopped: {w}; the next run goes on from here"));
        }
        s
    }
}

/// A copy waiting for the phone's hash.
struct ToVerify {
    item: Item,
    local: String,
    /// The copy was made by this run (else it was there: never removed).
    made: bool,
}

/// Lane messages.
enum Msg {
    Bytes(u64),
    Current(String),
    Copied(Item, String),
    Failed(Item, String),
}

/// The file's name for the pane.
fn shown(p: &[u8]) -> String {
    buddy_adb::text::show_bytes(p, 200)
}

/// Copies the plan's files, verifies them and keeps them in the manifest.
/// Never writes to the phone.
// gui-worker: the backup's worker
pub fn run(
    dev: &Device,
    plan: Plan,
    lanes: usize,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> Result<Outcome, String> {
    let phone_dir = plan.phone_dir.clone();
    private_dir(&phone_dir).map_err(|e| format!("{}: {e}", phone_dir.display()))?;
    // (one run per phone folder: a phone on USB and over Wi-Fi at once is
    // two sessions - the second run's sweep would take the first one's part
    // files; review 0.2.0 robustness L1)
    let _lock = RunLock::take(&phone_dir)?;
    sweep_parts(&phone_dir);
    let mut manifest = Manifest::load(&phone_dir)?;
    if manifest.lines > 2 * manifest.entries.len() + 1000 || manifest.bad > 0 {
        manifest.compact(&phone_dir)?;
    }
    let mut app = Appender::open(&phone_dir)?;
    let mut out = Outcome {
        unchanged: plan.unchanged,
        left: plan.left.clone(),
        phone_dir: phone_dir.clone(),
        ..Default::default()
    };
    let mut p = Progress {
        phase: "checking copies already here".into(),
        files_total: plan.items.len() as u64,
        bytes_total: plan.bytes(),
        ..Default::default()
    };
    on_progress(&p);
    let (adopt, mut copy): (Vec<Item>, Vec<Item>) =
        plan.items.into_iter().partition(|i| i.kind == Kind::Adopt);
    // 1. files here already: the same as the phone's? (hashed, never copied
    // again; another file of the name stays, the phone's goes beside it)
    let mut places = Places {
        existing: HashMap::new(),
        taken: HashMap::new(),
        owned: manifest.owned(),
        phone_dir: phone_dir.clone(),
    };
    // (the names the plan gave out are not free for another)
    for it in adopt.iter().chain(&copy) {
        if let (Some(d), Some(n)) = (it.dst.parent(), it.dst.file_name()) {
            places
                .taken
                .entry(d.to_path_buf())
                .or_default()
                .insert(Fold::LOCAL.key_os(n));
        }
    }
    for chunk in adopt.chunks(VERIFY_BATCH) {
        if cancel.is_cancelled() {
            out.stopped = Some("cancelled".into());
            return Ok(out);
        }
        let mut batch = Vec::new();
        for it in chunk {
            match crate::fileops::sha256_local(&it.dst, cancel) {
                Ok(h) => batch.push(ToVerify {
                    item: it.clone(),
                    local: h,
                    made: false,
                }),
                Err(e) => out.error(it.dst.display().to_string(), e.to_string()),
            }
        }
        let (good, bad) = match verify(dev, &phone_dir, batch, cancel) {
            Ok(x) => x,
            Err(e) => {
                out.stopped = Some(e);
                return Ok(out);
            }
        };
        app.add(&good)?;
        out.adopted += good.len() as u64;
        for g in &good {
            p.files_done += 1;
            p.bytes_done += g.size;
        }
        for b in bad {
            // (not the same file: copied under a free name)
            let dir = b
                .item
                .dst
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_default();
            let name = b
                .item
                .dst
                .file_name()
                .map(|n| n.to_os_string())
                .unwrap_or_default();
            // (its own name is taken: the plan gave it, and a file is there)
            let (dst, _) = places.pick(&dir, name, u64::MAX);
            copy.push(Item {
                dst,
                kind: Kind::New,
                ..b.item
            });
        }
        on_progress(&p);
    }
    // 2. the copies, on lanes; verified in batches as they come
    p.phase = "copying".into();
    on_progress(&p);
    let lanes = lanes.clamp(1, 8).min(copy.len().max(1));
    let stop = cancel.child();
    let (qtx, qrx) = crossbeam_channel::unbounded::<Item>();
    for it in copy {
        let _ = qtx.send(it);
    }
    drop(qtx);
    let (mtx, mrx) = crossbeam_channel::unbounded::<Msg>();
    let mut pending: Vec<ToVerify> = Vec::new();
    let mut fatal: Option<String> = None;
    let lane_results: Vec<Result<(), String>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..lanes)
            .map(|_| {
                let (q, m, stop) = (qrx.clone(), mtx.clone(), stop.clone());
                scope.spawn(move || {
                    let r = lane(dev, &q, &m, &stop);
                    if r.is_err() {
                        stop.cancel();
                    }
                    r
                })
            })
            .collect();
        drop(mtx);
        for msg in mrx.iter() {
            match msg {
                Msg::Bytes(n) => p.bytes_done += n,
                Msg::Current(c) => p.current = c,
                Msg::Copied(item, local) => {
                    p.files_done += 1;
                    pending.push(ToVerify {
                        item,
                        local,
                        made: true,
                    });
                }
                Msg::Failed(item, why) => {
                    p.files_done += 1;
                    out.error(shown(&item.src), why);
                }
            }
            if pending.len() >= VERIFY_BATCH && fatal.is_none() {
                let batch = std::mem::take(&mut pending);
                if let Err(e) = settle(dev, &phone_dir, batch, &mut app, &mut out, cancel) {
                    fatal = Some(e);
                    stop.cancel();
                }
            }
            on_progress(&p);
        }
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or(Err("a copy lane stopped".into())))
            .collect()
    });
    // 3. the rest verified (also after a cancel or a cut cable: what was
    // copied is kept when the phone still answers; else the next run
    // finds it by name and size)
    if fatal.is_none() && !pending.is_empty() {
        p.phase = "verifying".into();
        on_progress(&p);
        let batch = std::mem::take(&mut pending);
        // (a run that goes on: its own cancel stops the verify at once;
        // one cancelled already verifies what it copied within
        // LAST_VERIFY, then stops - the next run finds the rest by name and
        // size and hashes it; review 0.2.0 robustness L4)
        let r = if cancel.is_cancelled() {
            let scope = buddy_adb::ctl::Scope {
                cancel: Cancel::new(),
                deadline: Some(Instant::now() + LAST_VERIFY),
            };
            let c = scope.cancel.clone();
            buddy_adb::ctl::with_scope(scope, || {
                settle(dev, &phone_dir, batch, &mut app, &mut out, &c)
            })
        } else {
            settle(dev, &phone_dir, batch, &mut app, &mut out, cancel)
        };
        if let Err(e) = r {
            fatal = Some(e);
        }
    }
    let lane_err = lane_results.into_iter().find_map(Result::err);
    if let Some(e) = fatal.or(lane_err) {
        out.stopped = Some(e);
    } else if cancel.is_cancelled() {
        out.stopped = Some("cancelled".into());
    }
    log::info!(
        "backup: {} copied, {} adopted, {} unchanged, {} not verified, {} failed{}",
        out.copied,
        out.adopted,
        out.unchanged,
        out.not_verified,
        out.failed(),
        if out.stopped.is_some() {
            " (stopped early)"
        } else {
            ""
        }
    );
    Ok(out)
}

/// The phone's hashes of a batch: the copies that match go to the
/// manifest; one this run made that does not is removed again.
// gui-worker: the backup's worker
fn settle(
    dev: &Device,
    phone_dir: &Path,
    batch: Vec<ToVerify>,
    app: &mut Appender,
    out: &mut Outcome,
    cancel: &Cancel,
) -> Result<(), String> {
    let (good, bad) = verify(dev, phone_dir, batch, cancel)?;
    app.add(&good)?;
    out.copied += good.len() as u64;
    out.bytes += good.iter().map(|g| g.size).sum::<u64>();
    for b in bad {
        out.not_verified += 1;
        if b.made {
            let _ = fs::remove_file(&b.item.dst);
        }
        out.error(
            shown(&b.item.src),
            "the copy differs from the phone's file (SHA-256): removed again, copied next run"
                .into(),
        );
    }
    Ok(())
}

/// The batch's phone hashes compared: (the manifest's new entries, the
/// copies that differ).
// gui-worker: the backup's worker
fn verify(
    dev: &Device,
    phone_dir: &Path,
    batch: Vec<ToVerify>,
    cancel: &Cancel,
) -> Result<(Vec<Entry>, Vec<ToVerify>), String> {
    if batch.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let paths: Vec<Vec<u8>> = batch.iter().map(|b| b.item.src.clone()).collect();
    let sums = fileops::sha256_many(dev, &paths, cancel).map_err(|e| e.to_string())?;
    let mut good = Vec::new();
    let mut bad = Vec::new();
    for (b, phone_sum) in batch.into_iter().zip(sums) {
        if phone_sum.as_deref() == Some(b.local.as_str()) {
            let pc = b
                .item
                .dst
                .strip_prefix(phone_dir)
                .map(Path::to_path_buf)
                .unwrap_or_else(|_| b.item.dst.clone());
            good.push(Entry {
                phone: b.item.src.clone(),
                size: b.item.size,
                mtime: b.item.mtime,
                sha256: b.local,
                pc,
            });
        } else {
            bad.push(b);
        }
    }
    Ok((good, bad))
}

/// One lane: files from the queue, each into a part file of its own,
/// put in place only while its name is free, hashed back from the disk.
/// Err: the connection (or a cancel, or a full disk) - everything stops.
// gui-worker: the backup's lanes
fn lane(
    dev: &Device,
    q: &crossbeam_channel::Receiver<Item>,
    m: &crossbeam_channel::Sender<Msg>,
    stop: &Cancel,
) -> Result<(), String> {
    let ctl = Ctl::stall(STALL).with_cancel(stop);
    dev.still_same(stop).map_err(|e| e.to_string())?;
    let mut sync = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl).map_err(|e| e.to_string())?;
    while let Ok(item) = q.recv() {
        if stop.is_cancelled() {
            return Err("cancelled".into());
        }
        if !sync.usable() {
            dev.still_same(stop).map_err(|e| e.to_string())?;
            sync = Sync::open(&dev.adb, &dev.t, &dev.features, &ctl).map_err(|e| e.to_string())?;
        }
        let _ = m.send(Msg::Current(shown(&item.src)));
        match copy_one(&mut sync, &item, m, stop) {
            Ok(h) => {
                let _ = m.send(Msg::Copied(item, h));
            }
            Err(Stop::File(why, counted)) => {
                let _ = m.send(Msg::Bytes(item.size.saturating_sub(counted)));
                let _ = m.send(Msg::Failed(item, why));
            }
            Err(Stop::All(why)) => return Err(why),
        }
    }
    if sync.usable() {
        sync.quit();
    }
    Ok(())
}

enum Stop {
    /// This file only (why, its bytes counted so far).
    File(String, u64),
    All(String),
}

// gui-worker: the backup's lanes
fn copy_one(
    sync: &mut Sync,
    item: &Item,
    m: &crossbeam_channel::Sender<Msg>,
    stop: &Cancel,
) -> Result<String, Stop> {
    let local = |e: std::io::Error, counted: u64| {
        if e.kind() == std::io::ErrorKind::StorageFull {
            Stop::All(format!("this computer's disk is full: {e}"))
        } else {
            Stop::File(format!("{}: {e}", item.dst.display()), counted)
        }
    };
    let dir = item.dst.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir).map_err(|e| local(e, 0))?;
    let part = dir.join(format!(".buddy-part-{}", &buddy_adb::shell::marker()[..16]));
    let file = create_private(&part).map_err(|e| local(e, 0))?;
    let mut w = BufWriter::new(file);
    let mut last = 0u64;
    let got = sync.recv(&item.src, &mut w, &mut |n| {
        let _ = m.send(Msg::Bytes(n - last));
        last = n;
    });
    let r = match got {
        Ok(n) => w
            .flush()
            .and_then(|()| w.get_ref().sync_all())
            .map(|()| n)
            .map_err(|e| local(e, last)),
        Err(AdbError::Cancelled) => Err(Stop::All("cancelled".into())),
        Err(e) if e.is_connection() || e == AdbError::Timeout => Err(Stop::All(e.to_string())),
        Err(e) => Err(Stop::File(e.to_string(), last)),
    };
    drop(w);
    let n = match r {
        Ok(n) => n,
        Err(e) => {
            let _ = fs::remove_file(&part);
            return Err(e);
        }
    };
    if !sync.size_is(item.size, n) {
        let _ = fs::remove_file(&part);
        return Err(Stop::File(
            format!(
                "changed on the phone while it was copied ({n} bytes, listed {}): copied next run",
                item.size
            ),
            last,
        ));
    }
    if let Err(e) = place_local(&part, &item.dst, false) {
        let _ = fs::remove_file(&part);
        return Err(local(e, last));
    }
    if item.mtime > 0
        && let Ok(f) = fs::OpenOptions::new().write(true).open(&item.dst)
    {
        let _ = f.set_modified(UNIX_EPOCH + Duration::from_secs(item.mtime as u64));
    }
    crate::fileops::sha256_local(&item.dst, stop).map_err(|e| match e {
        AdbError::Cancelled => Stop::All("cancelled".into()),
        e => Stop::File(e.to_string(), last),
    })
}

/// How long a cancelled run still verifies what it copied.
pub const LAST_VERIFY: Duration = Duration::from_secs(30);

/// What a second run of one phone is told.
pub const RUNS_ALREADY: &str = "a backup of this phone runs already (over the other connection): it goes on, this one is not started";

/// The phone folders whose run is in this process.
static RUNNING: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// One run of a phone folder at a time: in this process (a phone on USB
/// and over Wi-Fi is two sessions) and between processes (an OS lock on
/// `.buddy-backup/lock`, which a killed program's system lets go). Held
/// until dropped.
pub struct RunLock {
    key: PathBuf,
    /// The OS lock (None where the file system has none: the in-process
    /// one still holds).
    _file: Option<fs::File>, // gui-ok: a type only (the lock is the worker's)
}

// gui-worker: the backup's worker
impl RunLock {
    pub fn take(phone_dir: &Path) -> Result<RunLock, String> {
        let key = fs::canonicalize(phone_dir).unwrap_or_else(|_| phone_dir.to_path_buf());
        {
            let mut r = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
            if r.contains(&key) {
                return Err(RUNS_ALREADY.into());
            }
            r.push(key.clone());
        }
        let lock = RunLock { key, _file: None };
        let dir = phone_dir.join(MANIFEST_DIR);
        private_dir(&dir).map_err(|e| format!("the backup's folder can't be made: {e}"))?;
        let mut o = fs::OpenOptions::new();
        o.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        let mut f = o
            .open(dir.join("lock"))
            .map_err(|e| format!("the backup's lock can't be made: {e}"))?;
        match f.try_lock() {
            Ok(()) => {
                // (who holds it, for a person looking)
                let _ = f.set_len(0);
                let _ = writeln!(f, "{}", std::process::id());
                let mut lock = lock;
                lock._file = Some(f);
                Ok(lock)
            }
            Err(fs::TryLockError::WouldBlock) => Err(
                "a backup of this phone runs already (in another axross-android-buddy): it goes on, this one is not started".into(),
            ),
            // (a file system without locks: this process's lock holds)
            Err(fs::TryLockError::Error(e)) => {
                log::debug!("backup: no file lock ({e})");
                Ok(lock)
            }
        }
    }
}

impl Drop for RunLock {
    // gui-worker: the backup's worker (the run's end)
    fn drop(&mut self) {
        let mut r = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        r.retain(|k| k != &self.key);
    }
}

/// Part files a killed run left in the phone's folder, removed (they are
/// the backup's own: `.buddy-part-` and 16 hex digits).
// gui-worker: the backup's worker
pub fn sweep_parts(phone_dir: &Path) -> u64 {
    let mut n = 0;
    let mut stack = vec![phone_dir.to_path_buf()];
    let started = Instant::now();
    while let Some(d) = stack.pop() {
        // (a huge tree is not walked for ever before a run)
        if started.elapsed() > Duration::from_secs(20) {
            break;
        }
        let Ok(rd) = fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let Ok(t) = e.file_type() else { continue };
            let name = e.file_name();
            let s = name.to_string_lossy();
            if t.is_dir() {
                stack.push(e.path());
            } else if t.is_file()
                && s.len() == ".buddy-part-".len() + 16
                && s.starts_with(".buddy-part-")
                && s[".buddy-part-".len()..]
                    .bytes()
                    .all(|c| c.is_ascii_hexdigit())
                && fs::remove_file(e.path()).is_ok()
            {
                n += 1;
            }
        }
    }
    n
}

/// The phone's identity for its backup folder: hardware serial, android_id
/// and model (read-only commands).
// gui-worker: the backup's worker
pub fn phone_id(dev: &Device) -> Result<PhoneId, String> {
    let p = buddy_device::info::props(dev, &["ro.serialno", "ro.product.model"])
        .map_err(|e| e.to_string())?;
    let id = dev
        .android_id
        .clone()
        .or_else(|| {
            dev.text(
                &Cmd::new("settings")
                    .lit("get")
                    .lit("secure")
                    .lit("android_id"),
            )
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty() && s != "null")
        })
        .ok_or("the phone's identity (android_id) can't be read")?;
    Ok(PhoneId::new(&p[0].1, &id, &p[1].1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(civil(0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(civil(1_700_000_000), (2023, 11, 14, 22, 13, 20));
        assert_eq!(civil(951_782_400), (2000, 2, 29, 0, 0, 0));
        assert_eq!(civil(-1), (1969, 12, 31, 23, 59, 59));
        assert_eq!(utc_text(1_764_850_000), "2025-12-04 12:06:40 UTC");
    }

    #[test]
    fn manifest_lines_round_trip_and_refuse_escapes() {
        let e = Entry {
            phone: b"/sdcard/DCIM/a\xff.jpg".to_vec(),
            size: 3,
            mtime: 1_700_000_000,
            sha256: "a".repeat(64),
            pc: PathBuf::from("Camera").join("a.jpg"),
        };
        assert_eq!(Entry::parse(&e.to_line()), Some(e.clone()));
        for bad in [
            r#"{"p":"/x","s":1,"m":1,"h":"aa","f":"a"}"#,
            &format!(
                r#"{{"p":"/x","s":1,"m":1,"h":"{}","f":"../a"}}"#,
                "a".repeat(64)
            ),
            &format!(
                r#"{{"p":"/x","s":1,"m":1,"h":"{}","f":"/etc/a"}}"#,
                "a".repeat(64)
            ),
        ] {
            assert_eq!(Entry::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn storage_only() {
        assert!(in_storage(b"/sdcard/DCIM"));
        assert!(in_storage(b"/storage/emulated/0/Movies"));
        assert!(!in_storage(b"/data/data/com.x"));
        assert!(!in_storage(b"/sdcard/../data"));
        assert!(!in_storage(b"/proc/self"));
    }

    #[test]
    fn phone_folder_names() {
        let p = PhoneId::new("ABC", "123", "Pixel_7 Pro");
        assert!(p.folder().starts_with("Pixel 7 Pro "), "{}", p.folder());
        assert_eq!(p.folder().len(), "Pixel 7 Pro ".len() + 8);
        let q = PhoneId::new("ABC", "124", "../..");
        assert!(!q.folder().contains('/'));
        assert_ne!(p.hash, q.hash);
    }
}
