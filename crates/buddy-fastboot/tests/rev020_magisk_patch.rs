//! Review 0.2.0 security H1: the Magisk wizard flashes a patched image only
//! when it is the stock image with nothing but its ramdisk changed. These
//! build v2, v3 and v4 boot images as the Android headers lay them out.

use buddy_fastboot::image::magisk_patch_matches;

fn put32(v: &mut [u8], at: usize, x: u32) {
    v[at..at + 4].copy_from_slice(&x.to_le_bytes());
}

fn pad(v: &mut Vec<u8>, page: usize) {
    let n = v.len().div_ceil(page) * page;
    v.resize(n, 0);
}

struct Parts<'a> {
    kernel: &'a [u8],
    ramdisk: &'a [u8],
    second: &'a [u8],
    dtbo: &'a [u8],
    dtb: &'a [u8],
    os_version: u32,
    cmdline: &'a str,
    id: u8,
}

const STOCK: Parts = Parts {
    kernel: b"KERNEL-gki-6.1.99",
    ramdisk: b"070701 stock ramdisk: init, fstab",
    second: b"",
    dtbo: b"DTBO",
    dtb: b"DTB-board",
    os_version: (15 << 25) | (25 << 4) | 1,
    cmdline: "console=null",
    id: 1,
};

/// A v0-2 image (page size 2048).
fn v2(p: &Parts, version: u32) -> Vec<u8> {
    let page = 2048usize;
    let mut v = vec![0u8; page];
    v[..8].copy_from_slice(b"ANDROID!");
    put32(&mut v, 8, p.kernel.len() as u32);
    put32(&mut v, 16, p.ramdisk.len() as u32);
    put32(&mut v, 24, p.second.len() as u32);
    put32(&mut v, 36, page as u32);
    put32(&mut v, 40, version);
    put32(&mut v, 44, p.os_version);
    v[64..64 + p.cmdline.len()].copy_from_slice(p.cmdline.as_bytes());
    // the id (a hash Magisk recomputes): never compared
    v[576..608].fill(p.id);
    if version >= 1 {
        put32(&mut v, 1632, p.dtbo.len() as u32);
    }
    if version >= 2 {
        put32(&mut v, 1648, p.dtb.len() as u32);
    }
    let mut sections = vec![p.kernel, p.ramdisk, p.second];
    if version >= 1 {
        sections.push(p.dtbo);
    }
    if version >= 2 {
        sections.push(p.dtb);
    }
    for s in sections {
        v.extend_from_slice(s);
        pad(&mut v, page);
    }
    v
}

/// A v3 or v4 image (page size 4096); `footer` is appended (the AVB
/// footer, never compared).
fn v34(p: &Parts, version: u32, footer: &[u8]) -> Vec<u8> {
    let mut v = vec![0u8; 4096];
    v[..8].copy_from_slice(b"ANDROID!");
    put32(&mut v, 8, p.kernel.len() as u32);
    put32(&mut v, 12, p.ramdisk.len() as u32);
    put32(&mut v, 16, p.os_version);
    put32(&mut v, 20, if version == 4 { 1584 } else { 1580 });
    put32(&mut v, 40, version);
    v[44..44 + p.cmdline.len()].copy_from_slice(p.cmdline.as_bytes());
    for s in [p.kernel, p.ramdisk] {
        v.extend_from_slice(s);
        pad(&mut v, 4096);
    }
    v.extend_from_slice(footer);
    v
}

const MAGISK_RAMDISK: &[u8] = b"070701 magiskinit .backup/.magisk overlay.d init fstab";

fn patched<'a>(p: &Parts<'a>) -> Parts<'a> {
    Parts {
        ramdisk: MAGISK_RAMDISK,
        id: 9,
        ..*p
    }
}

#[test]
fn a_magisk_patch_of_a_v2_boot_image_matches() {
    let stock = v2(&STOCK, 2);
    assert_eq!(
        magisk_patch_matches(&stock, &v2(&patched(&STOCK), 2)),
        Ok(())
    );
    // (v0 and v1 too)
    for ver in [0, 1] {
        let s = v2(&STOCK, ver);
        assert_eq!(
            magisk_patch_matches(&s, &v2(&patched(&STOCK), ver)),
            Ok(()),
            "v{ver}"
        );
    }
}

#[test]
fn a_magisk_patch_of_a_v4_init_boot_without_kernel_matches() {
    let init_boot = Parts {
        kernel: b"",
        ..STOCK
    };
    let stock = v34(&init_boot, 4, b"AVBf stock footer");
    let p = v34(&patched(&init_boot), 4, b"AVBf another footer, longer");
    assert_eq!(magisk_patch_matches(&stock, &p), Ok(()));
    // v3 boot with a kernel
    assert_eq!(
        magisk_patch_matches(&v34(&STOCK, 3, b""), &v34(&patched(&STOCK), 3, b"")),
        Ok(())
    );
}

#[test]
fn a_planted_image_is_refused_with_its_reason() {
    let stock = v34(&STOCK, 4, b"");
    let cases: Vec<(Vec<u8>, &str)> = vec![
        // another kernel (an attacker's own boot image)
        (
            v34(
                &Parts {
                    kernel: b"KERNEL-evil",
                    ..patched(&STOCK)
                },
                4,
                b"",
            ),
            "the kernel",
        ),
        // another build's image (stale patch: another security patch level)
        (
            v34(
                &Parts {
                    os_version: (15 << 25) | (24 << 4) | 12,
                    ..patched(&STOCK)
                },
                4,
                b"",
            ),
            "OS version",
        ),
        (
            v34(
                &Parts {
                    cmdline: "console=ttyS0 init=/evil",
                    ..patched(&STOCK)
                },
                4,
                b"",
            ),
            "command line",
        ),
        // another header version
        (v34(&patched(&STOCK), 3, b""), "header version"),
        // not patched at all
        (v34(&STOCK, 4, b""), "ramdisk is the stock one"),
        // no ramdisk
        (
            v34(
                &Parts {
                    ramdisk: b"",
                    ..STOCK
                },
                4,
                b"",
            ),
            "no ramdisk",
        ),
        // not a boot image
        (b"PK\x03\x04 a zip".to_vec(), "not a boot image"),
    ];
    for (img, why) in cases {
        let err = magisk_patch_matches(&stock, &img).unwrap_err();
        assert!(err.contains(why), "{why}: {err}");
        assert!(
            err.contains("nothing is flashed") || err.contains("not a boot image"),
            "{err}"
        );
    }
    // v2: the DTB, recovery DTBO, second stage and page size are compared
    let s2 = v2(&STOCK, 2);
    for (img, why) in [
        (
            v2(
                &Parts {
                    dtb: b"DTB-other",
                    ..patched(&STOCK)
                },
                2,
            ),
            "DTB",
        ),
        (
            v2(
                &Parts {
                    dtbo: b"DTBO2",
                    ..patched(&STOCK)
                },
                2,
            ),
            "recovery DTBO",
        ),
        (
            v2(
                &Parts {
                    second: b"2nd",
                    ..patched(&STOCK)
                },
                2,
            ),
            "second stage",
        ),
    ] {
        let err = magisk_patch_matches(&s2, &img).unwrap_err();
        assert!(err.contains(why), "{why}: {err}");
    }
    let mut big_page = v2(&patched(&STOCK), 2);
    put32(&mut big_page, 36, 4096);
    assert!(magisk_patch_matches(&s2, &big_page).is_err());
    // the extra command line of v0-2
    let mut extra = v2(&patched(&STOCK), 2);
    extra[608..616].copy_from_slice(b"init=/x ");
    assert!(
        magisk_patch_matches(&s2, &extra)
            .unwrap_err()
            .contains("command line")
    );
}

#[test]
fn a_broken_stock_image_is_said() {
    let err = magisk_patch_matches(b"nonsense", &v34(&STOCK, 4, b"")).unwrap_err();
    assert!(err.contains("stock image is not usable"), "{err}");
}

/// Hostile input never panics: every prefix and many mutated headers.
#[test]
fn hostile_images_never_panic() {
    let stock = v2(&STOCK, 2);
    let good = v2(&patched(&STOCK), 2);
    let stock4 = v34(&STOCK, 4, b"");
    let good4 = v34(&patched(&STOCK), 4, b"");
    for n in 0..good.len().min(9000) {
        let _ = magisk_patch_matches(&stock, &good[..n]);
        let _ = magisk_patch_matches(&good[..n], &stock);
    }
    for n in 0..good4.len().min(13000) {
        let _ = magisk_patch_matches(&stock4, &good4[..n]);
    }
    // header words set to extremes
    let mut seed: u64 = 0x2545_F491_4F6C_DD1D;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for i in 0..4000 {
        let mut m = if i % 2 == 0 {
            good.clone()
        } else {
            good4.clone()
        };
        for _ in 0..1 + next() % 4 {
            let at = (next() % 1660) as usize & !3;
            let val = match next() % 5 {
                0 => u32::MAX,
                1 => u32::MAX - 1,
                2 => 0,
                3 => 1 << (next() % 32),
                _ => next() as u32,
            };
            put32(&mut m, at, val);
        }
        let s = if i % 2 == 0 { &stock } else { &stock4 };
        let _ = magisk_patch_matches(s, &m);
        let _ = magisk_patch_matches(&m, s);
    }
}

/// (confirmation review L2) a legacy system-as-root phone: Magisk
/// hex-patches the kernel's `skip_initramfs` to `want_initramfs`; that and
/// only that is taken. A compressed kernel that differs is refused with
/// why.
#[test]
fn a_legacy_sar_kernel_hexpatch_is_taken_and_nothing_else() {
    let kernel = b"ARM64 Image ... skip_initramfs\0 ... rest of the kernel";
    let hexed = b"ARM64 Image ... want_initramfs\0 ... rest of the kernel";
    let stock = Parts { kernel, ..STOCK };
    let good = Parts {
        kernel: hexed,
        ..patched(&stock)
    };
    assert_eq!(magisk_patch_matches(&v2(&stock, 1), &v2(&good, 1)), Ok(()));
    // (another change beside the hex-patch)
    let evil = Parts {
        kernel: b"ARM64 Image ... want_initramfs\0 ... rest of the kErnel",
        ..patched(&stock)
    };
    let e = magisk_patch_matches(&v2(&stock, 1), &v2(&evil, 1)).unwrap_err();
    assert!(e.contains("kernel"), "{e}");
    // (a compressed kernel that differs: said, not flashed)
    let gz_stock = Parts {
        kernel: b"\x1f\x8b\x08\x00stock",
        ..STOCK
    };
    let gz_patched = Parts {
        kernel: b"\x1f\x8b\x08\x00other",
        ..patched(&gz_stock)
    };
    let e = magisk_patch_matches(&v2(&gz_stock, 1), &v2(&gz_patched, 1)).unwrap_err();
    assert!(e.contains("compressed"), "{e}");
}
