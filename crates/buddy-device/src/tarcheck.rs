//! The members of an app-data archive (`data.tar` of a full app backup,
//! bootroot::backup_full) checked before root extracts it on the phone
//! (review 0.2.0 security M2): every member must be the app's own folder
//! or under it, never absolute, never with `..`, never through or over a
//! symbolic link an earlier member made, never a device node or a pipe,
//! and never a hard link (confirmation review M2: `link(2)` follows a
//! symbolic link in the target's path, and a hard link to a link member
//! is a second, unchecked name of it). A symbolic link itself is kept (an
//! app's `lib` link), as a leaf only. The archive is read once, front to back, and hashed on the
//! way: the bytes sent to the phone are checked to be the bytes checked.
//!
//! The formats toybox and GNU tar write: ustar (with the 155-byte prefix),
//! GNU long names and long links (`L`, `K`) and pax extended headers (`x`:
//! `path`, `linkpath`, `size`; global `g` headers are read and ignored).

use std::collections::HashSet;
use std::io::Read;

/// What an archive holds, once checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Checked {
    pub members: u64,
    /// The bytes of the archive read (the whole file).
    pub bytes: u64,
    /// SHA-256 of those bytes.
    pub sha256: [u8; 32],
}

const BLOCK: usize = 512;
/// The most members an app's data may have.
const MAX_MEMBERS: u64 = 2_000_000;
/// The longest name (GNU long name, pax path) taken.
const MAX_NAME: u64 = 4096;
/// The largest pax header taken.
const MAX_PAX: u64 = 64 * 1024;

struct Reader<'a> {
    r: &'a mut dyn Read,
    hash: ring::digest::Context,
    bytes: u64,
}

impl Reader<'_> {
    /// One block; None at a clean end of the file.
    fn block(&mut self) -> Result<Option<[u8; BLOCK]>, String> {
        let mut b = [0u8; BLOCK];
        let mut got = 0;
        while got < BLOCK {
            match self.r.read(&mut b[got..]) {
                Ok(0) => break,
                Ok(n) => got += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(format!("the archive can't be read: {e}")),
            }
        }
        self.hash.update(&b[..got]);
        self.bytes += got as u64;
        match got {
            0 => Ok(None),
            BLOCK => Ok(Some(b)),
            _ => Err("the archive ends inside a block: cut short".into()),
        }
    }

    /// `size` bytes of member data (kept when `keep`, else only hashed).
    fn data(&mut self, size: u64, keep: bool) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        let mut left = size;
        while left > 0 {
            let b = self
                .block()?
                .ok_or("the archive ends inside a member: cut short")?;
            let n = left.min(BLOCK as u64) as usize;
            if keep {
                out.extend_from_slice(&b[..n]);
            }
            left -= n as u64;
        }
        Ok(out)
    }

    /// The rest of the file (after the end blocks), hashed.
    fn drain(&mut self) -> Result<(), String> {
        let mut b = [0u8; 64 * 1024];
        loop {
            match self.r.read(&mut b) {
                Ok(0) => return Ok(()),
                Ok(n) => {
                    self.hash.update(&b[..n]);
                    self.bytes += n as u64;
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(format!("the archive can't be read: {e}")),
            }
        }
    }
}

/// A NUL-terminated field.
fn field(b: &[u8]) -> &[u8] {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    &b[..end]
}

/// A numeric field: octal (spaces and NULs around it), or base-256 (the
/// high bit of the first byte set).
fn number(b: &[u8]) -> Result<u64, String> {
    if b.first().is_some_and(|c| c & 0x80 != 0) {
        if b[0] & 0x40 != 0 {
            return Err("a negative size in the archive".into());
        }
        let mut v: u64 = u64::from(b[0] & 0x3f);
        for &c in &b[1..] {
            v = v
                .checked_mul(256)
                .and_then(|v| v.checked_add(u64::from(c)))
                .ok_or("a size in the archive is too large")?;
        }
        return Ok(v);
    }
    let t: Vec<u8> = b
        .iter()
        .copied()
        .skip_while(|&c| c == b' ' || c == 0)
        .take_while(|&c| c != b' ' && c != 0)
        .collect();
    if t.is_empty() {
        return Ok(0);
    }
    let mut v: u64 = 0;
    for c in t {
        if !(b'0'..=b'7').contains(&c) {
            return Err("a number in the archive's header is not octal".into());
        }
        v = v
            .checked_mul(8)
            .and_then(|v| v.checked_add(u64::from(c - b'0')))
            .ok_or("a number in the archive's header is too large")?;
    }
    Ok(v)
}

/// Whether the header's checksum holds (the sum of its bytes, the checksum
/// field counted as spaces; signed sums are accepted as old tars wrote).
fn checksum_ok(h: &[u8; BLOCK]) -> bool {
    let Ok(want) = number(&h[148..156]) else {
        return false;
    };
    let mut unsigned: u64 = 0;
    let mut signed: i64 = 0;
    for (i, &c) in h.iter().enumerate() {
        let c = if (148..156).contains(&i) { b' ' } else { c };
        unsigned += u64::from(c);
        signed += i64::from(c as i8);
    }
    want == unsigned || i64::try_from(want).is_ok_and(|w| w == signed)
}

/// A member's path, normalized: `./` and trailing `/` dropped; refused when
/// absolute, empty, or with a `..` (or `.`) part.
fn normalize(name: &[u8]) -> Result<Vec<u8>, String> {
    let shown = || {
        String::from_utf8_lossy(name)
            .chars()
            .take(120)
            .collect::<String>()
    };
    if name.first() == Some(&b'/') {
        return Err(format!("the archive has an absolute member ({})", shown()));
    }
    let mut parts: Vec<&[u8]> = Vec::new();
    for (i, p) in name.split(|&c| c == b'/').enumerate() {
        match p {
            b"" => {}
            b"." if i == 0 => {}
            b"." | b".." => {
                return Err(format!(
                    "the archive has a member with \"..\" or \".\" ({})",
                    shown()
                ));
            }
            p => parts.push(p),
        }
    }
    if parts.is_empty() {
        return Err("the archive has a member without a name".into());
    }
    Ok(parts.join(&b'/'))
}

/// Whether `path` is the app's folder or under it.
fn under(path: &[u8], package: &str) -> bool {
    path == package.as_bytes()
        || (path.starts_with(package.as_bytes()) && path.get(package.len()) == Some(&b'/'))
}

/// The pax records `path`, `linkpath` and `size` of an extended header.
/// A pax header's `path`, `linkpath` and `size`.
type Pax = (Option<Vec<u8>>, Option<Vec<u8>>, Option<u64>);

fn pax(data: &[u8]) -> Result<Pax, String> {
    let (mut path, mut link, mut size) = (None, None, None);
    let mut rest = data;
    while !rest.is_empty() && rest[0] != 0 {
        let sp = rest
            .iter()
            .position(|&c| c == b' ')
            .ok_or("a pax record of the archive has no length")?;
        let len: usize = std::str::from_utf8(&rest[..sp])
            .ok()
            .and_then(|s| s.parse().ok())
            .filter(|&l| l > sp + 1 && l <= rest.len())
            .ok_or("a pax record of the archive has a wrong length")?;
        let rec = &rest[sp + 1..len];
        let rec = rec.strip_suffix(b"\n").unwrap_or(rec);
        if let Some(eq) = rec.iter().position(|&c| c == b'=') {
            let (k, v) = (&rec[..eq], &rec[eq + 1..]);
            match k {
                b"path" => path = Some(v.to_vec()),
                b"linkpath" => link = Some(v.to_vec()),
                b"size" => {
                    size = Some(
                        std::str::from_utf8(v)
                            .ok()
                            .and_then(|s| s.parse().ok())
                            .ok_or("a pax size of the archive is not a number")?,
                    );
                }
                _ => {}
            }
        }
        rest = &rest[len..];
    }
    Ok((path, link, size))
}

/// Reads the whole archive from `r` and checks every member against the
/// rules of the module for the app `package`.
pub fn check_app_tar(r: &mut dyn Read, package: &str) -> Result<Checked, String> {
    let mut rd = Reader {
        r,
        hash: ring::digest::Context::new(&ring::digest::SHA256),
        bytes: 0,
    };
    let mut links: HashSet<Vec<u8>> = HashSet::new();
    let mut members: u64 = 0;
    let (mut long_name, mut long_link, mut pax_next): (Option<Vec<u8>>, Option<Vec<u8>>, _) =
        (None, None, (None, None, None));
    let mut ended = false;
    while let Some(h) = rd.block()? {
        if h.iter().all(|&c| c == 0) {
            // (the end: two zero blocks; the rest of the file - padding to
            // the record size - is read and hashed)
            ended = true;
            break;
        }
        if !checksum_ok(&h) {
            return Err(
                "this is not a tar archive (or it is damaged): a header's checksum is wrong".into(),
            );
        }
        let kind = h[156];
        let mut size = number(&h[124..136])?;
        match kind {
            b'L' | b'K' => {
                if size > MAX_NAME {
                    return Err("the archive has a name longer than 4096 bytes".into());
                }
                let d = rd.data(size, true)?;
                let v = field(&d).to_vec();
                if kind == b'L' {
                    long_name = Some(v);
                } else {
                    long_link = Some(v);
                }
                continue;
            }
            b'x' | b'g' => {
                if size > MAX_PAX {
                    return Err("the archive has a pax header larger than 64 KiB".into());
                }
                let d = rd.data(size, true)?;
                if kind == b'x' {
                    pax_next = pax(&d)?;
                }
                continue;
            }
            _ => {}
        }
        members += 1;
        if members > MAX_MEMBERS {
            return Err("the archive has more than 2 million members".into());
        }
        let (pax_path, pax_link, pax_size) = std::mem::take(&mut pax_next);
        if let Some(s) = pax_size {
            size = s;
        }
        let ustar = &h[257..262] == b"ustar";
        let raw_name = match (pax_path, long_name.take()) {
            (Some(p), _) => p,
            (None, Some(l)) => l,
            (None, None) => {
                let n = field(&h[0..100]);
                let prefix = if ustar { field(&h[345..500]) } else { &[][..] };
                if prefix.is_empty() {
                    n.to_vec()
                } else {
                    [prefix, b"/", n].concat()
                }
            }
        };
        // (a link's target is never read: hard links are refused, and a
        // symbolic link's target is not followed by the checks; the long
        // link name is taken off so it never names the next member)
        let _ = (pax_link, long_link.take());
        let path = normalize(&raw_name)?;
        let shown = String::from_utf8_lossy(&path)
            .chars()
            .take(120)
            .collect::<String>();
        if !under(&path, package) {
            return Err(format!(
                "the archive has a member outside {package}/ ({shown}): it is not this app's data"
            ));
        }
        // (no member through, or over, a link an earlier member made)
        let mut at = 0;
        while let Some(i) = path[at..].iter().position(|&c| c == b'/') {
            if links.contains(&path[..at + i]) {
                return Err(format!(
                    "the archive writes through a link it made ({shown})"
                ));
            }
            at += i + 1;
        }
        if links.contains(&path) {
            return Err(format!("the archive replaces a link it made ({shown})"));
        }
        match kind {
            b'0' | 0 | b'7' => {}
            b'5' => {}
            b'2' => {
                if path == package.as_bytes() {
                    return Err(format!(
                        "the archive's {package} is a link, not the app's folder"
                    ));
                }
                links.insert(path.clone());
            }
            // (confirmation review M2) a hard link is refused outright:
            // link(2) follows a symbolic link in its target's path and
            // makes a second name of a link member, so one could reach or
            // hide a path outside the app; app data has none in practice
            b'1' => {
                return Err(format!(
                    "the archive has a hard link ({shown}): this program does not restore hard links (none is in an app's own data)"
                ));
            }
            b'3' | b'4' => {
                return Err(format!("the archive has a device node ({shown})"));
            }
            b'6' => {
                return Err(format!("the archive has a pipe ({shown})"));
            }
            other => {
                return Err(format!(
                    "the archive has a member of a kind this program does not restore ('{}': {shown})",
                    other.escape_ascii()
                ));
            }
        }
        // (links and folders carry no data; a size on them is skipped as
        // tar skips it)
        let data = if matches!(kind, b'0' | 0 | b'7') {
            size
        } else {
            0
        };
        rd.data(data, false)?;
    }
    if !ended {
        return Err("the archive has no end: cut short".into());
    }
    if members == 0 {
        return Err("the archive is empty".into());
    }
    rd.drain()?;
    let mut sha256 = [0u8; 32];
    sha256.copy_from_slice(rd.hash.finish().as_ref());
    Ok(Checked {
        members,
        bytes: rd.bytes,
        sha256,
    })
}

/// A ustar archive of `members` (path, kind, link target, data) - for the
/// tests here and of the callers.
pub fn build(members: &[(&str, u8, &str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for (name, kind, link, data) in members {
        let mut h = [0u8; BLOCK];
        if name.len() > 100 {
            // (a GNU long name first)
            let mut l = [0u8; BLOCK];
            l[..13].copy_from_slice(b"././@LongLink");
            l[100..108].copy_from_slice(b"0000644\0");
            l[124..136].copy_from_slice(format!("{:011o}\0", name.len() + 1).as_bytes());
            l[156] = b'L';
            l[257..263].copy_from_slice(b"ustar ");
            l[263..265].copy_from_slice(b" \0");
            seal(&mut l);
            out.extend_from_slice(&l);
            let mut d = name.as_bytes().to_vec();
            d.push(0);
            d.resize(d.len().div_ceil(BLOCK) * BLOCK, 0);
            out.extend_from_slice(&d);
            h[..100].copy_from_slice(&name.as_bytes()[..100]);
        } else {
            h[..name.len()].copy_from_slice(name.as_bytes());
        }
        h[100..108].copy_from_slice(b"0000600\0");
        h[108..116].copy_from_slice(b"0000000\0");
        h[116..124].copy_from_slice(b"0000000\0");
        let size = if matches!(kind, b'0' | 0 | b'7') {
            data.len()
        } else {
            0
        };
        h[124..136].copy_from_slice(format!("{size:011o}\0").as_bytes());
        h[136..148].copy_from_slice(b"00000000000\0");
        h[156] = *kind;
        let l = link.as_bytes();
        h[157..157 + l.len().min(100)].copy_from_slice(&l[..l.len().min(100)]);
        h[257..263].copy_from_slice(b"ustar\0");
        h[263..265].copy_from_slice(b"00");
        seal(&mut h);
        out.extend_from_slice(&h);
        if size > 0 {
            let mut d = data.to_vec();
            d.resize(d.len().div_ceil(BLOCK) * BLOCK, 0);
            out.extend_from_slice(&d);
        }
    }
    out.extend_from_slice(&[0u8; 2 * BLOCK]);
    out
}

/// A header's checksum written.
fn seal(h: &mut [u8; BLOCK]) {
    h[148..156].copy_from_slice(b"        ");
    let sum: u32 = h.iter().map(|&c| u32::from(c)).sum();
    h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
}

/// One member: (path, kind, link target, data).
pub type Member = (Vec<u8>, u8, Vec<u8>, Vec<u8>);

/// The members of an archive [`build`] (or tar) wrote: (path, kind, link,
/// data), in order - for the fake phones' `tar -x` and the tests. Long
/// names and pax paths taken; nothing checked beyond the format.
pub fn members(mut b: &[u8]) -> Result<Vec<Member>, String> {
    let mut out = Vec::new();
    let mut long_name = None;
    let mut long_link = None;
    let mut pax_path = None;
    while b.len() >= BLOCK {
        let h: [u8; BLOCK] = b[..BLOCK].try_into().unwrap_or([0; BLOCK]);
        b = &b[BLOCK..];
        if h.iter().all(|&c| c == 0) {
            break;
        }
        if !checksum_ok(&h) {
            return Err("not a tar archive".into());
        }
        let size = usize::try_from(number(&h[124..136])?).map_err(|_| "too large")?;
        let padded = size.div_ceil(BLOCK) * BLOCK;
        if b.len() < padded {
            return Err("cut short".into());
        }
        let data = b[..size].to_vec();
        b = &b[padded..];
        let ustar = &h[257..262] == b"ustar";
        match h[156] {
            b'L' => long_name = Some(field(&data).to_vec()),
            b'K' => long_link = Some(field(&data).to_vec()),
            b'x' => pax_path = pax(&data)?.0,
            b'g' => {}
            kind => {
                let name = pax_path.take().or(long_name.take()).unwrap_or_else(|| {
                    let n = field(&h[0..100]);
                    let prefix = if ustar { field(&h[345..500]) } else { &[][..] };
                    if prefix.is_empty() {
                        n.to_vec()
                    } else {
                        [prefix, b"/", n].concat()
                    }
                });
                let link = long_link
                    .take()
                    .unwrap_or_else(|| field(&h[157..257]).to_vec());
                out.push((name, kind, link, data));
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: &str = "org.example.notes";

    fn check(m: &[(&str, u8, &str, &[u8])]) -> Result<Checked, String> {
        check_app_tar(&mut build(m).as_slice(), P)
    }

    #[test]
    fn an_app_folder_passes_and_is_hashed() {
        let t = build(&[
            (P, b'5', "", b""),
            ("org.example.notes/files/p.xml", b'0', "", b"<map/>"),
            ("org.example.notes/lib", b'2', "/data/app/x/lib/arm64", b""),
            (&format!("{P}/{}", "n".repeat(150)), b'0', "", b"long"),
        ]);
        let c = check_app_tar(&mut t.as_slice(), P).unwrap();
        assert_eq!(c.members, 4);
        assert_eq!(c.bytes, t.len() as u64);
        assert_eq!(
            c.sha256.as_slice(),
            ring::digest::digest(&ring::digest::SHA256, &t).as_ref()
        );
        let m = members(&t).unwrap();
        assert_eq!(m.len(), 4);
        assert_eq!(m[3].0.len(), P.len() + 151);
    }

    #[test]
    fn members_outside_the_app_are_refused() {
        for bad in [
            "com.android.settings/files/evil",
            "/data/adb/service.d/x.sh",
            "org.example.notes/../com.android.settings/x",
            "org.example.notesX/a",
            "./../x",
        ] {
            let e = check(&[(P, b'5', "", b""), (bad, b'0', "", b"EVIL")]).unwrap_err();
            assert!(
                e.contains("outside") || e.contains("absolute") || e.contains(".."),
                "{bad}: {e}"
            );
        }
    }

    #[test]
    fn writing_through_a_link_is_refused() {
        let e = check(&[
            ("org.example.notes/x", b'2', "/data/adb/service.d", b""),
            ("org.example.notes/x/run.sh", b'0', "", b"#!/bin/sh"),
        ])
        .unwrap_err();
        assert!(e.contains("through a link"), "{e}");
        let e = check(&[
            ("org.example.notes/x", b'2', "/data/adb", b""),
            ("org.example.notes/x", b'0', "", b"over"),
        ])
        .unwrap_err();
        assert!(e.contains("replaces a link"), "{e}");
        let e = check(&[("org.example.notes/h", b'1', "/data/adb/magisk.db", b"")]).unwrap_err();
        assert!(e.contains("hard link"), "{e}");
        // (confirmation review M2: every hard link, also one inside the app)
        let e = check(&[
            ("org.example.notes/a", b'0', "", b"x"),
            ("org.example.notes/h", b'1', "org.example.notes/a", b""),
        ])
        .unwrap_err();
        assert!(e.contains("hard link"), "{e}");
        let e = check(&[("org.example.notes", b'2', "/data/adb", b"")]).unwrap_err();
        assert!(e.contains("is a link"), "{e}");
        let e = check(&[("org.example.notes/h", b'1', "com.android.settings/x", b"")]).unwrap_err();
        assert!(e.contains("hard link"), "{e}");
        let e = check(&[("org.example.notes/dev", b'3', "", b"")]).unwrap_err();
        assert!(e.contains("device"), "{e}");
    }

    #[test]
    fn broken_archives_are_refused_without_panic() {
        assert!(check_app_tar(&mut &b"FAKETAR1\norg.example.notes/a\t1\nx"[..], P).is_err());
        assert!(check_app_tar(&mut &b""[..], P).is_err());
        let t = build(&[("org.example.notes/a", b'0', "", &[7u8; 2000])]);
        for cut in [1, 511, 512, 700, 1024, t.len() - 1024] {
            assert!(check_app_tar(&mut &t[..cut], P).is_err(), "{cut}");
        }
        // every single-byte change of the headers: an error or a pass,
        // never a panic
        let mut seed = 0x9e37_79b9_u32;
        for _ in 0..3000 {
            let mut m = t.clone();
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let at = (seed as usize) % m.len();
            m[at] = (seed >> 8) as u8;
            let _ = check_app_tar(&mut m.as_slice(), P);
            let _ = members(&m);
        }
    }
}
