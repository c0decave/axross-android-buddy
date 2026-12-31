//! Cisco's own OpenH264 binary, where one is at hand: with
//! `BUDDY_OPENH264_BZ2` naming Cisco's `.bz2` for this platform (as
//! downloaded from ciscobinary.openh264.org), the program's own path is
//! taken - unpacked by its bzip2 decoder and checked against both pins,
//! kept 0600 in a 0700 folder, loaded (pin and version checked again) - and
//! the library decodes buddy-fake's H.264 test stream (key frames and P
//! frames) into the pictures that were encoded. Without the variable the
//! test says so and passes: CI has no Cisco binary, and the program never
//! ships one.

use buddy_fake::BenchScreen;
use buddy_fake::h264::TestStream;
use buddy_media::FrameDecoder;
use buddy_media::openh264::{self, Library};

fn index(p: &buddy_media::Pic) -> Option<usize> {
    BenchScreen::read_index(p.width, p.height, |x, y| {
        p.px[(y * p.width + x) as usize].0[0]
    })
}

#[test]
fn cisco_s_openh264_decodes_the_test_stream() {
    let Some(bz2) = std::env::var_os("BUDDY_OPENH264_BZ2") else {
        eprintln!("BUDDY_OPENH264_BZ2 not set: Cisco's OpenH264 not tried");
        return;
    };
    let platform = openh264::platform().expect("OpenH264 pinned for this platform");
    let bz2 = std::fs::read(bz2).expect("the .bz2");
    // (our bzip2 decoder, the .bz2's pin and the library's)
    let lib = openh264::unpack(platform, &bz2).expect("unpacked and pinned");
    let dir = buddy_fake::scratch::shared(format!("buddy-openh264-real-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let path = dir.join(openh264::lib_name(platform));
    std::fs::write(&path, &lib).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    axross_android_buddy::openh264_get::private_enough(&path).expect("a private file");
    let l = Library::load(&path).expect("Cisco's library loads (pin and version)");
    let mut d = l.decoder().expect("a decoder");
    // a bench screen's numbered pictures, 272x608 (whole macroblocks)
    let bench = BenchScreen::new(272, 608, 4);
    let pics: Vec<_> = (0..4).map(|i| bench.picture(i, 272, 608)).collect();
    let s = TestStream::new(&pics);
    assert!(d.decode(&s.config, true, true).unwrap().is_none());
    let first = d
        .decode(&s.keys[0], true, true)
        .expect("the key frame decodes")
        .expect("a picture");
    assert_eq!((first.width, first.height), (272, 608));
    assert_eq!(index(&first), Some(0));
    // the P frames after it (each from the one before: the stream's own
    // order is key 3, then deltas 0..3 from it)
    let _ = d.decode(&s.keys[3], true, true).unwrap();
    for (i, delta) in s.deltas.iter().enumerate() {
        let p = d
            .decode(delta, false, true)
            .unwrap_or_else(|e| panic!("P frame {i}: {e}"))
            .unwrap_or_else(|| panic!("P frame {i}: no picture"));
        assert_eq!(index(&p), Some(i), "P frame {i}");
    }
    drop(d);
    let _ = std::fs::remove_dir_all(&dir);
}
