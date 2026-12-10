//! What an APK says about itself (0.2.2, the install's check against the
//! installed app): its package name, version code and name, whether it
//! is a split - from its binary `AndroidManifest.xml` - and the
//! certificates its signing block names. Read, never trusted: nothing here
//! decides anything Android does not check again when it installs; a
//! file that does not read is "not known", never a guess.
//!
//! Read from a file on this computer, or in place on the phone
//! ([`PhoneFile`]: `dd` in 64 KiB blocks - the end record, the central
//! directory, the manifest and the signing block only, never the whole
//! APK). Bounded: a manifest of at most 4 MiB, a signing block of at most
//! 16 MiB, every offset and length checked.

use std::collections::HashMap;
use std::io::{self, Read, Seek, SeekFrom};
use std::time::Duration;

use buddy_adb::{Cancel, Ctl};
use buddy_device::Device;
use buddy_device::cmd::Cmd;

/// The most a manifest may inflate to.
const MAX_MANIFEST: u64 = 4 << 20;
/// The largest signing block read.
const MAX_BLOCK: u64 = 16 << 20;

const ATTR_VERSION_CODE: u32 = 0x0101_021b;
const ATTR_VERSION_NAME: u32 = 0x0101_021c;
const ATTR_VERSION_CODE_MAJOR: u32 = 0x0101_0576;

/// The `<manifest>` element's attributes this reads.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Manifest {
    pub package: String,
    /// `versionCodeMajor` << 32 | `versionCode` (Android's long version).
    pub version_code: Option<u64>,
    /// None where it is not a plain string (a resource reference).
    pub version_name: Option<String>,
    /// A split's name (`split="config.de"`); None for a base APK.
    pub split: Option<String>,
    /// `<uses-sdk android:minSdkVersion>` (None: not there, or a codename).
    pub min_sdk: Option<u32>,
    /// `<uses-sdk android:targetSdkVersion>` (None: not there).
    pub target_sdk: Option<u32>,
    /// `<application android:testOnly="true">`: Android installs it only
    /// with `-t` (an IDE's run build).
    pub test_only: bool,
}

/// What [`inspect`] reads out of one APK.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ApkMeta {
    pub manifest: Manifest,
    /// The signing block's certificates; None where there is none (a v1
    /// only APK) or it does not read.
    pub certs: Option<buddy_cert::apk::BlockCerts>,
    /// The ABIs it has native code for (`lib/<abi>/`); empty: none.
    pub abis: Vec<String>,
    /// A v1 (JAR) signature's file is in it (`META-INF/*.RSA`, `.DSA`,
    /// `.EC`) - not verified here.
    pub v1: bool,
}

fn u16_at(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        b.get(i..i.checked_add(2)?)?.try_into().ok()?,
    ))
}
fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        b.get(i..i.checked_add(4)?)?.try_into().ok()?,
    ))
}
fn u64_at(b: &[u8], i: usize) -> Option<u64> {
    Some(u64::from_le_bytes(
        b.get(i..i.checked_add(8)?)?.try_into().ok()?,
    ))
}

/// A binary XML string pool, read on demand.
struct Pool<'a> {
    chunk: &'a [u8],
    count: usize,
    utf8: bool,
    offsets: usize,
    strings: usize,
}

/// The longest string read out of a pool (a package, a version).
const MAX_STRING: usize = 4096;
/// The most attributes an element may have (`<manifest>` has about ten).
const MAX_ATTRS: usize = 256;
/// The most elements looked through for `<uses-sdk>`.
const MAX_ELEMENTS: usize = 4096;

const ATTR_MIN_SDK: u32 = 0x0101_020c;
const ATTR_TARGET_SDK: u32 = 0x0101_0270;
const ATTR_TEST_ONLY: u32 = 0x0101_0272;

impl Pool<'_> {
    fn new(chunk: &[u8]) -> Option<Pool<'_>> {
        let header = u16_at(chunk, 2)? as usize;
        let count = u32_at(chunk, 8)? as usize;
        let flags = u32_at(chunk, 16)?;
        let strings = u32_at(chunk, 20)? as usize;
        if count > 1 << 20 || header.checked_add(count.checked_mul(4)?)? > chunk.len() {
            return None;
        }
        Some(Pool {
            chunk,
            count,
            utf8: flags & 0x100 != 0,
            offsets: header,
            strings,
        })
    }

    /// String `i`'s bytes: (UTF-8 or UTF-16 code units, their count).
    /// None past the pool or longer than [`MAX_STRING`] - its length is
    /// read first, nothing decoded.
    fn raw(&self, i: u32) -> Option<(&[u8], usize)> {
        let i = i as usize;
        if i >= self.count {
            return None;
        }
        let off = u32_at(self.chunk, self.offsets + 4 * i)? as usize;
        let at = self.strings.checked_add(off)?;
        let b = self.chunk.get(at..)?;
        let (len, start, unit) = if self.utf8 {
            // (the UTF-16 length, then the UTF-8 length: one or two bytes each)
            let skip = |b: &[u8]| -> Option<(usize, usize)> {
                let first = *b.first()? as usize;
                if first & 0x80 != 0 {
                    Some((((first & 0x7f) << 8) | *b.get(1)? as usize, 2))
                } else {
                    Some((first, 1))
                }
            };
            let (_, n1) = skip(b)?;
            let (len, n2) = skip(b.get(n1..)?)?;
            (len, n1 + n2, 1)
        } else {
            let first = u16_at(b, 0)? as usize;
            if first & 0x8000 != 0 {
                (((first & 0x7fff) << 16) | u16_at(b, 2)? as usize, 4, 2)
            } else {
                (first, 2, 2)
            }
        };
        if len > MAX_STRING {
            return None;
        }
        Some((b.get(start..start.checked_add(len * unit)?)?, len))
    }

    /// String `i` (at most [`MAX_STRING`] characters).
    fn get(&self, i: u32) -> Option<String> {
        let (b, _) = self.raw(i)?;
        if self.utf8 {
            Some(String::from_utf8_lossy(b).into_owned())
        } else {
            let units: Vec<u16> = b
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes(*c))
                .collect();
            Some(String::from_utf16_lossy(&units))
        }
    }

    /// Whether string `i` is the ASCII `s` (its length compared first:
    /// nothing allocated, nothing decoded for a long one).
    fn eq(&self, i: u32, s: &str) -> bool {
        let Some((b, len)) = self.raw(i) else {
            return false;
        };
        if len != s.len() {
            return false;
        }
        if self.utf8 {
            b == s.as_bytes()
        } else {
            b.as_chunks::<2>()
                .0
                .iter()
                .zip(s.bytes())
                .all(|(c, x)| c[0] == x && c[1] == 0)
        }
    }
}

/// One attribute of an element.
struct Attr {
    name: u32,
    /// Its resource id, where the resource map names one.
    res: Option<u32>,
    raw: u32,
    typ: u8,
    data: u32,
}

impl Attr {
    fn string(&self, pool: &Pool) -> Option<String> {
        if self.raw != u32::MAX {
            pool.get(self.raw)
        } else if self.typ == 0x03 {
            pool.get(self.data)
        } else {
            None
        }
    }

    fn int(&self) -> Option<u64> {
        matches!(self.typ, 0x10 | 0x11).then_some(self.data as u64)
    }

    /// A boolean's value (`true` is any non-zero data).
    fn boolean(&self) -> Option<bool> {
        (self.typ == 0x12).then_some(self.data != 0)
    }

    /// Whether it is the attribute `id` (by its resource id), or - where
    /// the map has none for it - named `name`.
    fn is(&self, pool: &Pool, id: Option<u32>, name: &str) -> bool {
        match (self.res, id) {
            (Some(r), Some(i)) => r == i,
            (Some(_), None) => false,
            (None, _) => pool.eq(self.name, name),
        }
    }
}

/// An element's name and attributes (at most [`MAX_ATTRS`]).
fn element(chunk: &[u8], header: usize, resmap: &[u8]) -> Option<(u32, Vec<Attr>)> {
    let name = u32_at(chunk, header + 4)?;
    let start = u16_at(chunk, header + 8)? as usize;
    let each = u16_at(chunk, header + 10)? as usize;
    let count = u16_at(chunk, header + 12)? as usize;
    if each < 20 || count > MAX_ATTRS {
        return None;
    }
    let mut attrs = Vec::with_capacity(count);
    for k in 0..count {
        let a = header
            .checked_add(start)?
            .checked_add(k.checked_mul(each)?)?;
        let name = u32_at(chunk, a + 4)?;
        attrs.push(Attr {
            name,
            res: (name as usize)
                .checked_mul(4)
                .and_then(|i| u32_at(resmap, i)),
            raw: u32_at(chunk, a + 8)?,
            typ: *chunk.get(a + 15)?,
            data: u32_at(chunk, a + 16)?,
        });
    }
    Some((name, attrs))
}

/// The `<manifest>` element of a binary `AndroidManifest.xml`, and its
/// `<uses-sdk android:minSdkVersion>`. Attribute names are matched by
/// their resource id where the resource map has one (an obfuscator may
/// rename the strings), else by name. Bounded: chunks, elements,
/// attributes and every string read (review 0.2.2 M-3).
pub fn parse_manifest(b: &[u8]) -> Result<Manifest, String> {
    let bad = |m: &str| format!("the APK's manifest does not read ({m})");
    if u16_at(b, 0) != Some(0x0003) {
        return Err(bad("not binary XML"));
    }
    let total = (u32_at(b, 4).ok_or_else(|| bad("cut short"))? as usize).min(b.len());
    let mut at = u16_at(b, 2).ok_or_else(|| bad("cut short"))? as usize;
    let mut pool: Option<Pool> = None;
    let mut resmap: &[u8] = &[];
    let mut chunks = 0;
    let mut elements = 0;
    let mut found: Option<Manifest> = None;
    while at.checked_add(8).is_some_and(|e| e <= total) {
        chunks += 1;
        if chunks > 100_000 {
            return Err(bad("too many chunks"));
        }
        let typ = u16_at(b, at).unwrap_or(0);
        let header = u16_at(b, at + 2).unwrap_or(0) as usize;
        let size = u32_at(b, at + 4).unwrap_or(0) as usize;
        let end = at
            .checked_add(size)
            .filter(|&e| size >= 8 && e <= total && header <= size)
            .ok_or_else(|| bad("a broken chunk"))?;
        let chunk = &b[at..end];
        match typ {
            0x0001 if pool.is_none() => {
                pool = Some(Pool::new(chunk).ok_or_else(|| bad("a broken string pool"))?);
            }
            0x0180 => resmap = &chunk[header..],
            0x0102 => {
                let pool = pool.as_ref().ok_or_else(|| bad("no string pool"))?;
                let (name, attrs) =
                    element(chunk, header, resmap).ok_or_else(|| bad("a broken element"))?;
                match &mut found {
                    None => {
                        if !pool.eq(name, "manifest") {
                            return Err(bad("the first element is not <manifest>"));
                        }
                        found = Some(manifest(pool, &attrs).ok_or_else(|| bad("no package"))?);
                    }
                    Some(m) => {
                        let sdk = |id: u32, name: &str| {
                            attrs
                                .iter()
                                .find(|a| a.is(pool, Some(id), name))
                                .and_then(Attr::int)
                                .and_then(|v| u32::try_from(v).ok())
                        };
                        if pool.eq(name, "uses-sdk") {
                            m.min_sdk = sdk(ATTR_MIN_SDK, "minSdkVersion");
                            m.target_sdk = sdk(ATTR_TARGET_SDK, "targetSdkVersion");
                        }
                        // (<application> comes after <uses-sdk>: the last
                        // element looked at)
                        if pool.eq(name, "application") {
                            m.test_only = attrs
                                .iter()
                                .find(|a| a.is(pool, Some(ATTR_TEST_ONLY), "testOnly"))
                                .and_then(Attr::boolean)
                                .unwrap_or(false);
                            break;
                        }
                        elements += 1;
                        if elements > MAX_ELEMENTS {
                            break;
                        }
                    }
                }
            }
            _ => {}
        }
        at = end;
    }
    found.ok_or_else(|| bad("no <manifest> element"))
}

/// The `<manifest>` element's attributes.
fn manifest(pool: &Pool, attrs: &[Attr]) -> Option<Manifest> {
    let mut m = Manifest::default();
    let (mut major, mut minor) = (None::<u64>, None::<u64>);
    for a in attrs {
        if a.is(pool, Some(ATTR_VERSION_CODE), "versionCode") {
            minor = a.int();
        } else if a.is(pool, Some(ATTR_VERSION_CODE_MAJOR), "versionCodeMajor") {
            major = a.int();
        } else if a.is(pool, Some(ATTR_VERSION_NAME), "versionName") {
            m.version_name = a.string(pool);
        } else if a.is(pool, None, "package") {
            m.package = a.string(pool).unwrap_or_default();
        } else if a.is(pool, None, "split") {
            m.split = a.string(pool);
        }
    }
    if !buddy_device::cmd::is_package(&m.package) {
        return None;
    }
    m.version_code = minor.map(|v| (major.unwrap_or(0) << 32) | (v & 0xffff_ffff));
    Some(m)
}

/// The APK's signing block (the bytes from its first size field to the
/// magic right before the central directory); None where it has none.
fn signing_block<R: Read + Seek>(r: &mut R) -> io::Result<Option<Vec<u8>>> {
    let len = r.seek(SeekFrom::End(0))?;
    if len < 22 {
        return Ok(None);
    }
    let tail_len = len.min(22 + 65_535);
    r.seek(SeekFrom::Start(len - tail_len))?;
    let mut tail = vec![0u8; tail_len as usize];
    r.read_exact(&mut tail)?;
    let Some(eocd) = (0..=tail.len() - 22)
        .rev()
        .find(|&i| tail[i..i + 4] == [0x50, 0x4b, 0x05, 0x06])
    else {
        return Ok(None);
    };
    let Some(cd) = u32_at(&tail, eocd + 16).map(u64::from) else {
        return Ok(None);
    };
    if !(32..=len).contains(&cd) {
        return Ok(None);
    }
    r.seek(SeekFrom::Start(cd - 24))?;
    let mut foot = [0u8; 24];
    r.read_exact(&mut foot)?;
    if &foot[8..] != b"APK Sig Block 42" {
        return Ok(None);
    }
    let size = u64_at(&foot, 0).unwrap_or(0);
    let Some(start) = size
        .checked_add(8)
        .filter(|n| (32..=MAX_BLOCK).contains(n))
        .and_then(|n| cd.checked_sub(n))
    else {
        return Ok(None);
    };
    r.seek(SeekFrom::Start(start))?;
    let mut block = vec![0u8; (cd - start) as usize];
    r.read_exact(&mut block)?;
    Ok(Some(block))
}

/// The certificates of an APK's signing block (None: it has none, or
/// they do not read).
pub fn block_certs_of<R: Read + Seek>(mut r: R) -> io::Result<Option<buddy_cert::apk::BlockCerts>> {
    Ok(signing_block(&mut r)?.and_then(|b| buddy_cert::apk::block_certs(&b).ok()))
}

/// An APK's manifest and signers, from a file read in place.
pub fn inspect<R: Read + Seek>(mut r: R) -> Result<ApkMeta, String> {
    let (manifest, abis, v1) = {
        let mut zip = buddy_fastboot::zip::Zip::new(&mut r).map_err(|e| e.to_string())?;
        let e = zip
            .find("AndroidManifest.xml")
            .cloned()
            .ok_or("the APK has no AndroidManifest.xml")?;
        if e.size > MAX_MANIFEST {
            return Err("the APK's manifest is too large".into());
        }
        let axml = zip
            .read_small(&e, MAX_MANIFEST)
            .map_err(|e| e.to_string())?;
        let mut abis: Vec<String> = Vec::new();
        let v1 = zip.entries.iter().any(|e| {
            let n = e.name.to_ascii_uppercase();
            n.starts_with("META-INF/")
                && !n["META-INF/".len()..].contains('/')
                && (n.ends_with(".RSA") || n.ends_with(".DSA") || n.ends_with(".EC"))
        });
        for e in &zip.entries {
            if let Some(abi) = e.name.strip_prefix("lib/").and_then(|r| r.split_once('/'))
                && !abi.0.is_empty()
                && !abis.iter().any(|a| a == abi.0)
                && abis.len() < 16
            {
                abis.push(abi.0.to_owned());
            }
        }
        (parse_manifest(&axml)?, abis, v1)
    };
    let certs = block_certs_of(&mut r).map_err(|e| e.to_string())?;
    Ok(ApkMeta {
        manifest,
        certs,
        abis,
        v1,
    })
}

/// An APK on this computer, read in place.
// gui-worker: the install's check
pub fn inspect_local(path: &std::path::Path) -> Result<ApkMeta, String> {
    let f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    inspect(io::BufReader::new(f))
}

/// A file on the phone read in place: `dd` of 64 KiB blocks, those read
/// kept (at most [`PhoneFile::MAX_READS`] reads, then an error).
pub struct PhoneFile<'a> {
    dev: &'a Device,
    path: Vec<u8>,
    len: u64,
    pos: u64,
    blocks: HashMap<u64, Vec<u8>>,
    reads: usize,
    cached: usize,
    cancel: &'a Cancel,
}

impl<'a> PhoneFile<'a> {
    const BLOCK: u64 = 64 * 1024;
    /// The most blocks one `dd` reads.
    const MAX_RUN: u64 = 64;
    pub const MAX_READS: usize = 64;
    /// The most bytes kept (the central directory is at most 64 MiB, the
    /// signing block 16 MiB, the manifest 4 MiB - review I-6).
    const MAX_CACHED: usize = 96 << 20;

    // gui-worker: the install's check
    pub fn open(dev: &'a Device, path: &[u8], cancel: &'a Cancel) -> Result<PhoneFile<'a>, String> {
        let st = buddy_device::files::stat(dev, path, &Ctl::timeout(buddy_device::SHORT))
            .map_err(|e| e.to_string())?
            .ok_or("no such file on the phone")?;
        if !st.is_file() {
            return Err("not a regular file".into());
        }
        Ok(PhoneFile {
            dev,
            path: path.to_vec(),
            len: st.size,
            pos: 0,
            blocks: HashMap::new(),
            reads: 0,
            cached: 0,
            cancel,
        })
    }

    /// How many `dd` reads it took (the tests).
    pub fn reads(&self) -> usize {
        self.reads
    }

    // gui-worker: PhoneFile's reads
    fn fetch(&mut self, first: u64, n: u64) -> io::Result<()> {
        if self.reads >= Self::MAX_READS {
            return Err(io::Error::other("too many reads of the APK on the phone"));
        }
        self.reads += 1;
        let mut src = b"if=".to_vec();
        src.extend_from_slice(&self.path);
        let c = Cmd::new("dd")
            .path(&src)
            .and_then(|c| c.arg(&format!("bs={}", Self::BLOCK)))
            .and_then(|c| c.arg(&format!("skip={first}")))
            .and_then(|c| c.arg(&format!("count={n}")))
            .map_err(|e| io::Error::other(e.to_string()))?
            .quiet();
        let want = ((first + n) * Self::BLOCK).min(self.len) - first * Self::BLOCK;
        let out = self
            .dev
            .exec(
                &c,
                &Ctl::timeout(Duration::from_secs(30)).with_cancel(self.cancel),
                (n * Self::BLOCK) as usize + 1,
            )
            .map_err(|e| io::Error::other(e.to_string()))?;
        if out.len() as u64 != want {
            return Err(io::Error::other(
                "the phone gave a part of the APK of another length",
            ));
        }
        self.cached += out.len();
        if self.cached > Self::MAX_CACHED {
            return Err(io::Error::other(
                "more of the APK on the phone read than its manifest and signing block need",
            ));
        }
        for (k, b) in out.chunks(Self::BLOCK as usize).enumerate() {
            self.blocks.insert(first + k as u64, b.to_vec());
        }
        Ok(())
    }
}

impl Read for PhoneFile<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.len || buf.is_empty() {
            return Ok(0);
        }
        let idx = self.pos / Self::BLOCK;
        if !self.blocks.contains_key(&idx) {
            // (as many blocks as the read wants, up to MAX_RUN, in one dd)
            let end = (self.pos + buf.len() as u64).min(self.len);
            let last = (end - 1) / Self::BLOCK;
            let mut n = 1;
            while n < Self::MAX_RUN && idx + n <= last && !self.blocks.contains_key(&(idx + n)) {
                n += 1;
            }
            self.fetch(idx, n)?;
        }
        let block = &self.blocks[&idx];
        let off = (self.pos - idx * Self::BLOCK) as usize;
        let n = buf.len().min(block.len().saturating_sub(off));
        if n == 0 {
            return Ok(0);
        }
        buf[..n].copy_from_slice(&block[off..off + n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for PhoneFile<'_> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let p = match to {
            SeekFrom::Start(p) => Some(p),
            SeekFrom::End(d) => self.len.checked_add_signed(d),
            SeekFrom::Current(d) => self.pos.checked_add_signed(d),
        }
        .ok_or_else(|| io::Error::other("a seek before the start"))?;
        self.pos = p;
        Ok(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_version_code_and_a_split() {
        let m = buddy_fake::apk::FakeManifest {
            package: "org.example.notes".into(),
            version_code: (3 << 32) | 7,
            version_name: "3.0-beta".into(),
            split: Some("config.arm64_v8a".into()),
            min_sdk: Some(23),
            ..Default::default()
        };
        let got = parse_manifest(&buddy_fake::apk::manifest_axml(&m)).unwrap();
        assert_eq!(got.package, "org.example.notes");
        assert_eq!(got.version_code, Some((3 << 32) | 7));
        assert_eq!(got.version_name.as_deref(), Some("3.0-beta"));
        assert_eq!(got.split.as_deref(), Some("config.arm64_v8a"));
        assert_eq!(got.min_sdk, Some(23));
    }

    /// A UTF-8 string pool, attribute names known by resource id only (an
    /// obfuscated manifest), a version code in hex.
    #[test]
    fn a_utf8_pool_and_names_by_resource_id() {
        let strings = ["a", "b", "package", "manifest", "9.9", "org.x.y"];
        let mut data = Vec::new();
        let mut offs = Vec::new();
        for s in strings {
            offs.push(data.len() as u32);
            data.push(s.len() as u8);
            data.push(s.len() as u8);
            data.extend_from_slice(s.as_bytes());
            data.push(0);
        }
        while data.len() % 4 != 0 {
            data.push(0);
        }
        let start = 28 + 4 * strings.len() as u32;
        let mut pool = vec![1, 0, 28, 0];
        pool.extend_from_slice(&(start + data.len() as u32).to_le_bytes());
        pool.extend_from_slice(&(strings.len() as u32).to_le_bytes());
        pool.extend_from_slice(&0u32.to_le_bytes());
        pool.extend_from_slice(&0x100u32.to_le_bytes());
        pool.extend_from_slice(&start.to_le_bytes());
        pool.extend_from_slice(&0u32.to_le_bytes());
        for o in offs {
            pool.extend_from_slice(&o.to_le_bytes());
        }
        pool.extend_from_slice(&data);
        let mut resmap = vec![0x80, 0x01, 8, 0];
        resmap.extend_from_slice(&16u32.to_le_bytes());
        resmap.extend_from_slice(&ATTR_VERSION_CODE.to_le_bytes());
        resmap.extend_from_slice(&ATTR_VERSION_NAME.to_le_bytes());
        let attr = |name: u32, raw: u32, typ: u8, data: u32| {
            let mut a = Vec::new();
            for v in [0u32, name, raw] {
                a.extend_from_slice(&v.to_le_bytes());
            }
            a.extend_from_slice(&[8, 0, 0, typ]);
            a.extend_from_slice(&data.to_le_bytes());
            a
        };
        let attrs = [
            attr(0, u32::MAX, 0x11, 0x2a),
            attr(1, 4, 0x03, 4),
            attr(2, 5, 0x03, 5),
        ]
        .concat();
        let mut el = vec![0x02, 0x01, 16, 0];
        el.extend_from_slice(&(36 + attrs.len() as u32).to_le_bytes());
        for v in [1u32, u32::MAX, u32::MAX, 3] {
            el.extend_from_slice(&v.to_le_bytes());
        }
        el.extend_from_slice(&[20, 0, 20, 0, 3, 0, 0, 0, 0, 0, 0, 0]);
        el.extend_from_slice(&attrs);
        let inner = [pool, resmap, el].concat();
        let mut x = vec![3, 0, 8, 0];
        x.extend_from_slice(&(8 + inner.len() as u32).to_le_bytes());
        x.extend_from_slice(&inner);
        let m = parse_manifest(&x).unwrap();
        assert_eq!(m.package, "org.x.y");
        assert_eq!(m.version_code, Some(42));
        assert_eq!(m.version_name.as_deref(), Some("9.9"));
        assert_eq!(m.split, None);
        // a package name that is not one: refused, never guessed
        let bad = [&x[..], b""].concat();
        let at = bad.windows(7).position(|w| w == b"org.x.y").unwrap();
        let mut bad = bad;
        bad[at..at + 7].copy_from_slice(b"org x y");
        assert!(parse_manifest(&bad).is_err());
    }

    #[test]
    fn not_a_manifest() {
        assert!(parse_manifest(b"").is_err());
        assert!(parse_manifest(b"<?xml version").is_err());
        let mut b = vec![3, 0, 8, 0];
        b.extend_from_slice(&8u32.to_le_bytes());
        assert!(parse_manifest(&b).is_err());
        // (a chunk that claims more than there is)
        let mut c = vec![3, 0, 8, 0];
        c.extend_from_slice(&40u32.to_le_bytes());
        c.extend_from_slice(&[1, 0, 28, 0]);
        c.extend_from_slice(&u32::MAX.to_le_bytes());
        assert!(parse_manifest(&c).is_err());
    }
}
