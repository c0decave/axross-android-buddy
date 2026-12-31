//! Review 0.2.0 security L3: a hostile factory ZIP's declared sizes. The
//! reader bounds output by the entry's declared size, which the archive
//! itself sets; a deflate bomb declaring gigabytes is refused before a
//! byte is inflated - into memory (boot-type images) and onto disk.

use std::sync::atomic::AtomicBool;

use buddy_fake::zipw::{self, File};
use buddy_fastboot::factory::{self, ImageZip};
use buddy_fastboot::zip::{self, Window, Zip};

/// Sets every declared uncompressed size of `name` (local header and
/// central directory) to `size`.
fn declare(bytes: &mut [u8], name: &str, size: u32) {
    let n = name.as_bytes();
    let mut i = 0;
    while i + 46 <= bytes.len() {
        let sig = u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
        if sig == 0x0403_4b50 {
            let nl = u16::from_le_bytes([bytes[i + 26], bytes[i + 27]]) as usize;
            if bytes.get(i + 30..i + 30 + nl) == Some(n) {
                bytes[i + 22..i + 26].copy_from_slice(&size.to_le_bytes());
            }
        } else if sig == 0x0201_4b50 {
            let nl = u16::from_le_bytes([bytes[i + 28], bytes[i + 29]]) as usize;
            if bytes.get(i + 46..i + 46 + nl) == Some(n) {
                bytes[i + 24..i + 28].copy_from_slice(&size.to_le_bytes());
            }
        }
        i += 1;
    }
}

fn dir(tag: &str) -> std::path::PathBuf {
    let d = buddy_fake::scratch::shared(format!("buddy-ziplim-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn a_boot_image_declaring_gigabytes_is_not_read_into_memory() {
    let d = dir("mem");
    let zeros = vec![0u8; 64 * 1024];
    let mut bytes = zipw::zip(&[File {
        name: "boot.img",
        data: &zeros,
        deflate: true,
    }]);
    declare(&mut bytes, "boot.img", 0xF000_0000);
    let p = d.join("image.zip");
    std::fs::write(&p, &bytes).unwrap();
    let f = std::fs::File::open(&p).unwrap();
    let len = bytes.len() as u64;
    let mut iz = ImageZip::InPlace(Zip::new(Window::new(f, 0, len)).unwrap());
    let mut out = Vec::new();
    let err = iz
        .extract_named("boot.img", &mut out, &AtomicBool::new(false))
        .unwrap_err()
        .to_string();
    assert!(err.contains("larger than"), "{err}");
    assert!(out.is_empty(), "nothing inflated before the refusal");
    // (a caller's own limit is taken)
    let err = iz
        .extract_named_limited("boot.img", &mut Vec::new(), 1024, &AtomicBool::new(false))
        .unwrap_err()
        .to_string();
    assert!(err.contains("larger than 1024"), "{err}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn an_image_archive_declaring_more_than_its_zip_can_hold_is_not_extracted() {
    let d = dir("disk");
    let inner = vec![0u8; 256 * 1024];
    let mut bytes = zipw::zip(&[File {
        name: "oriole-x/image-oriole-x.zip",
        data: &inner,
        deflate: true,
    }]);
    declare(&mut bytes, "oriole-x/image-oriole-x.zip", 0xF000_0000);
    let p = d.join("oriole-x-factory.zip");
    std::fs::write(&p, &bytes).unwrap();
    let z = Zip::open(&p).unwrap();
    assert!(z.disk_limit() < 0xF000_0000);
    assert_eq!(
        z.disk_limit(),
        (z.len * zip::MAX_RATIO).max(zip::MIN_ON_DISK)
    );
    let e = z.find("oriole-x/image-oriole-x.zip").unwrap().clone();
    let work = d.join("work");
    std::fs::create_dir_all(&work).unwrap();
    let err = match factory::image_zip(&p, &e, &work, &AtomicBool::new(false), &mut |_| {}) {
        Ok(_) => panic!("a bomb was extracted"),
        Err(e) => e.to_string(),
    };
    assert!(err.contains("more than its archive can hold"), "{err}");
    assert!(
        !work.join("image-oriole-x.zip").exists(),
        "no file was started"
    );
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn the_disk_limit_is_capped_and_room_is_checked() {
    assert_eq!(zip::MAX_ON_DISK, 16 << 30);
    let d = dir("room");
    #[cfg(unix)]
    {
        let free = zip::free_space(&d).expect("statvfs answers on unix");
        assert!(free > 0);
        let err = zip::check_room(&d, u64::MAX / 2).unwrap_err().to_string();
        assert!(err.contains("not enough free disk space"), "{err}");
    }
    zip::check_room(&d, 1).unwrap_or_else(|e| {
        // (only a nearly full test disk refuses this)
        assert!(e.to_string().contains("free disk space"));
    });
    let _ = std::fs::remove_dir_all(&d);
}
