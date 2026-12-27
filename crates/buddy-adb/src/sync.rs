//! The file sync service (`sync:`): stat, list, receive, send. Requests are
//! `id(4) | len u32 LE | path`; every reply's id is checked (axross review
//! A1:L4). Paths are bytes - names with newlines or invalid UTF-8 round-trip.

use std::io::{Read, Write};

use crate::conn::Conn;
use crate::ctl::Ctl;
use crate::devices::Transport;
use crate::error::{AdbError, Result};
use crate::host::{Adb, Features};

/// adbd's path limit.
pub const MAX_PATH: usize = 1024;
/// The largest DATA block (adbd's SYNC_DATA_MAX).
pub const MAX_DATA: usize = 64 * 1024;
/// The most bytes one listing may take in memory (names and their
/// entries): 200 000 names of 1 KiB were 215 MB (buddy review 1, L3).
pub const MAX_LIST_BYTES: usize = 32 * 1024 * 1024;
/// What one entry costs besides its name.
const ENTRY_COST: usize = std::mem::size_of::<DirEntry>();

pub const S_IFMT: u32 = 0o170000;
pub const S_IFDIR: u32 = 0o040000;
pub const S_IFREG: u32 = 0o100000;
pub const S_IFLNK: u32 = 0o120000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FileStat {
    pub mode: u32,
    pub size: u64,
    /// Seconds since the epoch.
    pub mtime: i64,
}

impl FileStat {
    pub fn is_dir(&self) -> bool {
        self.mode & S_IFMT == S_IFDIR
    }
    pub fn is_file(&self) -> bool {
        self.mode & S_IFMT == S_IFREG
    }
    pub fn is_symlink(&self) -> bool {
        self.mode & S_IFMT == S_IFLNK
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirEntry {
    pub name: Vec<u8>,
    pub stat: FileStat,
}

/// One `sync:` connection. Requests go one after another; a FAIL ends the
/// service on adbd's side, so after an error the connection is not reused.
/// Now, as a sync `mtime` (seconds since the epoch).
pub fn now_mtime() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs().min(u32::MAX as u64) as u32)
        .unwrap_or(0)
}

pub struct Sync {
    conn: Conn,
    v2: bool,
    broken: bool,
    /// The last error came in a whole answer: the stream is still in step.
    clean_error: bool,
    /// This phone's transfers under way ([`crate::ctl::since_activity`]).
    busy: std::sync::Arc<std::sync::atomic::AtomicU32>,
}

pub fn check_path(path: &[u8]) -> Result<()> {
    if path.is_empty() {
        return Err(AdbError::Refused("an empty path".into()));
    }
    if path.len() > MAX_PATH {
        return Err(AdbError::Refused("a path longer than 1024 bytes".into()));
    }
    if path.contains(&0) {
        return Err(AdbError::Refused("a NUL byte in a path".into()));
    }
    Ok(())
}

impl Sync {
    pub fn open(adb: &Adb, t: &Transport, features: &Features, ctl: &Ctl) -> Result<Sync> {
        let conn = adb.open(t, b"sync:", ctl)?;
        Ok(Sync {
            conn,
            v2: features.stat_v2 && features.ls_v2,
            broken: false,
            clean_error: false,
            busy: crate::ctl::busy_cell(&t.serial),
        })
    }

    pub fn set_ctl(&mut self, ctl: Ctl) {
        self.conn.set_ctl(ctl);
    }

    /// Whether the connection may take another request.
    pub fn usable(&self) -> bool {
        !self.broken
    }

    fn request(&mut self, id: &[u8; 4], data: &[u8]) -> Result<()> {
        if self.broken {
            return Err(AdbError::Protocol("the sync connection is broken".into()));
        }
        let mut msg = Vec::with_capacity(8 + data.len());
        msg.extend_from_slice(id);
        msg.extend_from_slice(&(data.len() as u32).to_le_bytes());
        msg.extend_from_slice(data);
        let r = self.conn.write_all(&msg);
        if r.is_err() {
            self.broken = true;
        }
        r
    }

    fn guard<T>(&mut self, r: Result<T>) -> Result<T> {
        if std::mem::take(&mut self.clean_error) {
            return r;
        }
        if let Err(e) = &r
            && !matches!(e, AdbError::NotFound(_))
        {
            self.broken = true;
        }
        r
    }

    /// The entry itself (a symlink as a symlink); None when it does not exist.
    pub fn lstat(&mut self, path: &[u8]) -> Result<Option<FileStat>> {
        check_path(path)?;
        let r = if self.v2 {
            self.stat_v2(b"LST2", path)
        } else {
            self.stat_v1(path)
        };
        self.guard(r)
    }

    /// What the path leads to, symlinks followed. A v1 server's STAT is an
    /// `lstat`: for a link it is asked again with a `/` after the path,
    /// which the kernel follows to a folder (`/sdcard` on Android 7.1 and
    /// older: 012-correctness F3); a link to a file stays a link there.
    pub fn stat(&mut self, path: &[u8]) -> Result<Option<FileStat>> {
        check_path(path)?;
        let r = if self.v2 {
            self.stat_v2(b"STA2", path)
        } else {
            match self.stat_v1(path) {
                Ok(Some(st))
                    if st.is_symlink() && !path.ends_with(b"/") && path.len() < MAX_PATH =>
                {
                    let mut dir = path.to_vec();
                    dir.push(b'/');
                    match self.stat_v1(&dir) {
                        Ok(Some(d)) if d.is_dir() => Ok(Some(d)),
                        Ok(_) => Ok(Some(st)),
                        Err(e) => Err(e),
                    }
                }
                r => r,
            }
        };
        self.guard(r)
    }

    /// Whether this server gives 64-bit sizes (STA2/LIS2). A v1 server's
    /// sizes are the low 32 bits of the real ones.
    pub fn is_v2(&self) -> bool {
        self.v2
    }

    /// Whether a size this server gave is `want`: with v1, compared in the
    /// low 32 bits it keeps (a file of 4 GiB and more: 012-correctness F7).
    pub fn size_is(&self, given: u64, want: u64) -> bool {
        size_is(self.v2, given, want)
    }

    fn stat_v1(&mut self, path: &[u8]) -> Result<Option<FileStat>> {
        self.request(b"STAT", path)?;
        let mut b = [0u8; 16];
        self.conn.read_exact(&mut b)?;
        if &b[..4] != b"STAT" {
            return Err(AdbError::Protocol("not a STAT reply".into()));
        }
        let mode = u32::from_le_bytes(b[4..8].try_into().unwrap());
        let size = u32::from_le_bytes(b[8..12].try_into().unwrap());
        let mtime = u32::from_le_bytes(b[12..16].try_into().unwrap());
        if mode == 0 {
            return Ok(None);
        }
        Ok(Some(FileStat {
            mode,
            size: size as u64,
            mtime: mtime as i64,
        }))
    }

    /// `stat` of every path, the requests sent a batch at a time and the
    /// answers read after (one round trip a batch, not one a path). A
    /// v1 server (whose symlink answer takes a second ask) is asked one
    /// by one; an error ends the connection's use, as a half-read batch
    /// cannot be told from its end.
    pub fn stat_many(&mut self, paths: &[&[u8]]) -> Result<Vec<Option<FileStat>>> {
        const BATCH: usize = 32;
        if !self.v2 {
            return paths.iter().map(|p| self.stat(p)).collect();
        }
        let mut out = Vec::with_capacity(paths.len());
        for chunk in paths.chunks(BATCH) {
            for p in chunk {
                check_path(p)?;
            }
            let mut msg = Vec::new();
            for p in chunk {
                msg.extend_from_slice(b"STA2");
                msg.extend_from_slice(&(p.len() as u32).to_le_bytes());
                msg.extend_from_slice(p);
            }
            if self.broken {
                return Err(AdbError::Protocol("the sync connection is broken".into()));
            }
            if let Err(e) = self.conn.write_all(&msg) {
                self.broken = true;
                return Err(e);
            }
            for _ in chunk {
                let r = self.read_stat_v2(b"STA2");
                match r {
                    Ok(st) => out.push(st),
                    Err(e) => {
                        // (not clean: later answers may still be coming)
                        self.clean_error = false;
                        self.broken = true;
                        return Err(e);
                    }
                }
            }
        }
        Ok(out)
    }

    fn stat_v2(&mut self, id: &[u8; 4], path: &[u8]) -> Result<Option<FileStat>> {
        self.request(id, path)?;
        self.read_stat_v2(id)
    }

    fn read_stat_v2(&mut self, id: &[u8; 4]) -> Result<Option<FileStat>> {
        // the id and the first word: a FAIL answer (an adbd that does not
        // know STA2/LST2, or refuses) carries its length there, then text
        let mut b = [0u8; 4 + STAT2_LEN];
        self.conn.read_exact(&mut b[..8])?;
        if &b[..4] == b"FAIL" {
            let len = u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize;
            return Err(self.fail_text(len));
        }
        if &b[..4] != id {
            return Err(AdbError::Protocol("not a STA2/LST2 reply".into()));
        }
        self.conn.read_exact(&mut b[8..])?;
        let (error, st) = parse_stat2(&b[4..]);
        match error {
            0 => Ok(Some(st)),
            // no such file, or a path through a file: not there
            2 | 20 => Ok(None),
            e => {
                // the answer was whole: the connection stays usable
                self.clean_error = true;
                Err(AdbError::Fail(errno_text(e)))
            }
        }
    }

    /// The entries of a directory (without `.` and `..`), at most `max`.
    /// adbd answers an empty list for a directory it cannot open, so the
    /// directory is looked at first.
    pub fn list(&mut self, path: &[u8], max: usize) -> Result<Vec<DirEntry>> {
        match self.stat(path)? {
            None => return Err(AdbError::NotFound("no such folder".into())),
            Some(st) if !st.is_dir() => return Err(AdbError::Refused("not a folder".into())),
            Some(_) => {}
        }
        let r = self.list_raw(path, max);
        self.guard(r)
    }

    fn list_raw(&mut self, path: &[u8], max: usize) -> Result<Vec<DirEntry>> {
        let mut out = Vec::new();
        let mut bytes = 0usize;
        let mut budget = |name: &[u8]| -> Result<()> {
            bytes += name.len() + ENTRY_COST;
            if bytes > MAX_LIST_BYTES {
                return Err(AdbError::TooLarge("the folder's listing"));
            }
            Ok(())
        };
        if self.v2 {
            self.request(b"LIS2", path)?;
            let mut b = [0u8; 4 + STAT2_LEN + 4];
            loop {
                self.conn.read_exact(&mut b)?;
                match &b[..4] {
                    b"DONE" => return Ok(out),
                    b"DNT2" => {}
                    _ => return Err(AdbError::Protocol("not a DNT2 entry".into())),
                }
                let (error, stat) = parse_stat2(&b[4..4 + STAT2_LEN]);
                let namelen = u32::from_le_bytes(b[4 + STAT2_LEN..].try_into().unwrap()) as usize;
                let name = self.read_name(namelen)?;
                if error == 0 && name != b"." && name != b".." {
                    if out.len() >= max {
                        return Err(AdbError::TooLarge("the folder"));
                    }
                    budget(&name)?;
                    out.push(DirEntry { name, stat });
                }
            }
        } else {
            self.request(b"LIST", path)?;
            let mut b = [0u8; 20];
            loop {
                self.conn.read_exact(&mut b)?;
                match &b[..4] {
                    b"DONE" => return Ok(out),
                    b"DENT" => {}
                    _ => return Err(AdbError::Protocol("not a DENT entry".into())),
                }
                let le = |r: std::ops::Range<usize>| u32::from_le_bytes(b[r].try_into().unwrap());
                let stat = FileStat {
                    mode: le(4..8),
                    size: le(8..12) as u64,
                    mtime: le(12..16) as i64,
                };
                let name = self.read_name(le(16..20) as usize)?;
                if name != b"." && name != b".." {
                    if out.len() >= max {
                        return Err(AdbError::TooLarge("the folder"));
                    }
                    budget(&name)?;
                    out.push(DirEntry { name, stat });
                }
            }
        }
    }

    fn read_name(&mut self, len: usize) -> Result<Vec<u8>> {
        if len == 0 || len > 1024 {
            return Err(AdbError::Protocol("a name length out of range".into()));
        }
        let mut name = vec![0u8; len];
        self.conn.read_exact(&mut name)?;
        if name.contains(&b'/') || name.contains(&0) {
            return Err(AdbError::Protocol("a name with / or NUL".into()));
        }
        Ok(name)
    }

    /// The file's content into `out`; `progress` gets the bytes so far.
    pub fn recv(
        &mut self,
        path: &[u8],
        out: &mut dyn Write,
        progress: &mut dyn FnMut(u64),
    ) -> Result<u64> {
        check_path(path)?;
        let _busy = crate::ctl::Busy::begin(&self.busy);
        let r = self.recv_inner(path, out, progress);
        self.guard(r)
    }

    /// Sends a RECV request and leaves its answer to [`Sync::recv_answer`]:
    /// requests may be sent ahead (adbd takes them one after another), so
    /// a run of small files pays one round trip, not one each. Answers
    /// are read in the order asked; until then no other request may be
    /// made, and an error leaves the connection broken.
    pub fn recv_ask(&mut self, path: &[u8]) -> Result<()> {
        check_path(path)?;
        let r = self.request(b"RECV", path);
        self.guard(r)
    }

    /// The answer of the oldest [`Sync::recv_ask`].
    pub fn recv_answer(
        &mut self,
        out: &mut dyn Write,
        progress: &mut dyn FnMut(u64),
    ) -> Result<u64> {
        let _busy = crate::ctl::Busy::begin(&self.busy);
        let r = self.recv_body(out, progress);
        self.guard(r)
    }

    /// Ends the connection's use (an answer still due that will not be
    /// read).
    pub fn abandon(&mut self) {
        self.broken = true;
    }

    fn recv_inner(
        &mut self,
        path: &[u8],
        out: &mut dyn Write,
        progress: &mut dyn FnMut(u64),
    ) -> Result<u64> {
        self.request(b"RECV", path)?;
        self.recv_body(out, progress)
    }

    fn recv_body(&mut self, out: &mut dyn Write, progress: &mut dyn FnMut(u64)) -> Result<u64> {
        let mut total = 0u64;
        let mut buf = vec![0u8; MAX_DATA];
        loop {
            let mut head = [0u8; 8];
            self.conn.read_exact(&mut head)?;
            let len = u32::from_le_bytes(head[4..8].try_into().unwrap()) as usize;
            match &head[..4] {
                b"DATA" => {
                    if len > MAX_DATA {
                        return Err(AdbError::Protocol("a DATA block above 64 KiB".into()));
                    }
                    // (adbd never sends an empty one; a stream of them would
                    // look like progress forever: buddy review 1, L1)
                    if len == 0 {
                        return Err(AdbError::Protocol("an empty DATA block".into()));
                    }
                    self.conn.read_exact(&mut buf[..len])?;
                    // (this computer's failure, not the connection's: the
                    // file fails, the stream is out of step - the guard
                    // marks the connection broken: 012-correctness F8)
                    out.write_all(&buf[..len])
                        .map_err(|e| AdbError::Local(format!("writing: {e}")))?;
                    total += len as u64;
                    progress(total);
                }
                b"DONE" => return Ok(total),
                b"FAIL" => return Err(self.fail_text(len)),
                _ => return Err(AdbError::Protocol("not a DATA block".into())),
            }
        }
    }

    /// The first `max` bytes of a file (a preview). The service cannot be
    /// stopped in the middle of a file: the connection is used up after it.
    pub fn recv_head(&mut self, path: &[u8], max: usize) -> Result<Vec<u8>> {
        check_path(path)?;
        let r = self.recv_head_inner(path, max);
        self.broken = true;
        r
    }

    fn recv_head_inner(&mut self, path: &[u8], max: usize) -> Result<Vec<u8>> {
        self.request(b"RECV", path)?;
        let mut out = Vec::new();
        let mut buf = vec![0u8; MAX_DATA];
        loop {
            let mut head = [0u8; 8];
            self.conn.read_exact(&mut head)?;
            let len = u32::from_le_bytes(head[4..8].try_into().unwrap()) as usize;
            match &head[..4] {
                b"DATA" => {
                    if len > MAX_DATA {
                        return Err(AdbError::Protocol("a DATA block above 64 KiB".into()));
                    }
                    if len == 0 {
                        return Err(AdbError::Protocol("an empty DATA block".into()));
                    }
                    self.conn.read_exact(&mut buf[..len])?;
                    let take = len.min(max - out.len());
                    out.extend_from_slice(&buf[..take]);
                    if out.len() >= max {
                        return Ok(out);
                    }
                }
                b"DONE" => return Ok(out),
                b"FAIL" => return Err(self.fail_text(len)),
                _ => return Err(AdbError::Protocol("not a DATA block".into())),
            }
        }
    }

    fn fail_text(&mut self, len: usize) -> AdbError {
        if len > 64 * 1024 {
            return AdbError::Protocol("a FAIL text above 64 KiB".into());
        }
        let mut m = vec![0u8; len];
        match self.conn.read_exact(&mut m) {
            Ok(()) => AdbError::Fail(crate::text::show_bytes(&m, 300)),
            Err(e) => e,
        }
    }

    /// Writes `input` to `path` with the permission bits `mode` (e.g. 0o644)
    /// and the modification time `mtime` (seconds since the epoch). `progress`
    /// gets the bytes the phone is taken to have - never the whole before its
    /// OKAY (the only acknowledgement the protocol has), then the whole. adbd
    /// sets exactly this time: 0 dates the file 1970 (see [`now_mtime`]).
    pub fn send(
        &mut self,
        path: &[u8],
        mode: u32,
        mtime: u32,
        input: &mut dyn Read,
        progress: &mut dyn FnMut(u64),
    ) -> Result<u64> {
        check_path(path)?;
        let _busy = crate::ctl::Busy::begin(&self.busy);
        let r = self.send_inner(path, mode, mtime, input, progress);
        self.guard(r)
    }

    fn send_inner(
        &mut self,
        path: &[u8],
        mode: u32,
        mtime: u32,
        input: &mut dyn Read,
        progress: &mut dyn FnMut(u64),
    ) -> Result<u64> {
        let mut spec = path.to_vec();
        spec.extend_from_slice(format!(",{}", S_IFREG | (mode & 0o7777)).as_bytes());
        if spec.len() > MAX_PATH + 16 {
            return Err(AdbError::Refused("a path longer than 1024 bytes".into()));
        }
        self.request(b"SEND", &spec)?;
        let mut buf = vec![0u8; MAX_DATA];
        let mut total = 0u64;
        loop {
            let n =
                read_full(input, &mut buf).map_err(|e| AdbError::Local(format!("reading: {e}")))?;
            if n == 0 {
                break;
            }
            self.request(b"DATA", &buf[..n])?;
            // (progress is what the phone can be said to have: the sync
            // protocol answers once, at the end, so the chunk just written
            // - and what the link still holds of the ones before - is not
            // counted until then: the bar cannot read 100 % over a link
            // that stalled with the data in its buffers, review net-5)
            progress(total);
            total += n as u64;
        }
        // DONE carries the time where other requests carry a length
        let mut done = b"DONE".to_vec();
        done.extend_from_slice(&mtime.to_le_bytes());
        if let Err(e) = self.conn.write_all(&done) {
            self.broken = true;
            return Err(e);
        }
        let mut head = [0u8; 8];
        self.conn.read_exact(&mut head)?;
        let len = u32::from_le_bytes(head[4..8].try_into().unwrap()) as usize;
        match &head[..4] {
            b"OKAY" => {
                // (the phone said so: all of it counts now)
                progress(total);
                Ok(total)
            }
            b"FAIL" => Err(self.fail_text(len)),
            _ => Err(AdbError::Protocol(
                "neither OKAY nor FAIL after DONE".into(),
            )),
        }
    }

    /// Ends the service politely (the connection is closed either way).
    pub fn quit(mut self) {
        if !self.broken {
            let _ = self.request(b"QUIT", &[]);
        }
    }
}

/// Whether a size a server gave is `want` (`v2`: 64-bit sizes; else the
/// low 32 bits are compared).
pub fn size_is(v2: bool, given: u64, want: u64) -> bool {
    if v2 {
        given == want
    } else {
        given & 0xffff_ffff == want & 0xffff_ffff
    }
}

/// STA2/LST2/DNT2 body: error u32, dev u64, ino u64, mode u32, nlink u32,
/// uid u32, gid u32, size u64, atime i64, mtime i64, ctime i64.
pub const STAT2_LEN: usize = 4 + 8 + 8 + 4 + 4 + 4 + 4 + 8 + 8 + 8 + 8;

/// An errno from adbd's STA2/LST2 in words.
fn errno_text(e: u32) -> String {
    match e {
        1 => "operation not permitted".into(),
        5 => "I/O error".into(),
        13 => "permission denied".into(),
        36 => "the name is too long".into(),
        40 => "too many symbolic links".into(),
        e => format!("error {e} from the phone"),
    }
}

fn parse_stat2(b: &[u8]) -> (u32, FileStat) {
    let u32le = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    let u64le = |o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
    let error = u32le(0);
    let mode = u32le(20);
    let size = u64le(36);
    let mtime = u64le(52) as i64;
    (error, FileStat { mode, size, mtime })
}

fn read_full(r: &mut dyn Read, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut off = 0;
    while off < buf.len() {
        match r.read(&mut buf[off..]) {
            Ok(0) => break,
            Ok(n) => off += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(off)
}
