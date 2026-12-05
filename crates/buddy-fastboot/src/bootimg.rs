//! Android boot images (`ANDROID!`, header versions 0-4) read far enough to
//! tell whether one image is a Magisk patch of another (review 0.2.0
//! security H1): Magisk's `boot_patch.sh` rewrites only the ramdisk of a
//! boot or init_boot image - the kernel is kept byte for byte when it needs
//! no patch ("keep raw kernel to avoid bootloops"), and the header's
//! version, page size, OS version and command line are copied. A file that
//! differs anywhere else is not the stock image patched, whoever made it.
//!
//! Every offset and size comes from the file, so every sum is checked and
//! nothing here can panic on a hostile image.

/// The largest header version known (Android 12+ GKI: 4).
const MAX_VERSION: u32 = 4;
/// v3 and v4 have a fixed page size.
const V3_PAGE: u64 = 4096;

/// The parts of a boot image the comparison looks at.
#[derive(Debug)]
struct BootImage<'a> {
    version: u32,
    /// v0-v2: the header's page size; v3/v4: 4096.
    page: u64,
    os_version: u32,
    /// The command line (v0-2: cmdline[512]; v3/v4: cmdline[1536]).
    cmdline: &'a [u8],
    /// v0-2: extra_cmdline[1024] (none for v3/v4).
    extra_cmdline: &'a [u8],
    kernel: &'a [u8],
    ramdisk: &'a [u8],
    second: &'a [u8],
    recovery_dtbo: &'a [u8],
    dtb: &'a [u8],
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    let s = b.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes(s.try_into().ok()?))
}

fn pages(size: u64, page: u64) -> Option<u64> {
    size.checked_add(page - 1)?
        .checked_div(page)?
        .checked_mul(page)
}

/// The section of `size` bytes at `*at`; `*at` moves past its pages.
fn section<'a>(b: &'a [u8], at: &mut u64, size: u32, page: u64) -> Result<&'a [u8], String> {
    let size = u64::from(size);
    let start = *at;
    let end = start
        .checked_add(size)
        .filter(|&e| e <= b.len() as u64)
        .ok_or("a section runs past the end of the file (cut short or not a boot image)")?;
    *at = start
        .checked_add(pages(size, page).ok_or("a section size overflows")?)
        .ok_or("a section size overflows")?;
    let (s, e) = (
        usize::try_from(start).map_err(|_| "too large")?,
        usize::try_from(end).map_err(|_| "too large")?,
    );
    Ok(&b[s..e])
}

fn parse(b: &[u8]) -> Result<BootImage<'_>, String> {
    if !b.starts_with(b"ANDROID!") {
        return Err("no boot image header (ANDROID!)".into());
    }
    let h = |at| u32_at(b, at).ok_or_else(|| "the header is cut short".to_owned());
    let version = h(40)?;
    if version > MAX_VERSION {
        return Err(format!("an unknown boot image header version {version}"));
    }
    if version >= 3 {
        let kernel_size = h(8)?;
        let ramdisk_size = h(12)?;
        let os_version = h(16)?;
        let cmdline = b.get(44..44 + 1536).ok_or("the header is cut short")?;
        let mut at = V3_PAGE;
        let kernel = section(b, &mut at, kernel_size, V3_PAGE)?;
        let ramdisk = section(b, &mut at, ramdisk_size, V3_PAGE)?;
        return Ok(BootImage {
            version,
            page: V3_PAGE,
            os_version,
            cmdline,
            extra_cmdline: &[],
            kernel,
            ramdisk,
            second: &[],
            recovery_dtbo: &[],
            dtb: &[],
        });
    }
    let kernel_size = h(8)?;
    let ramdisk_size = h(16)?;
    let second_size = h(24)?;
    let page = u64::from(h(36)?);
    if !(2048..=65536).contains(&page) || !page.is_power_of_two() {
        return Err(format!("an unusable page size {page}"));
    }
    let os_version = h(44)?;
    // cmdline[512] at 64, extra_cmdline[1024] at 608 (id[32] between)
    let cmdline_a = b.get(64..576).ok_or("the header is cut short")?;
    let cmdline_b = b.get(608..1632).ok_or("the header is cut short")?;
    let mut at = page;
    let kernel = section(b, &mut at, kernel_size, page)?;
    let ramdisk = section(b, &mut at, ramdisk_size, page)?;
    let second = section(b, &mut at, second_size, page)?;
    let mut recovery_dtbo: &[u8] = &[];
    let mut dtb: &[u8] = &[];
    if version >= 1 {
        recovery_dtbo = section(b, &mut at, h(1632)?, page)?;
    }
    if version >= 2 {
        dtb = section(b, &mut at, h(1648)?, page)?;
    }
    Ok(BootImage {
        version,
        page,
        os_version,
        cmdline: cmdline_a,
        extra_cmdline: cmdline_b,
        kernel,
        ramdisk,
        second,
        recovery_dtbo,
        dtb,
    })
}

/// How a patched kernel differs from the stock one.
#[derive(Debug, PartialEq, Eq)]
enum KernelDiff {
    /// Only Magisk's documented hex-patch of a legacy system-as-root
    /// kernel: `skip_initramfs` → `want_initramfs` (boot_patch.sh), on an
    /// uncompressed kernel of the same length.
    MagiskHexpatch,
    /// One of the two is compressed (gzip, LZ4): not comparable here.
    Compressed,
    Other,
}

/// The kernel hex-patches Magisk's `boot_patch.sh` makes for a phone with
/// fastboot (Samsung's RKP/defex/PROCA patches are for phones without).
const MAGISK_KERNEL_PATCHES: &[(&[u8], &[u8])] = &[(b"skip_initramfs\0", b"want_initramfs\0")];

fn compressed(k: &[u8]) -> bool {
    k.starts_with(&[0x1f, 0x8b])
        || k.starts_with(&[0x02, 0x21, 0x4c, 0x18])
        || k.starts_with(&[0x04, 0x22, 0x4d, 0x18])
}

fn kernel_patch(stock: &[u8], patched: &[u8]) -> KernelDiff {
    if compressed(stock) || compressed(patched) {
        return KernelDiff::Compressed;
    }
    if stock.len() != patched.len() {
        return KernelDiff::Other;
    }
    let mut want = stock.to_vec();
    let mut changed = false;
    for (from, to) in MAGISK_KERNEL_PATCHES {
        let mut at = 0;
        while let Some(i) = want[at..].windows(from.len()).position(|w| w == *from) {
            let i = at + i;
            want[i..i + to.len()].copy_from_slice(to);
            changed = true;
            at = i + to.len();
        }
    }
    if changed && want == patched {
        KernelDiff::MagiskHexpatch
    } else {
        KernelDiff::Other
    }
}

/// Whether `patched` is `stock` with only its ramdisk changed, as Magisk
/// patches it: both Android boot images of the same header version (and
/// page size), the same kernel bytes (none for an init_boot; on a legacy
/// system-as-root phone Magisk's `skip_initramfs` → `want_initramfs`
/// hex-patch of an uncompressed kernel is taken), OS version
/// and patch level, command line, second stage, recovery DTBO and DTB - and
/// a ramdisk that is not empty and not the stock one. The v0-2 `id` (a
/// hash over the sections) and anything after the last section (the AVB
/// footer) are not compared. Err says why it is not, for the user.
pub fn magisk_patch_matches(stock: &[u8], patched: &[u8]) -> Result<(), String> {
    let s = parse(stock).map_err(|e| format!("the stock image is not usable: {e}"))?;
    let p = parse(patched).map_err(|e| format!("the patched image is not a boot image: {e}"))?;
    let not = |what: &str| {
        Err(format!(
            "{what} differs from the stock image: not a Magisk patch of it (Magisk changes only the ramdisk) - nothing is flashed"
        ))
    };
    if s.version != p.version {
        return Err(format!(
            "the header version differs from the stock image ({} against {}): not a Magisk patch of it - nothing is flashed",
            p.version, s.version
        ));
    }
    if s.page != p.page {
        return not("the page size");
    }
    if s.kernel != p.kernel {
        match kernel_patch(s.kernel, p.kernel) {
            KernelDiff::MagiskHexpatch => {}
            KernelDiff::Compressed => {
                return Err("the kernel differs from the stock image, and it is compressed: on a legacy system-as-root phone (Android 9 launch, e.g. a Pixel 3/3a) Magisk patches the kernel (skip_initramfs), which this program can't check in a compressed kernel - nothing is flashed; flash it by hand with fastboot after checking it".into());
            }
            KernelDiff::Other => return not("the kernel"),
        }
    }
    if s.os_version != p.os_version {
        return not("the OS version or security patch level");
    }
    if s.cmdline != p.cmdline || s.extra_cmdline != p.extra_cmdline {
        return not("the kernel command line");
    }
    if s.second != p.second {
        return not("the second stage");
    }
    if s.recovery_dtbo != p.recovery_dtbo {
        return not("the recovery DTBO");
    }
    if s.dtb != p.dtb {
        return not("the DTB");
    }
    if p.ramdisk.is_empty() {
        return Err(
            "the patched image has no ramdisk: not a Magisk patch - nothing is flashed".into(),
        );
    }
    if s.ramdisk == p.ramdisk {
        return Err(
            "the patched image's ramdisk is the stock one: Magisk did not patch it - nothing is flashed".into(),
        );
    }
    Ok(())
}
