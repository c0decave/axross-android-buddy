//! The program's icon in every package (review 0.2.0 UI L9): the desktop
//! entry's PNG (Linux), the bundle's `.icns` (macOS), the program's `.ico`
//! (Windows, linked in by build.rs). Each file in packaging/ is the window
//! icon's drawing (theme::app_icon_sized) at its sizes; with
//! BUDDY_WRITE_ICONS=1 this test writes them anew.

#[path = "../packaging/windows/res.rs"]
mod res;

use std::path::Path;

fn png(n: u32) -> Vec<u8> {
    let rgba = axross_android_buddy::theme::app_icon_sized(n);
    let mut out = Vec::new();
    image::ImageEncoder::write_image(
        image::codecs::png::PngEncoder::new(&mut out),
        &rgba,
        n,
        n,
        image::ExtendedColorType::Rgba8,
    )
    .unwrap();
    out
}

/// An `.ico` of PNG images (Windows Vista and later read them).
fn ico(sizes: &[u32]) -> Vec<u8> {
    let images: Vec<(u32, Vec<u8>)> = sizes.iter().map(|n| (*n, png(*n))).collect();
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&(images.len() as u16).to_le_bytes());
    let mut at = 6 + 16 * images.len();
    for (n, data) in &images {
        // (256 is written as 0)
        let side = if *n >= 256 { 0 } else { *n as u8 };
        out.extend_from_slice(&[side, side, 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(at as u32).to_le_bytes());
        at += data.len();
    }
    for (_, data) in &images {
        out.extend_from_slice(data);
    }
    out
}

/// An `.icns` of PNG images (macOS 10.7 and later).
fn icns() -> Vec<u8> {
    let parts: Vec<(&[u8; 4], Vec<u8>)> = [
        (b"icp4", 16),
        (b"icp5", 32),
        (b"icp6", 64),
        (b"ic07", 128),
        (b"ic08", 256),
        (b"ic09", 512),
        (b"ic10", 1024),
    ]
    .into_iter()
    .map(|(k, n)| (k, png(n)))
    .collect();
    let total: usize = 8 + parts.iter().map(|(_, d)| 8 + d.len()).sum::<usize>();
    let mut out = Vec::new();
    out.extend_from_slice(b"icns");
    out.extend_from_slice(&(total as u32).to_be_bytes());
    for (k, d) in &parts {
        out.extend_from_slice(*k);
        out.extend_from_slice(&((8 + d.len()) as u32).to_be_bytes());
        out.extend_from_slice(d);
    }
    out
}

#[test]
fn every_package_has_the_programs_icon() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let files: [(&str, Vec<u8>); 3] = [
        ("packaging/axross-android-buddy.png", png(256)),
        (
            "packaging/windows/axross-android-buddy.ico",
            ico(&[16, 24, 32, 48, 64, 256]),
        ),
        ("packaging/macos/axross-android-buddy.icns", icns()),
    ];
    let write = std::env::var_os("BUDDY_WRITE_ICONS").is_some();
    for (path, want) in &files {
        let p = root.join(path);
        if write {
            std::fs::write(&p, want).unwrap();
        }
        let have = std::fs::read(&p).unwrap_or_else(|e| panic!("{path}: {e}"));
        assert!(
            have == *want,
            "{path} is not the window icon's drawing: BUDDY_WRITE_ICONS=1 cargo test --test app_icons"
        );
    }
    // the packages name them
    let desktop =
        std::fs::read_to_string(root.join("packaging/axross-android-buddy.desktop")).unwrap();
    assert!(desktop.lines().any(|l| l == "Icon=axross-android-buddy"));
    let plist = std::fs::read_to_string(root.join("packaging/macos/Info.plist")).unwrap();
    assert!(plist.contains("<key>CFBundleIconFile</key>"));
    assert!(plist.contains("<string>axross-android-buddy.icns</string>"));
    let mac = std::fs::read_to_string(root.join("scripts/build_macos_app.sh")).unwrap();
    assert!(mac.contains("axross-android-buddy.icns"));
    let pack = std::fs::read_to_string(root.join("scripts/pack_release.sh")).unwrap();
    assert!(pack.contains("packaging/axross-android-buddy.png"));
}

/// The Windows resources build.rs links in: an empty first resource, an
/// icon resource per image (its bytes the .ico's), group 1 listing them.
#[test]
fn the_windows_resources_hold_the_icon() {
    let ico = ico(&[16, 32, 256]);
    let res = res::ico_to_res(&ico).unwrap();
    let u32_at = |b: &[u8], i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
    let u16_at = |b: &[u8], i: usize| u16::from_le_bytes(b[i..i + 2].try_into().unwrap());
    let mut at = 0;
    let mut seen = Vec::new();
    while at < res.len() {
        let size = u32_at(&res, at) as usize;
        let head = u32_at(&res, at + 4) as usize;
        assert_eq!(head, 32);
        let (ty, name) = (u16_at(&res, at + 10), u16_at(&res, at + 14));
        let data = &res[at + head..at + head + size];
        seen.push((ty, name, data.to_vec()));
        at = (at + head + size).div_ceil(4) * 4;
    }
    assert_eq!(at, res.len());
    assert_eq!((seen[0].0, seen[0].1, seen[0].2.len()), (0, 0, 0));
    for (k, n) in [16u32, 32, 256].iter().enumerate() {
        let (ty, name, data) = &seen[k + 1];
        assert_eq!((*ty, *name as usize), (3, k + 1));
        assert_eq!(*data, png(*n));
    }
    let (ty, name, group) = &seen[4];
    assert_eq!((*ty, *name), (14, 1));
    assert_eq!(group.len(), 6 + 14 * 3);
    assert_eq!(u16_at(group, 4), 3);
    for k in 0..3 {
        let e = 6 + 14 * k;
        assert_eq!(u16_at(group, e + 12) as usize, k + 1, "the image's id");
        assert_eq!(u32_at(group, e + 8) as usize, seen[k + 1].2.len());
    }
    assert!(res::ico_to_res(b"not an icon").is_err());
}
