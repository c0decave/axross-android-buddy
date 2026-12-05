//! Reading ZIP archives (factory images, OTA packages, GSI archives, APKs):
//! the central directory (ZIP64 too), entries stored or deflated, streamed
//! out with their size and CRC-32 checked - never a whole multi-gigabyte
//! entry in memory. Encrypted entries, other methods and names with NUL,
//! `..` or a leading `/` are refused; at most [`MAX_ENTRIES`] entries.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::{Error, Result};

pub const MAX_ENTRIES: usize = 65_536;
const EOCD: u32 = 0x0605_4b50;
const EOCD64: u32 = 0x0606_4b50;
const EOCD64_LOCATOR: u32 = 0x0706_4b50;
const CENTRAL: u32 = 0x0201_4b50;
const LOCAL: u32 = 0x0403_4b50;

/// One file of the archive, as its central directory says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    /// 0 stored, 8 deflated.
    pub method: u16,
    pub compressed: u64,
    pub size: u64,
    pub crc: u32,
    pub local_offset: u64,
}

impl Entry {
    pub fn is_dir(&self) -> bool {
        self.name.ends_with('/')
    }

    /// The last part of the name (`a/b/boot.img` -> `boot.img`).
    pub fn base(&self) -> &str {
        self.name.rsplit('/').next().unwrap_or(&self.name)
    }
}

/// A window of a file (an archive stored inside another one, read in
/// place).
pub struct Window<R> {
    inner: R,
    start: u64,
    len: u64,
    pos: u64,
}

impl<R: Read + Seek> Window<R> {
    pub fn new(inner: R, start: u64, len: u64) -> Window<R> {
        Window {
            inner,
            start,
            len,
            pos: 0,
        }
    }
}

impl<R: Read + Seek> Read for Window<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.pos >= self.len {
            return Ok(0);
        }
        let n = (buf.len() as u64).min(self.len - self.pos) as usize;
        self.inner.seek(SeekFrom::Start(self.start + self.pos))?;
        let got = self.inner.read(&mut buf[..n])?;
        self.pos += got as u64;
        Ok(got)
    }
}

impl<R: Read + Seek> Seek for Window<R> {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let p = match to {
            SeekFrom::Start(p) => p as i128,
            SeekFrom::End(d) => self.len as i128 + d as i128,
            SeekFrom::Current(d) => self.pos as i128 + d as i128,
        };
        if p < 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "before the start",
            ));
        }
        self.pos = p as u64;
        Ok(self.pos)
    }
}

/// The most an entry read into memory may hold unless a caller says more:
/// boot, init_boot, vendor_boot and vbmeta images are far smaller (review
/// 0.2.0 security L3: a deflate bomb declaring 50 GiB is refused before a
/// byte is inflated).
pub const MAX_IN_MEMORY: u64 = 512 << 20;
/// An entry extracted to disk may be at most this many times the archive
/// it comes from ...
pub const MAX_RATIO: u64 = 8;
/// ... and never more than this.
pub const MAX_ON_DISK: u64 = 16 << 30;
/// What is kept free beside an extraction (the system and other programs).
pub const DISK_MARGIN: u64 = 256 << 20;
/// The least [`Zip::disk_limit`] gives, whatever the archive's size.
pub const MIN_ON_DISK: u64 = 1 << 30;

/// The free bytes of the file system holding `dir`, where it can be told
/// (Unix: statvfs; elsewhere None - then nothing is checked up front and a
/// full disk ends the write with its own error).
pub fn free_space(dir: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let c = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
        let mut st = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
        // SAFETY: `c` is a NUL-terminated path, `st` a writable statvfs.
        let rc = unsafe { libc::statvfs(c.as_ptr(), st.as_mut_ptr()) };
        if rc != 0 {
            return None;
        }
        // SAFETY: statvfs returned 0, so it filled `st`.
        let st = unsafe { st.assume_init() };
        // (the field types differ between the Unix targets)
        #[allow(clippy::unnecessary_cast, clippy::useless_conversion)]
        let (avail, size) = (st.f_bavail as u64, st.f_frsize as u64);
        Some(avail.saturating_mul(size))
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        None
    }
}

/// Refuses an extraction of `need` bytes into `dir` when the disk has not
/// that much room (plus [`DISK_MARGIN`]).
pub fn check_room(dir: &Path, need: u64) -> Result<()> {
    if let Some(free) = free_space(dir)
        && free < need.saturating_add(DISK_MARGIN)
    {
        return Err(Error::Refused(format!(
            "not enough free disk space in {}: {} MiB needed, {} MiB free",
            dir.display(),
            need.saturating_add(DISK_MARGIN) >> 20,
            free >> 20
        )));
    }
    Ok(())
}

pub struct Zip<R> {
    r: R,
    pub len: u64,
    pub entries: Vec<Entry>,
}

fn io(e: std::io::Error) -> Error {
    Error::Io(e.to_string())
}

fn bad(m: &str) -> Error {
    Error::Refused(format!("not a usable ZIP archive: {m}"))
}

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}
fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(b[i..i + 8].try_into().unwrap())
}

impl Zip<File> {
    /// A ZIP file on this computer (a regular file, not followed if a link).
    pub fn open(path: &Path) -> Result<Zip<File>> {
        let m = std::fs::symlink_metadata(path)
            .map_err(|e| Error::Io(format!("{}: {e}", path.display())))?;
        if !m.is_file() {
            return Err(Error::Refused(format!(
                "{} is not a regular file",
                path.display()
            )));
        }
        let f = File::open(path).map_err(|e| Error::Io(format!("{}: {e}", path.display())))?;
        Zip::new(f)
    }
}

fn name_ok(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 1024
        && !n.contains('\0')
        && !n.contains('\\')
        && !n.starts_with('/')
        && !n.split('/').any(|p| p == "..")
}

impl<R> Zip<R> {
    /// The most one entry of this archive may be written out as (see
    /// [`MAX_RATIO`], [`MAX_ON_DISK`]): an entry declaring more is refused
    /// before it is inflated.
    pub fn disk_limit(&self) -> u64 {
        // (a small archive may still hold a well-compressing image - a GSI's
        // zeros: at least MIN_ON_DISK, the disk's room checked apart)
        self.len
            .saturating_mul(MAX_RATIO)
            .max(MIN_ON_DISK)
            .min(MAX_ON_DISK)
    }
}

impl<R: Read + Seek> Zip<R> {
    pub fn new(mut r: R) -> Result<Zip<R>> {
        let len = r.seek(SeekFrom::End(0)).map_err(io)?;
        if len < 22 {
            return Err(bad("too short"));
        }
        let tail_len = len.min(22 + 65_535 + 20);
        r.seek(SeekFrom::Start(len - tail_len)).map_err(io)?;
        let mut tail = vec![0u8; tail_len as usize];
        r.read_exact(&mut tail).map_err(io)?;
        let at = (0..=tail.len() - 22)
            .rev()
            .find(|&i| u32_at(&tail, i) == EOCD)
            .ok_or_else(|| bad("no end of central directory"))?;
        let e = &tail[at..];
        let mut count = u16_at(e, 10) as u64;
        let mut cd_size = u32_at(e, 12) as u64;
        let mut cd_off = u32_at(e, 16) as u64;
        // ZIP64: the locator right before the end record
        if (count == 0xffff || cd_size == 0xffff_ffff || cd_off == 0xffff_ffff) && at >= 20 {
            let l = &tail[at - 20..at];
            if u32_at(l, 0) == EOCD64_LOCATOR {
                let off = u64_at(l, 8);
                if off.checked_add(56).is_none_or(|end| end > len) {
                    return Err(bad("a ZIP64 record past the end"));
                }
                r.seek(SeekFrom::Start(off)).map_err(io)?;
                let mut z = [0u8; 56];
                r.read_exact(&mut z).map_err(io)?;
                if u32_at(&z, 0) != EOCD64 {
                    return Err(bad("a bad ZIP64 record"));
                }
                count = u64_at(&z, 32);
                cd_size = u64_at(&z, 40);
                cd_off = u64_at(&z, 48);
            }
        }
        if count as usize > MAX_ENTRIES {
            return Err(bad("too many entries"));
        }
        if cd_off.checked_add(cd_size).is_none_or(|e| e > len) || cd_size > 64 << 20 {
            return Err(bad("a central directory past the end"));
        }
        r.seek(SeekFrom::Start(cd_off)).map_err(io)?;
        let mut cd = vec![0u8; cd_size as usize];
        r.read_exact(&mut cd).map_err(io)?;
        let mut entries = Vec::with_capacity(count as usize);
        let mut i = 0usize;
        for _ in 0..count {
            if i + 46 > cd.len() || u32_at(&cd, i) != CENTRAL {
                return Err(bad("a broken central directory"));
            }
            let flags = u16_at(&cd, i + 8);
            let method = u16_at(&cd, i + 10);
            let crc = u32_at(&cd, i + 16);
            let mut compressed = u32_at(&cd, i + 20) as u64;
            let mut size = u32_at(&cd, i + 24) as u64;
            let name_len = u16_at(&cd, i + 28) as usize;
            let extra_len = u16_at(&cd, i + 30) as usize;
            let comment_len = u16_at(&cd, i + 32) as usize;
            let mut local_offset = u32_at(&cd, i + 42) as u64;
            let end = i + 46 + name_len + extra_len + comment_len;
            if end > cd.len() {
                return Err(bad("a broken central directory"));
            }
            let name = String::from_utf8_lossy(&cd[i + 46..i + 46 + name_len]).into_owned();
            let mut extra = &cd[i + 46 + name_len..i + 46 + name_len + extra_len];
            while extra.len() >= 4 {
                let id = u16_at(extra, 0);
                let n = (u16_at(extra, 2) as usize).min(extra.len() - 4);
                if id == 0x0001 {
                    let mut f = &extra[4..4 + n];
                    for v in [&mut size, &mut compressed, &mut local_offset] {
                        if *v == 0xffff_ffff && f.len() >= 8 {
                            *v = u64_at(f, 0);
                            f = &f[8..];
                        }
                    }
                }
                extra = &extra[4 + n..];
            }
            i = end;
            if flags & 1 != 0 {
                return Err(bad(&format!("{name} is encrypted")));
            }
            if !name_ok(&name) {
                return Err(bad("an entry with a name that is not a plain path"));
            }
            entries.push(Entry {
                name,
                method,
                compressed,
                size,
                crc,
                local_offset,
            });
        }
        Ok(Zip { r, len, entries })
    }

    /// The entry named exactly `name`.
    pub fn find(&self, name: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.name == name)
    }

    /// Where an entry's data starts (after its local header).
    pub fn data_offset(&mut self, e: &Entry) -> Result<u64> {
        if e.local_offset.checked_add(30).is_none_or(|x| x > self.len) {
            return Err(bad("a local header past the end"));
        }
        self.r.seek(SeekFrom::Start(e.local_offset)).map_err(io)?;
        let mut h = [0u8; 30];
        self.r.read_exact(&mut h).map_err(io)?;
        if u32_at(&h, 0) != LOCAL {
            return Err(bad("a broken local header"));
        }
        let start = e.local_offset + 30 + u16_at(&h, 26) as u64 + u16_at(&h, 28) as u64;
        if start.checked_add(e.compressed).is_none_or(|x| x > self.len) {
            return Err(bad("an entry past the end"));
        }
        Ok(start)
    }

    /// The entry's content into `out` (its size and CRC-32 checked); at
    /// most `max` bytes. `progress` gets the bytes written so far; `cancel`
    /// stops it.
    pub fn extract(
        &mut self,
        e: &Entry,
        out: &mut dyn Write,
        max: u64,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u64),
    ) -> Result<u64> {
        if e.size > max {
            return Err(Error::Refused(format!(
                "{} is larger than {max} bytes",
                e.name
            )));
        }
        let start = self.data_offset(e)?;
        self.r.seek(SeekFrom::Start(start)).map_err(io)?;
        let mut crc = Crc32::new();
        let mut written = 0u64;
        let mut inbuf = vec![0u8; 256 * 1024];
        let mut left = e.compressed;
        let mut emit = |b: &[u8], written: &mut u64| -> Result<()> {
            *written += b.len() as u64;
            if *written > e.size {
                return Err(bad(&format!("{} is longer than it says", e.name)));
            }
            crc.update(b);
            out.write_all(b).map_err(io)?;
            Ok(())
        };
        match e.method {
            0 => {
                while left > 0 {
                    if cancel.load(Ordering::SeqCst) {
                        return Err(Error::Cancelled);
                    }
                    let n = (inbuf.len() as u64).min(left) as usize;
                    self.r.read_exact(&mut inbuf[..n]).map_err(io)?;
                    left -= n as u64;
                    emit(&inbuf[..n], &mut written)?;
                    progress(written);
                }
            }
            8 => {
                use miniz_oxide::inflate::stream::{InflateState, inflate};
                use miniz_oxide::{DataFormat, MZFlush, MZStatus};
                let mut st = InflateState::new_boxed(DataFormat::Raw);
                let mut outbuf = vec![0u8; 256 * 1024];
                let (mut have, mut at) = (0usize, 0usize);
                loop {
                    if cancel.load(Ordering::SeqCst) {
                        return Err(Error::Cancelled);
                    }
                    if at == have && left > 0 {
                        let n = (inbuf.len() as u64).min(left) as usize;
                        self.r.read_exact(&mut inbuf[..n]).map_err(io)?;
                        left -= n as u64;
                        have = n;
                        at = 0;
                    }
                    // (never Finish: on a first call it means "the whole output fits",
                    // and a buffer smaller than the entry then fails for good)
                    let flush = MZFlush::None;
                    let res = inflate(&mut st, &inbuf[at..have], &mut outbuf, flush);
                    at += res.bytes_consumed;
                    emit(&outbuf[..res.bytes_written], &mut written)?;
                    progress(written);
                    match res.status {
                        Ok(MZStatus::StreamEnd) => break,
                        Ok(_) => {
                            if res.bytes_consumed == 0
                                && res.bytes_written == 0
                                && left == 0
                                && at == have
                            {
                                return Err(bad(&format!("{} is cut short", e.name)));
                            }
                        }
                        Err(miniz_oxide::MZError::Buf) if left == 0 && at == have => {
                            return Err(bad(&format!("{} is cut short", e.name)));
                        }
                        Err(miniz_oxide::MZError::Buf) => {}
                        Err(_) => return Err(bad(&format!("{} does not inflate", e.name))),
                    }
                }
            }
            m => {
                return Err(bad(&format!(
                    "{} uses compression method {m} (only stored and deflated are read)",
                    e.name
                )));
            }
        }
        if written != e.size {
            return Err(bad(&format!("{} is shorter than it says", e.name)));
        }
        if crc.finish() != e.crc {
            return Err(bad(&format!("{} fails its CRC-32 check", e.name)));
        }
        Ok(written)
    }

    /// A small entry (a text file) whole.
    pub fn read_small(&mut self, e: &Entry, max: u64) -> Result<Vec<u8>> {
        let mut v = Vec::new();
        self.extract(e, &mut v, max, &AtomicBool::new(false), &mut |_| {})?;
        Ok(v)
    }

    /// A stored entry as a window of the archive (an archive inside an
    /// archive, read in place). None when it is compressed.
    pub fn window(mut self, e: &Entry) -> Result<Option<Window<R>>> {
        if e.method != 0 || e.compressed != e.size {
            return Ok(None);
        }
        let start = self.data_offset(e)?;
        Ok(Some(Window::new(self.r, start, e.size)))
    }
}

/// CRC-32 (IEEE), as ZIP uses it.
pub struct Crc32(u32);

fn crc_table() -> &'static [u32; 256] {
    static T: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    T.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, v) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
            *v = c;
        }
        t
    })
}

impl Crc32 {
    pub fn new() -> Crc32 {
        Crc32(0xffff_ffff)
    }
    pub fn update(&mut self, b: &[u8]) {
        let t = crc_table();
        let mut c = self.0;
        for &x in b {
            c = t[((c ^ x as u32) & 0xff) as usize] ^ (c >> 8);
        }
        self.0 = c;
    }
    pub fn finish(&self) -> u32 {
        self.0 ^ 0xffff_ffff
    }
}

impl Default for Crc32 {
    fn default() -> Self {
        Crc32::new()
    }
}

/// A writer that hashes what goes through it (SHA-256).
pub struct HashWriter<W> {
    pub inner: W,
    ctx: ring::digest::Context,
}

impl<W: Write> HashWriter<W> {
    pub fn new(inner: W) -> HashWriter<W> {
        HashWriter {
            inner,
            ctx: ring::digest::Context::new(&ring::digest::SHA256),
        }
    }
    pub fn finish(self) -> (W, [u8; 32]) {
        let d = self.ctx.finish();
        (self.inner, d.as_ref().try_into().unwrap())
    }
}

impl<W: Write> Write for HashWriter<W> {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(b)?;
        self.ctx.update(&b[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// A file's SHA-256, streamed; `cancel` stops it.
pub fn sha256_file(path: &Path, cancel: &AtomicBool) -> Result<[u8; 32]> {
    let mut f = File::open(path).map_err(|e| Error::Io(format!("{}: {e}", path.display())))?;
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf = vec![0u8; 1 << 20];
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err(Error::Cancelled);
        }
        let n = f.read(&mut buf).map_err(io)?;
        if n == 0 {
            break;
        }
        ctx.update(&buf[..n]);
    }
    Ok(ctx.finish().as_ref().try_into().unwrap())
}

/// Lower-case hex.
pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// A SHA-256 typed or pasted by the user: 64 hex digits (spaces and a
/// trailing file name, as `sha256sum` prints, are allowed).
pub fn parse_sha256(s: &str) -> Option<[u8; 32]> {
    let h = s.split_whitespace().next()?;
    if h.len() != 64 || !h.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(&h[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_and_hash_helpers() {
        let mut c = Crc32::new();
        c.update(b"123456789");
        assert_eq!(c.finish(), 0xCBF4_3926);
        assert!(parse_sha256(&"ab".repeat(32)).is_some());
        assert!(parse_sha256(&format!("{}  file.zip", "AB".repeat(32))).is_some());
        assert!(parse_sha256("abc").is_none());
        assert!(parse_sha256(&"zz".repeat(32)).is_none());
        assert!(!name_ok("../x") && !name_ok("/x") && !name_ok("a/../b") && name_ok("a/b.img"));
    }
}
