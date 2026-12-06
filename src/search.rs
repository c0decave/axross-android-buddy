//! The file manager's quick search in subfolders (0.2.1), on a worker:
//! names below a folder that match a [`NamePattern`], to a depth and a
//! number of results, cancellable at once.
//!
//! - **The phone:** one `find` (toybox, Android 6+): the folder, `-mindepth
//!   1 -maxdepth N`, hidden names pruned unless they are shown, `-iname`
//!   with the pattern (`find_arg`: at least what it matches - the exact,
//!   folded match is made here on what comes back), `-print0` - over
//!   `exec:` (binary-clean: a name with a newline is one name). Every
//!   argument is single-quoted by [`Cmd`] (a pattern is never code: `'`,
//!   `$()`, a newline or a leading `-` stay text). A phone without `find`
//!   (Android 5 and older) is listed with `ls -R` (`-a` with hidden files)
//!   and that parsed - names with a newline are not told apart there.
//!   What matched is `lstat`ed over one sync connection (size, date,
//!   kind; a symlink is never followed).
//! - **This computer:** a walk of the folder with the same limits;
//!   symbolic links (and Windows junctions) are never followed, and a
//!   folder seen before (a bind mount: its device and inode) is not
//!   walked again - no loop.
//!
//! The search reports how many it found as it goes and ends with the
//! results (at most [`MAX_RESULTS`]: "limit reached" when there were
//! more). Nothing here logs a name or the pattern (the log's privacy
//! rule): only counts.

use std::path::Path;
use std::time::{Duration, Instant};

use buddy_adb::sync::Sync;
use buddy_adb::{AdbError, Cancel, Ctl};
use buddy_device::files::RemoteEntry;
use buddy_device::{Cmd, Device};

use crate::namepattern::NamePattern;
use crate::ops::LocalEntry;
use crate::ui::filelist::{self, Prepared};

/// How deep below the folder a search looks.
pub const MAX_DEPTH: usize = 16;
/// The most results kept (more: "limit reached").
pub const MAX_RESULTS: usize = 1000;
/// The most folders a walk of this computer enters.
pub const MAX_FOLDERS: usize = 200_000;
/// The most names read from the phone's `find` or `ls -R` (a pattern made
/// wider for `find`, or `ls -R`, may give many that do not match).
pub const MAX_NAMES: usize = 2_000_000;

/// What a search looks for.
#[derive(Clone, Debug)]
pub struct Query {
    pub pattern: NamePattern,
    /// Hidden names (a dot first) and what is in hidden folders too.
    pub hidden: bool,
    /// Apps' packages only (`.apk`, `.apks`, `.xapk`): the APK browser's.
    pub apks: bool,
    pub depth: usize,
    pub limit: usize,
}

impl Query {
    pub fn new(pattern: &str, hidden: bool, apks: bool) -> Query {
        Query {
            pattern: NamePattern::new(pattern),
            hidden,
            apks,
            depth: MAX_DEPTH,
            limit: MAX_RESULTS,
        }
    }

    /// Whether an entry named `name` (its last part) is a result.
    pub fn wanted(&self, name: &[u8], dir: bool) -> bool {
        (!self.apks || (!dir && filelist::is_package_file(name))) && self.pattern.matches(name)
    }

    /// Something to look for: a pattern, or (the APK browser) packages.
    pub fn is_empty(&self) -> bool {
        self.pattern.is_empty() && !self.apks
    }
}

/// A search's results.
pub struct Hits<T> {
    /// Each name is its path below the folder searched (`/`-separated).
    pub items: Vec<T>,
    /// There were more than the limit.
    pub limited: bool,
    /// What the user should know ("searched with ls -R", folders that
    /// could not be read).
    pub note: Option<String>,
}

/// The results as the window gets them (made ready for the table on the
/// worker: [`Prepared::found`]).
pub enum FoundItems {
    Pc(Prepared<LocalEntry>),
    Phone(Prepared<RemoteEntry>),
}

impl std::fmt::Debug for FoundItems {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FoundItems::Pc(p) => write!(f, "Pc({p:?})"),
            FoundItems::Phone(p) => write!(f, "Phone({p:?})"),
        }
    }
}

#[derive(Debug)]
pub struct SearchHits {
    pub items: FoundItems,
    pub count: usize,
    pub limited: bool,
    pub note: Option<String>,
}

/// Calls `f` at most about 5 times a second.
struct Every(Instant);

impl Every {
    fn due(&mut self) -> bool {
        if self.0.elapsed() >= Duration::from_millis(200) {
            self.0 = Instant::now();
            true
        } else {
            false
        }
    }
}

// --------------------------------------------------------------- this computer

/// Walks `root` (see the module's text). `progress(found, folders)` now
/// and then.
// gui-worker: the search's worker (ops::search)
pub fn walk_local(
    root: &Path,
    q: &Query,
    cancel: &Cancel,
    progress: &mut dyn FnMut(usize, usize),
) -> Result<Hits<LocalEntry>, AdbError> {
    let meta = std::fs::metadata(root).map_err(|e| AdbError::Fail(e.to_string()))?;
    if !meta.is_dir() {
        return Err(AdbError::Fail("not a folder".into()));
    }
    let mut seen: std::collections::HashSet<(u64, u64)> = std::collections::HashSet::new();
    if let Some(id) = file_id(&meta) {
        seen.insert(id);
    }
    // (folder, its path below the root, its depth)
    let mut stack: Vec<(std::path::PathBuf, String, usize)> =
        vec![(root.to_path_buf(), String::new(), 0)];
    let mut out: Vec<LocalEntry> = Vec::new();
    let (mut folders, mut unread) = (0usize, 0usize);
    let mut limited = false;
    let mut every = Every(Instant::now());
    'walk: while let Some((dir, rel, depth)) = stack.pop() {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        folders += 1;
        if folders > MAX_FOLDERS {
            limited = true;
            break;
        }
        let rd = match std::fs::read_dir(&dir) {
            Ok(r) => r,
            Err(_) => {
                unread += 1;
                continue;
            }
        };
        let mut subdirs = Vec::new();
        for e in rd {
            if cancel.is_cancelled() {
                return Err(AdbError::Cancelled);
            }
            let Ok(e) = e else { continue };
            let name = e.file_name().to_string_lossy().into_owned();
            if !q.hidden && name.starts_with('.') {
                continue;
            }
            let Ok(ft) = e.file_type() else { continue };
            let path = e.path();
            let link = ft.is_symlink();
            // (a link as itself: never followed - not even to say its
            // target's kind, which could wait for a share that is gone;
            // review 0.2.1 I4)
            let meta = std::fs::symlink_metadata(&path);
            let (is_dir, size, modified, mode) = match &meta {
                Ok(m) => (m.is_dir(), m.len(), m.modified().ok(), mode_of(m)),
                Err(_) => (ft.is_dir(), 0, None, None),
            };
            let child = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            if q.wanted(name.as_bytes(), is_dir) {
                if out.len() >= q.limit {
                    limited = true;
                    break 'walk;
                }
                out.push(LocalEntry {
                    name: child.clone(),
                    path: path.clone(),
                    is_dir,
                    size: if is_dir { 0 } else { size },
                    modified,
                    mode,
                    link,
                });
            }
            // (the folders still to walk are bounded too: one folder of a
            // million folders never fills the memory)
            let walkable = ft.is_dir() && !link && depth + 1 < q.depth;
            if walkable && stack.len() + subdirs.len() >= MAX_FOLDERS {
                limited = true;
            } else if walkable {
                // (a folder seen before - a bind mount, a loop - once)
                let fresh = match meta.as_ref().ok().and_then(file_id) {
                    Some(id) => seen.insert(id),
                    None => true,
                };
                if fresh {
                    subdirs.push((path, child, depth + 1));
                }
            }
        }
        // (the folders in name order, the first walked first)
        subdirs.sort_by(|a, b| b.1.cmp(&a.1));
        stack.extend(subdirs);
        if every.due() {
            progress(out.len(), folders);
        }
    }
    progress(out.len(), folders);
    Ok(Hits {
        items: out,
        limited,
        note: (unread > 0).then(|| format!("{unread} folder(s) could not be read")),
    })
}

#[cfg(unix)]
// gui-worker: walk_local's (a type only)
fn file_id(m: &std::fs::Metadata) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    Some((m.dev(), m.ino()))
}

#[cfg(not(unix))]
// gui-worker: walk_local's (a type only)
fn file_id(_m: &std::fs::Metadata) -> Option<(u64, u64)> {
    None
}

#[cfg(unix)]
// gui-worker: walk_local's (a type only)
fn mode_of(m: &std::fs::Metadata) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    Some(m.permissions().mode())
}

#[cfg(not(unix))]
// gui-worker: walk_local's (a type only)
fn mode_of(_m: &std::fs::Metadata) -> Option<u32> {
    None
}

// ------------------------------------------------------------------ the phone

/// The `find` command (see the module's text): the folder, the depth,
/// hidden names pruned unless shown, the name patterns, `-print0`.
pub fn find_cmd(root: &[u8], q: &Query) -> buddy_adb::Result<Cmd> {
    // (-H: the folder given is followed when it is a link - /sdcard is
    // one on every phone, and find does not enter a link it is given
    // without it (review 0.2.1 H1); links below it are never followed)
    let mut c = Cmd::new("find")
        .lit("-H")
        .path(root)?
        .lit("-mindepth")
        .lit("1")
        .lit("-maxdepth")
        .arg(&q.depth.to_string())?;
    if !q.hidden {
        c = c.lit("-name").lit(".*").lit("-prune").lit("-o");
    }
    let mut pats: Vec<String> = Vec::new();
    if q.apks {
        pats.extend(["*.apk", "*.apks", "*.xapk"].map(String::from));
    } else {
        pats.push(q.pattern.find_arg());
    }
    if pats.len() > 1 {
        c = c.lit("(");
    }
    for (i, p) in pats.iter().enumerate() {
        if i > 0 {
            c = c.lit("-o");
        }
        c = c.lit("-iname").arg(p)?;
    }
    if pats.len() > 1 {
        c = c.lit(")");
    }
    Ok(c.lit("-print0").quiet())
}

/// Whether this phone has `find`: `find -H <root> -maxdepth 0` - its
/// status 127, or the shell's own "find: not found" / "find: inaccessible
/// or not found" (a folder's name that says "not found" is no answer).
// gui-worker: the search's worker
fn has_find(dev: &Device, root: &[u8], ctl: &Ctl) -> buddy_adb::Result<bool> {
    let probe = Cmd::new("find")
        .lit("-H")
        .path(root)?
        .lit("-maxdepth")
        .lit("0");
    let out = dev.run(&probe, ctl)?;
    Ok(!(out.status == 127 || no_find_said(&out.stderr) || no_find_said(&out.stdout)))
}

/// The shell's words for a missing `find` (mksh: "find: not found";
/// Android 10+'s: "find: inaccessible or not found").
fn no_find_said(b: &[u8]) -> bool {
    let has = |w: &[u8]| b.windows(w.len()).any(|x| x == w);
    has(b"find: not found") || has(b"find: inaccessible or not found")
}

/// Searches below `root` on the phone (see the module's text).
// gui-worker: the search's worker (ops::search)
pub fn find_phone(
    dev: &Device,
    root: &[u8],
    q: &Query,
    cancel: &Cancel,
    progress: &mut dyn FnMut(usize, usize),
) -> Result<Hits<RemoteEntry>, AdbError> {
    let ctl = Ctl::until_cancelled().with_cancel(cancel);
    let short = Ctl::timeout(Duration::from_secs(20)).with_cancel(cancel);
    let root = if root.len() > 1 && root.ends_with(b"/") {
        &root[..root.len() - 1]
    } else {
        root
    };
    // the paths that matched (below root), before their lstat
    let mut c = Collect {
        root,
        q,
        paths: Vec::new(),
        names: 0,
        limited: false,
        skipped: 0,
    };
    let mut every = Every(Instant::now());
    let mut note = None;
    if has_find(dev, root, &short)? {
        let cmd = find_cmd(root, q)?;
        let mut buf: Vec<u8> = Vec::new();
        let r = buddy_adb::shell::exec_streaming(&dev.adb, &dev.t, cmd.bytes(), &ctl, &mut |d| {
            buf.extend_from_slice(d);
            while let Some(i) = buf.iter().position(|&b| b == 0) {
                let one: Vec<u8> = buf.drain(..=i).collect();
                if !c.take(&one[..one.len() - 1]) {
                    return false;
                }
            }
            // (a name longer than any path: dropped)
            if buf.len() > 64 * 1024 {
                buf.clear();
            }
            if every.due() {
                progress(c.paths.len(), c.names);
            }
            true
        });
        match r {
            Ok(()) => {}
            // (stopped by us at a limit: what came is kept)
            Err(AdbError::Cancelled) if !cancel.is_cancelled() => {}
            Err(e) => return Err(e),
        }
    } else {
        // Android 5 and older: `ls -R`, parsed
        note = Some("this phone has no find: searched with ls -R".to_owned());
        let mut ls = Cmd::new("ls").lit("-R");
        if q.hidden {
            ls = ls.lit("-a");
        }
        // (a trailing / follows the folder given when it is a link, as
        // /sdcard is: review 0.2.1 H1; the headers are normalised)
        let mut given = root.to_vec();
        if given != b"/" {
            given.push(b'/');
        }
        let ls = ls.path(&given)?.quiet();
        let mut cur: Option<Vec<u8>> = Some(root.to_vec());
        let mut buf: Vec<u8> = Vec::new();
        let r = buddy_adb::shell::run_streaming(
            &dev.adb,
            &dev.t,
            &dev.features,
            ls.bytes(),
            &ctl,
            &mut |kind, d| {
                if kind != buddy_adb::shell::StreamKind::Stdout {
                    return true;
                }
                buf.extend_from_slice(d);
                while let Some(i) = buf.iter().position(|&b| b == b'\n') {
                    let one: Vec<u8> = buf.drain(..=i).collect();
                    if !c.ls_line(&one[..one.len() - 1], &mut cur) {
                        return false;
                    }
                }
                if buf.len() > 64 * 1024 {
                    buf.clear();
                }
                if every.due() {
                    progress(c.paths.len(), c.names);
                }
                true
            },
        );
        if !buf.is_empty() {
            c.ls_line(&buf, &mut cur);
        }
        match r {
            Ok(_) => {}
            Err(AdbError::Cancelled) if !cancel.is_cancelled() => {}
            Err(e) => return Err(e),
        }
    }
    let Collect {
        paths,
        names,
        limited,
        skipped,
        ..
    } = c;
    if cancel.is_cancelled() {
        return Err(AdbError::Cancelled);
    }
    progress(paths.len(), names);
    // what matched: its kind, size and date (one sync connection; a
    // symlink as a symlink, a link to a folder marked so)
    let sctl = Ctl::timeout(Duration::from_secs(60)).with_cancel(cancel);
    let mut s = Sync::open(&dev.adb, &dev.t, &dev.features, &sctl)?;
    let mut out = Vec::with_capacity(paths.len());
    let mut unread = skipped;
    for rel in paths {
        if cancel.is_cancelled() {
            return Err(AdbError::Cancelled);
        }
        let full = buddy_device::files::join(root, &rel);
        let st = match s.lstat(&full) {
            Ok(Some(st)) => st,
            // (gone since, or not to be read: left out)
            Ok(None) | Err(AdbError::NotFound(_)) => continue,
            // (one path the sync service refuses - too long, say: that
            // one left out, never the whole search - review 0.2.1 L3)
            Err(AdbError::Refused(_)) if s.usable() => {
                unread += 1;
                continue;
            }
            Err(e) => return Err(e),
        };
        let link_dir = st.is_symlink() && matches!(s.stat(&full), Ok(Some(t)) if t.is_dir());
        let e = RemoteEntry {
            name: rel,
            stat: st,
            link_dir,
        };
        if q.apks && e.is_dir() {
            continue;
        }
        out.push(e);
    }
    if s.usable() {
        s.quit();
    }
    if unread > 0 {
        let more = format!("{unread} name(s) could not be read (a path too long?)");
        note = Some(match note {
            Some(n) => format!("{n}; {more}"),
            None => more,
        });
    }
    Ok(Hits {
        items: out,
        limited,
        note,
    })
}

/// The phone's names as they come: the ones that are results kept.
struct Collect<'a> {
    root: &'a [u8],
    q: &'a Query,
    paths: Vec<Vec<u8>>,
    names: usize,
    limited: bool,
    /// Names left out as too long for the sync service.
    skipped: usize,
}

/// The longest path the sync service takes (buddy_adb::sync::check_path).
const MAX_PATH: usize = 1024;

/// A path below the folder searched that stays below it: no empty, `.`
/// or `..` part (an `ls -R` line made of a name with a newline could
/// say one - review 0.2.1 L1).
fn plain_below(rel: &[u8]) -> bool {
    !rel.is_empty()
        && rel
            .split(|&b| b == b'/')
            .all(|p| !p.is_empty() && p != b"." && p != b"..")
}

/// A path with each run of `/` made one, and none at its end (but `/`).
fn tidy(p: &[u8]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::with_capacity(p.len());
    for &b in p {
        if !(b == b'/' && out.last() == Some(&b'/')) {
            out.push(b);
        }
    }
    while out.len() > 1 && out.ends_with(b"/") {
        out.pop();
    }
    out
}

impl Collect<'_> {
    /// One name (a full path): its depth, hidden parts and the pattern
    /// checked here, whatever the phone's find did. False: stop.
    fn take(&mut self, full: &[u8]) -> bool {
        self.names += 1;
        if self.names > MAX_NAMES {
            self.limited = true;
            return false;
        }
        let Some(rel) = below(self.root, full) else {
            return true;
        };
        // (never a path that leaves the folder searched)
        if !plain_below(rel) {
            return true;
        }
        if full.len() > MAX_PATH {
            self.skipped += 1;
            return true;
        }
        let q = self.q;
        let depth = rel.split(|&b| b == b'/').count();
        if depth > q.depth || (!q.hidden && filelist::hidden(rel)) {
            return true;
        }
        // (a folder's kind is not known yet: the pattern now, the APK
        // rule again after the lstat)
        let base = filelist::base_of(rel);
        if !q.pattern.matches(base) || (q.apks && !filelist::is_package_file(base)) {
            return true;
        }
        if self.paths.len() >= q.limit {
            self.limited = true;
            return false;
        }
        self.paths.push(rel.to_vec());
        true
    }

    /// A line of `ls -R`: a folder's header (its path and a colon - a
    /// name never starts with "/") or a name in the folder `cur`. A
    /// header is taken only for the folder searched or a plain path below
    /// it; any other (a name with a newline can make one up: review 0.2.1
    /// L1) leaves `cur` none - its names are dropped until the next.
    fn ls_line(&mut self, l: &[u8], cur: &mut Option<Vec<u8>>) -> bool {
        let l = l.strip_suffix(b"\r").unwrap_or(l);
        if l.is_empty() || l == b"." || l == b".." {
            return true;
        }
        if l.starts_with(b"/") && l.ends_with(b":") {
            let h = tidy(&l[..l.len() - 1]);
            let ok = h == self.root || below(self.root, &h).is_some_and(plain_below);
            *cur = ok.then_some(h);
            return true;
        }
        match cur {
            Some(c) => {
                let full = buddy_device::files::join(c, l);
                self.take(&full)
            }
            None => true,
        }
    }
}

/// `full`'s path below `root` (None: not below it, or `root` itself).
fn below<'a>(root: &[u8], full: &'a [u8]) -> Option<&'a [u8]> {
    if root == b"/" {
        return full.strip_prefix(b"/").filter(|r| !r.is_empty());
    }
    full.strip_prefix(root)?
        .strip_prefix(b"/")
        .filter(|r| !r.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_find_command_quotes_every_argument() {
        let q = Query::new("it's $(reboot)\n-rf *", false, false);
        let c = find_cmd(b"/sdcard/a b", &q).unwrap();
        let s = String::from_utf8(c.bytes().to_vec()).unwrap();
        assert_eq!(
            s,
            "find '-H' '/sdcard/a b' '-mindepth' '1' '-maxdepth' '16' '-name' '.*' '-prune' '-o' '-iname' '*'\\''* *$*(*r*e*b*o*o*)*-*r* *' '-print0' 2>/dev/null"
        );
        let q = Query::new("", true, true);
        let s = String::from_utf8(find_cmd(b"/", &q).unwrap().bytes().to_vec()).unwrap();
        assert_eq!(
            s,
            "find '-H' '/' '-mindepth' '1' '-maxdepth' '16' '(' '-iname' '*.apk' '-o' '-iname' '*.apks' '-o' '-iname' '*.xapk' ')' '-print0' 2>/dev/null"
        );
    }

    /// Review 0.2.1 L1: an `ls -R` header made up by a name with a newline
    /// (`..:\nx`) never takes the names after it out of the folder
    /// searched; nor does any path with a `..` part.
    #[test]
    fn ls_r_lines_never_leave_the_folder_searched() {
        let q = Query::new("victim*", true, false);
        let mut c = Collect {
            root: b"/sdcard/Download",
            q: &q,
            paths: Vec::new(),
            names: 0,
            limited: false,
            skipped: 0,
        };
        let mut cur = Some(b"/sdcard/Download".to_vec());
        for l in [
            &b"/sdcard/Download/:"[..],
            b"..:",
            b"x",
            b"victim0.jpg",
            b"",
            b"/sdcard/Download/..:",
            b"x:",
            b"victim.jpg",
            b"",
            b"/sdcard//Download//sub:",
            b"victim2.jpg",
            b"/sdcard/Other:",
            b"victim3.jpg",
        ] {
            c.ls_line(l, &mut cur);
        }
        assert_eq!(
            c.paths,
            [b"victim0.jpg".to_vec(), b"sub/victim2.jpg".to_vec()]
        );
        assert!(!c.take(b"/sdcard/Download/../victim.jpg") || c.paths.len() == 2);
        assert_eq!(c.paths.len(), 2);
        // (a path the sync service can't take: left out, counted)
        let long = format!("/sdcard/Download/{}/victim.jpg", "d".repeat(1100));
        c.take(long.as_bytes());
        assert_eq!((c.paths.len(), c.skipped), (2, 1));
        assert!(no_find_said(b"/system/bin/sh: find: not found"));
        assert!(no_find_said(b"sh: find: inaccessible or not found"));
        assert!(!no_find_said(b"find: /sdcard/not found: Permission denied"));
    }

    #[test]
    fn below_the_root() {
        assert_eq!(below(b"/sdcard", b"/sdcard/a/b"), Some(&b"a/b"[..]));
        assert_eq!(below(b"/sdcard", b"/sdcard"), None);
        assert_eq!(below(b"/sdcard", b"/sdcardx/a"), None);
        assert_eq!(below(b"/", b"/a"), Some(&b"a"[..]));
        assert_eq!(below(b"/", b"/"), None);
    }

    #[test]
    fn what_a_query_wants() {
        let q = Query::new("", false, true);
        assert!(q.wanted(b"a.APK", false));
        assert!(q.wanted(b"b.xapk", false));
        assert!(!q.wanted(b"x.apk", true));
        assert!(!q.wanted(b"a.apk.txt", false));
        let q = Query::new("*.jpg", false, false);
        assert!(q.wanted(b"A.JPG", false));
        assert!(!q.is_empty());
        assert!(Query::new(" ", false, false).is_empty());
    }
}
