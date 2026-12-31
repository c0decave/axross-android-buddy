//! Images before they are written: a regular file of at least 512 bytes,
//! not a ZIP (an OTA package is not an image), a sparse image's header
//! valid and never for a boot-type partition, not larger than the
//! partition (a sparse image by its expanded size; an unknown size is a
//! warning), every allow-listed partition's magic (boot, vendor boot, DT
//! table, vbmeta, a file system) as warnings - and a stamp (size, time,
//! inode, device) re-checked right before the run, so the file asked about
//! is the file written. A warning means the typed serial.

use std::fs;
use std::io::Read;
use std::path::Path;

use crate::{Error, Result};

/// Whether a Magisk-patched boot/init_boot image is the stock one with only
/// its ramdisk changed (see [`crate::bootimg`]).
pub use crate::bootimg::magisk_patch_matches;

pub const SPARSE_MAGIC: u32 = 0xED26_FF3A;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub size: u64,
    pub mtime_ns: i128,
    pub inode: u64,
    pub dev: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageCheck {
    pub stamp: Stamp,
    /// The size on the partition (a sparse image's expanded size).
    pub written_size: u64,
    pub sparse: bool,
    /// Things that may be wrong; the change then needs the typed serial.
    pub warnings: Vec<String>,
}

pub fn stamp(path: &Path) -> Result<Stamp> {
    let m =
        fs::symlink_metadata(path).map_err(|e| Error::Io(format!("{}: {e}", path.display())))?;
    if !m.is_file() {
        return Err(Error::Refused("the image is not a regular file".into()));
    }
    let mtime_ns = m
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as i128)
        .unwrap_or(0);
    #[cfg(unix)]
    let (inode, dev) = {
        use std::os::unix::fs::MetadataExt;
        (m.ino(), m.dev())
    };
    #[cfg(not(unix))]
    let (inode, dev) = (0, 0);
    Ok(Stamp {
        size: m.len(),
        mtime_ns,
        inode,
        dev,
    })
}

/// Partitions that hold a boot-type image (raw, with a header magic).
pub const BOOT_TYPE: &[&str] = &[
    "boot",
    "init_boot",
    "vendor_boot",
    "vendor_kernel_boot",
    "recovery",
    "dtbo",
    "vbmeta",
    "vbmeta_system",
    "vbmeta_vendor",
];

/// Partitions that hold a file system.
pub const FILE_SYSTEMS: &[&str] = &[
    "system",
    "system_ext",
    "vendor",
    "vendor_dlkm",
    "product",
    "odm",
    "odm_dlkm",
    "system_dlkm",
];

/// Whether a raw image starts as an ext4 (0xEF53 at 1080), EROFS
/// (0xE0F5E1E2 at 1024) or F2FS (0xF2F52010 at 1024) file system.
fn file_system(head: &[u8]) -> bool {
    (head.len() >= 1082 && le16(head, 1080) == 0xEF53)
        || (head.len() >= 1028
            && (le32(head, 1024) == 0xE0F5_E1E2 || le32(head, 1024) == 0xF2F5_2010))
}

fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn le16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(b[at..at + 2].try_into().unwrap())
}

/// Checks an image for `partition` (`partition_size` from `getvar
/// partition-size:<p>`, None when unknown or a logical partition).
pub fn check_image(
    path: &Path,
    partition: &str,
    partition_size: Option<u64>,
) -> Result<ImageCheck> {
    let stamp = stamp(path)?;
    if stamp.size < 512 {
        return Err(Error::Refused("the image is smaller than 512 bytes".into()));
    }
    let mut head = [0u8; 4096];
    let n = fs::File::open(path)
        .and_then(|mut f| f.read(&mut head))
        .map_err(|e| Error::Io(e.to_string()))?;
    let head = &head[..n];
    if head.starts_with(b"PK\x03\x04") {
        return Err(Error::Refused(
            "this is a ZIP (an OTA package?), not a partition image".into(),
        ));
    }
    let mut warnings = Vec::new();
    let sparse = n >= 28 && le32(head, 0) == SPARSE_MAGIC;
    let written_size = if sparse {
        let (major, file_hdr, chunk_hdr, blk, blocks) = (
            le16(head, 4),
            le16(head, 8),
            le16(head, 10),
            le32(head, 12),
            le32(head, 16),
        );
        if major != 1 || file_hdr < 28 || chunk_hdr < 12 || blk == 0 || blk % 4 != 0 {
            return Err(Error::Refused("a broken sparse image header".into()));
        }
        blk as u64 * blocks as u64
    } else {
        stamp.size
    };
    if let Some(max) = partition_size
        && written_size > max
    {
        return Err(Error::Refused(format!(
            "the image ({written_size} bytes) is larger than the partition ({max} bytes)"
        )));
    }
    let base = partition
        .strip_suffix("_a")
        .or_else(|| partition.strip_suffix("_b"))
        .unwrap_or(partition);
    // (buddy review 1, M7) a boot-type partition is never a sparse image
    if sparse && BOOT_TYPE.contains(&base) {
        return Err(Error::Refused(format!(
            "a sparse image is not a {base} image (boot-type images are raw)"
        )));
    }
    if partition_size.is_none() {
        warnings.push(format!(
            "the size of {partition} is not known: the image can't be checked against it"
        ));
    }
    if !sparse {
        let magic =
            |at: usize, m: &[u8]| head.len() >= at + m.len() && &head[at..at + m.len()] == m;
        let missing = match base {
            "boot" | "recovery" | "init_boot" if !magic(0, b"ANDROID!") => {
                Some("boot image header (ANDROID!)")
            }
            "vendor_boot" | "vendor_kernel_boot" if !magic(0, b"VNDRBOOT") => {
                Some("vendor boot header (VNDRBOOT)")
            }
            "dtbo" if !magic(0, &[0xd7, 0xb7, 0xab, 0x1e]) => Some("DT table header (dtbo)"),
            b if b.starts_with("vbmeta") && !magic(0, b"AVB0") => Some("vbmeta header (AVB0)"),
            b if FILE_SYSTEMS.contains(&b) && !file_system(head) => {
                Some("ext4, EROFS or F2FS file system")
            }
            _ => None,
        };
        if let Some(what) = missing {
            warnings.push(format!("no {what} for {partition}"));
        }
    }
    Ok(ImageCheck {
        stamp,
        written_size,
        sparse,
        warnings,
    })
}

/// The stamp again: Ok only when the file is the one checked.
pub fn same_file(path: &Path, was: &Stamp) -> Result<()> {
    if &stamp(path)? == was {
        Ok(())
    } else {
        Err(Error::Changed(
            "the image file changed since it was checked".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str, data: &[u8]) -> std::path::PathBuf {
        let p = buddy_fake::scratch::shared(format!("buddy-fb-{}-{name}", std::process::id()));
        fs::write(&p, data).unwrap();
        p
    }

    #[test]
    fn checks() {
        let boot = tmp("boot.img", &[b"ANDROID!".as_slice(), &[0u8; 1000]].concat());
        let c = check_image(&boot, "boot", Some(4096)).unwrap();
        assert!(c.warnings.is_empty());
        assert!(check_image(&boot, "boot", Some(100)).is_err());
        let not_boot = tmp("nb.img", &[7u8; 1000]);
        assert_eq!(
            check_image(&not_boot, "boot_a", Some(4096))
                .unwrap()
                .warnings
                .len(),
            1
        );
        let zip = tmp(
            "ota.zip",
            &[b"PK\x03\x04".as_slice(), &[0u8; 1000]].concat(),
        );
        assert!(check_image(&zip, "boot", None).is_err());
        let small = tmp("s.img", &[0u8; 10]);
        assert!(check_image(&small, "boot", None).is_err());
        // a sparse image: 4096-byte blocks, 1000 of them
        let mut sp = vec![0u8; 1024];
        sp[0..4].copy_from_slice(&SPARSE_MAGIC.to_le_bytes());
        sp[4..6].copy_from_slice(&1u16.to_le_bytes());
        sp[8..10].copy_from_slice(&28u16.to_le_bytes());
        sp[10..12].copy_from_slice(&12u16.to_le_bytes());
        sp[12..16].copy_from_slice(&4096u32.to_le_bytes());
        sp[16..20].copy_from_slice(&1000u32.to_le_bytes());
        let sparse = tmp("sp.img", &sp);
        let c = check_image(&sparse, "system", Some(10_000_000)).unwrap();
        assert!(c.sparse);
        assert_eq!(c.written_size, 4_096_000);
        assert!(check_image(&sparse, "system", Some(1_000_000)).is_err());
        sp[12..16].copy_from_slice(&0u32.to_le_bytes());
        let broken = tmp("br.img", &sp);
        assert!(check_image(&broken, "system", None).is_err());
        // (review 1, M7) a sparse image for a boot-type partition: refused
        sp[12..16].copy_from_slice(&4096u32.to_le_bytes());
        let sparse = tmp("sp2.img", &sp);
        for p in ["boot", "init_boot_a", "vendor_boot", "dtbo", "vbmeta"] {
            assert!(check_image(&sparse, p, Some(1 << 30)).is_err(), "{p}");
        }
        // every allow-listed partition's magic: a JPEG is a warning
        let jpeg = tmp(
            "photo.jpg",
            &[[0xffu8, 0xd8, 0xff, 0xe0].as_slice(), &[0u8; 2000]].concat(),
        );
        for p in [
            "init_boot",
            "dtbo",
            "vendor_kernel_boot",
            "system",
            "vendor_dlkm",
        ] {
            let c = check_image(&jpeg, p, Some(1 << 30)).unwrap();
            assert_eq!(c.warnings.len(), 1, "{p}: {:?}", c.warnings);
        }
        // a raw ext4 or EROFS image passes for system
        let mut ext4 = vec![0u8; 4096];
        ext4[1080..1082].copy_from_slice(&0xEF53u16.to_le_bytes());
        let ext4 = tmp("ext4.img", &ext4);
        assert!(
            check_image(&ext4, "system", Some(1 << 30))
                .unwrap()
                .warnings
                .is_empty()
        );
        let mut erofs = vec![0u8; 4096];
        erofs[1024..1028].copy_from_slice(&0xE0F5_E1E2u32.to_le_bytes());
        let erofs = tmp("erofs.img", &erofs);
        assert!(
            check_image(&erofs, "vendor", Some(1 << 30))
                .unwrap()
                .warnings
                .is_empty()
        );
        let mut dtbo = vec![0u8; 1024];
        dtbo[..4].copy_from_slice(&[0xd7, 0xb7, 0xab, 0x1e]);
        let dtbo = tmp("dtbo.img", &dtbo);
        assert!(
            check_image(&dtbo, "dtbo", Some(1 << 30))
                .unwrap()
                .warnings
                .is_empty()
        );
        // an unknown size is a warning (the typed serial then)
        let c = check_image(&boot, "boot", None).unwrap();
        assert!(
            c.warnings.iter().any(|w| w.contains("size")),
            "{:?}",
            c.warnings
        );
        // the stamp
        let st = check_image(&boot, "boot", None).unwrap().stamp;
        assert!(same_file(&boot, &st).is_ok());
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(&boot, [b"ANDROID!".as_slice(), &[1u8; 1000]].concat()).unwrap();
        assert!(same_file(&boot, &st).is_err());
        for p in [boot, not_boot, zip, small, sparse, broken] {
            let _ = fs::remove_file(p);
        }
    }
}
