//! H.264 through Cisco's OpenH264 binary (decision D2): the user's explicit
//! choice downloads Cisco's own build for this platform from
//! ciscobinary.openh264.org - so Cisco's licence of the AVC patents covers
//! it, which it does only for Cisco's binary, downloaded by the user's
//! program, never shipped with it - and this module loads it at run time
//! (dlopen through libloading). Nothing of OpenH264 is linked or bundled.
//!
//! Both the download (`.bz2`, as Cisco publishes it) and the library in it
//! are pinned by SHA-256 per platform for one version ([`VERSION`]); the
//! library's digest is checked again before every load, and its own
//! version must be the pinned one. A platform without pins has no H.264:
//! the stream stays JPEG.
//!
//! The ABI is OpenH264's C interface (codec_api.h, 2.x): `WelsCreateDecoder`
//! hands out a pointer to a vtable pointer, every method takes that
//! pointer first. Only 64-bit platforms are supported (one calling
//! convention there: Windows' `__cdecl` is the platform's C convention).

use std::ffi::{c_int, c_long, c_uchar, c_uint, c_ulonglong, c_void};
use std::path::Path;
use std::sync::Arc;

use crate::pic::{Pic, Yuv420};
use crate::{Codec, FrameDecoder};

/// The OpenH264 release used (2.7.0: its many decoder hardening fixes).
pub const VERSION: (u32, u32, u32) = (2, 7, 0);
pub const VERSION_TEXT: &str = "2.7.0";
/// Where Cisco publishes its binaries (https; the download's only host).
pub const HOST: &str = "ciscobinary.openh264.org";

/// What Cisco's licence asks a program that uses its binary to show where
/// the user turns it on and off (BINARY_LICENSE.txt, "AVC/H.264 Patent
/// Portfolio License Conditions").
pub const PROVIDED_BY: &str = "OpenH264 Video Codec provided by Cisco Systems, Inc.";

/// Cisco's binary for one platform: the `.bz2` as published and the
/// library inside it, each pinned (None: not pinned yet - no H.264 there).
#[derive(Clone, Copy, Debug)]
pub struct Platform {
    /// Rust's target ("linux-x86_64", ...).
    pub target: &'static str,
    /// The `.bz2`'s file name on [`HOST`].
    pub file: &'static str,
    pub bz2_sha256: Option<&'static str>,
    pub lib_sha256: Option<&'static str>,
}

/// The pins, per platform. Filled by scripts/pin_openh264.py from Cisco's
/// own files (and their signed `.sha256.txt` beside them); a release build
/// refuses to compile while the platforms it is built for have none
/// (src/lib.rs).
pub const PLATFORMS: &[Platform] = &[
    Platform {
        target: "linux-x86_64",
        file: "libopenh264-2.7.0-linux64.8.so.bz2",
        bz2_sha256: Some("44ad0dd2c5af2bac84d26f89f2eb4e268708b8739323d15d33837f7221ce4980"),
        lib_sha256: Some("1522f873a482923c5ec018a4415e1866898197528828c50f90fd300c94620df3"),
    },
    Platform {
        target: "linux-aarch64",
        file: "libopenh264-2.7.0-linux-arm64.8.so.bz2",
        bz2_sha256: Some("74c7a1d02003d80daf2b4bc7bbb02f73e5548debd4c158b495e1f83d80ebd136"),
        lib_sha256: Some("9ac664b0154fd0868491c2a904397b8a05779874c0603b8b1f16ad15de1ffd82"),
    },
    Platform {
        target: "macos-aarch64",
        file: "libopenh264-2.7.0-mac-arm64.dylib.bz2",
        bz2_sha256: Some("c9f2338359093a3e0628e01717be373c6948994a6070a706d303f052013e2b5f"),
        lib_sha256: Some("2e1ae3cd10c08328ca03a1f304fd2a1a2a7e5658c6d5a8582101a963f7995ef0"),
    },
    Platform {
        target: "macos-x86_64",
        file: "libopenh264-2.7.0-mac-x64.dylib.bz2",
        bz2_sha256: Some("ad0da308841f532c14eaf6aee7c2284761862c834561ad2b7af1bfaae13b9130"),
        lib_sha256: Some("31d38bcbe9348e9b44ca38dd08fa1e2af79ffce6521276449ef05e3cd39136f4"),
    },
    Platform {
        target: "windows-x86_64",
        file: "openh264-2.7.0-win64.dll.bz2",
        bz2_sha256: Some("7073fda55e904ac515f787d9728c4bcf9965ec7c91c9f84eae3f260ef9b9b37c"),
        lib_sha256: Some("0ef5e7f3b38753b15c13afa0418d4d7805fa228e6adfd3e425bbf758cff1c288"),
    },
    Platform {
        target: "windows-aarch64",
        file: "openh264-2.7.0-win-arm64.dll.bz2",
        bz2_sha256: Some("ec1b54b99089654cc58e0065ca6c65fc2f422f7956e2aec802c271704fa10e36"),
        lib_sha256: Some("2f8f11a40d1450fd5c7afc1c5e38b9f6ba6c95c47582845b16c0bfe154ed75a4"),
    },
];

/// This build's platform name.
pub const TARGET: &str = if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
    "linux-x86_64"
} else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
    "linux-aarch64"
} else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
    "macos-aarch64"
} else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
    "macos-x86_64"
} else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
    "windows-x86_64"
} else if cfg!(all(target_os = "windows", target_arch = "aarch64")) {
    "windows-aarch64"
} else {
    "other"
};

const fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

const fn hex64(s: Option<&str>) -> bool {
    match s {
        Some(s) => {
            let b = s.as_bytes();
            if b.len() != 64 {
                return false;
            }
            let mut i = 0;
            while i < 64 {
                if !b[i].is_ascii_hexdigit() {
                    return false;
                }
                i += 1;
            }
            true
        }
        None => false,
    }
}

/// Whether `target` has both pins (a release needs them for its targets).
pub const fn pinned_for(target: &str) -> bool {
    let mut i = 0;
    while i < PLATFORMS.len() {
        let p = &PLATFORMS[i];
        if same(p.target, target) {
            return hex64(p.bz2_sha256) && hex64(p.lib_sha256);
        }
        i += 1;
    }
    false
}

/// This platform's binary, when it is pinned.
pub fn platform() -> Option<&'static Platform> {
    PLATFORMS
        .iter()
        .find(|p| p.target == TARGET && pinned_for(p.target))
}

/// The download's address.
pub fn url(p: &Platform) -> String {
    format!("https://{HOST}/{}", p.file)
}

/// The library's file name once unpacked (the `.bz2`'s, without it).
pub fn lib_name(p: &Platform) -> &'static str {
    p.file.strip_suffix(".bz2").unwrap_or(p.file)
}

pub fn sha256_hex(b: &[u8]) -> String {
    let d = ring_sha256(b);
    d.iter().map(|x| format!("{x:02x}")).collect()
}

fn ring_sha256(b: &[u8]) -> [u8; 32] {
    let d = ring::digest::digest(&ring::digest::SHA256, b);
    let mut out = [0u8; 32];
    out.copy_from_slice(d.as_ref());
    out
}

/// The `.bz2` checked against its pin, unpacked, the library checked
/// against its pin: the library's bytes, or why not.
pub fn unpack(p: &Platform, bz2: &[u8]) -> Result<Vec<u8>, String> {
    let want = p
        .bz2_sha256
        .ok_or("OpenH264 is not pinned for this platform")?;
    let have = sha256_hex(bz2);
    if have != want {
        return Err(format!(
            "the download is not Cisco's OpenH264 {VERSION_TEXT} for this platform (its SHA-256 is {have}): not used"
        ));
    }
    let lib = crate::bzip2::decompress(bz2, MAX_LIB_BYTES)?;
    check_lib(p, &lib)?;
    Ok(lib)
}

/// A library larger than this is not OpenH264's.
pub const MAX_LIB_BYTES: usize = 32 << 20;

fn check_lib(p: &Platform, lib: &[u8]) -> Result<(), String> {
    let want = p
        .lib_sha256
        .ok_or("OpenH264 is not pinned for this platform")?;
    let have = sha256_hex(lib);
    if have != want {
        return Err(format!(
            "the OpenH264 library is not Cisco's {VERSION_TEXT} for this platform (its SHA-256 is {have}): not loaded"
        ));
    }
    Ok(())
}

// --- the C interface (codec_api.h, codec_app_def.h, codec_def.h; 2.x) ---

#[repr(C)]
struct SVideoProperty {
    size: c_uint,
    e_video_bs_type: c_int,
}

#[repr(C)]
struct SDecodingParam {
    p_file_name_restructed: *mut std::ffi::c_char,
    ui_cpu_load: c_uint,
    ui_target_dq_layer: c_uchar,
    e_ec_active_idc: c_int,
    b_parse_only: bool,
    s_video_property: SVideoProperty,
}

#[repr(C)]
struct SSysMemBuffer {
    i_width: c_int,
    i_height: c_int,
    i_format: c_int,
    i_stride: [c_int; 2],
}

#[repr(C)]
struct SBufferInfo {
    i_buffer_status: c_int,
    ui_in_bs_time_stamp: c_ulonglong,
    ui_out_yuv_time_stamp: c_ulonglong,
    usr_data: SSysMemBuffer,
    p_dst: [*mut c_uchar; 3],
}

type Dec = *mut *const Vtbl;

#[repr(C)]
struct Vtbl {
    initialize: unsafe extern "C" fn(Dec, *const SDecodingParam) -> c_long,
    uninitialize: unsafe extern "C" fn(Dec) -> c_long,
    decode_frame: *const c_void,
    decode_frame_no_delay: unsafe extern "C" fn(
        Dec,
        *const c_uchar,
        c_int,
        *mut *mut c_uchar,
        *mut SBufferInfo,
    ) -> c_int,
    decode_frame2: *const c_void,
    flush_frame: *const c_void,
    decode_parser: *const c_void,
    decode_frame_ex: *const c_void,
    set_option: unsafe extern "C" fn(Dec, c_int, *mut c_void) -> c_long,
    get_option: unsafe extern "C" fn(Dec, c_int, *mut c_void) -> c_long,
}

#[repr(C)]
#[derive(Default)]
struct OpenH264Version {
    major: c_uint,
    minor: c_uint,
    revision: c_uint,
    reserved: c_uint,
}

type CreateFn = unsafe extern "C" fn(*mut Dec) -> c_long;
type DestroyFn = unsafe extern "C" fn(Dec);
type VersionFn = unsafe extern "C" fn(*mut OpenH264Version);

/// `VIDEO_BITSTREAM_AVC`, `ERROR_CON_DISABLE`: a damaged picture is not
/// patched up - the stream waits for the next key frame instead.
const BITSTREAM_AVC: c_int = 0;
const ERROR_CON_DISABLE: c_int = 0;
/// `dsErrorFree`; the low bits are errors of the stream (a lost
/// reference, a damaged slice), the high ones the decoder's own.
const DS_ERROR_FREE: c_int = 0;

/// The loaded library (kept loaded while any decoder of it lives).
pub struct Library {
    // (kept loaded: the functions below point into it)
    _lib: libloading::Library,
    create: CreateFn,
    destroy: DestroyFn,
}

impl std::fmt::Debug for Library {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("openh264::Library")
    }
}

impl Library {
    /// Loads the library at `path` after checking it against this
    /// platform's pin and its version against [`VERSION`].
    pub fn load(path: &Path) -> Result<Arc<Library>, String> {
        let p = platform().ok_or("OpenH264 is not pinned for this platform")?;
        let bytes = std::fs::read(path).map_err(|e| format!("OpenH264: {e}"))?;
        if bytes.len() > MAX_LIB_BYTES {
            return Err("OpenH264: the library is too large".into());
        }
        check_lib(p, &bytes)?;
        // SAFETY: the library is Cisco's pinned build (its SHA-256 checked
        // just above); its initialisers are OpenH264's own.
        let lib =
            unsafe { libloading::Library::new(path) }.map_err(|e| format!("OpenH264: {e}"))?;
        Self::from_lib(lib)
    }

    /// The tests: any library with OpenH264's interface (unpinned).
    #[doc(hidden)]
    pub fn load_unchecked(path: &Path) -> Result<Arc<Library>, String> {
        // SAFETY: the tests' own library
        let lib =
            unsafe { libloading::Library::new(path) }.map_err(|e| format!("OpenH264: {e}"))?;
        Self::from_lib(lib)
    }

    fn from_lib(lib: libloading::Library) -> Result<Arc<Library>, String> {
        // SAFETY: the symbols' types are OpenH264's (codec_api.h); the
        // function pointers are kept no longer than `lib` (same struct).
        let (create, destroy, version) = unsafe {
            let c: libloading::Symbol<CreateFn> = lib
                .get(b"WelsCreateDecoder\0")
                .map_err(|e| format!("OpenH264: {e}"))?;
            let d: libloading::Symbol<DestroyFn> = lib
                .get(b"WelsDestroyDecoder\0")
                .map_err(|e| format!("OpenH264: {e}"))?;
            let v: libloading::Symbol<VersionFn> = lib
                .get(b"WelsGetCodecVersionEx\0")
                .map_err(|e| format!("OpenH264: {e}"))?;
            (*c, *d, *v)
        };
        let mut v = OpenH264Version::default();
        // SAFETY: writes the struct it is given
        unsafe { version(&mut v) };
        if (v.major, v.minor, v.revision) != VERSION {
            return Err(format!(
                "OpenH264 {}.{}.{} is not the version needed ({VERSION_TEXT})",
                v.major, v.minor, v.revision
            ));
        }
        Ok(Arc::new(Library {
            _lib: lib,
            create,
            destroy,
        }))
    }

    /// A decoder of this library.
    pub fn decoder(self: &Arc<Self>) -> Result<H264Decoder, String> {
        let mut dec: Dec = std::ptr::null_mut();
        // SAFETY: WelsCreateDecoder writes a decoder pointer or fails
        let r = unsafe { (self.create)(&mut dec) };
        if r != 0 || dec.is_null() {
            return Err("OpenH264: no decoder".into());
        }
        let param = SDecodingParam {
            p_file_name_restructed: std::ptr::null_mut(),
            ui_cpu_load: 0,
            ui_target_dq_layer: u8::MAX,
            e_ec_active_idc: ERROR_CON_DISABLE,
            b_parse_only: false,
            s_video_property: SVideoProperty {
                size: std::mem::size_of::<SVideoProperty>() as c_uint,
                e_video_bs_type: BITSTREAM_AVC,
            },
        };
        let out = H264Decoder {
            lib: self.clone(),
            dec,
        };
        // SAFETY: a live decoder and its own vtable; `param` outlives the call
        let r = unsafe { ((**dec).initialize)(dec, &param) };
        if r != 0 {
            return Err("OpenH264: the decoder did not start".into());
        }
        // (the option too, for versions that read it only from SetOption)
        let mut ec: c_int = ERROR_CON_DISABLE;
        // SAFETY: as above; DECODER_OPTION_ERROR_CON_IDC (8) takes an int
        unsafe { ((**dec).set_option)(dec, 8, &mut ec as *mut c_int as *mut c_void) };
        Ok(out)
    }
}

/// One stream's decoder (used on the decoder thread only).
pub struct H264Decoder {
    lib: Arc<Library>,
    dec: Dec,
}

// SAFETY: an OpenH264 decoder may move between threads; it is used by one
// at a time (&mut self).
unsafe impl Send for H264Decoder {}

impl Drop for H264Decoder {
    fn drop(&mut self) {
        // SAFETY: the decoder was made by this library and is not used again
        unsafe {
            ((**self.dec).uninitialize)(self.dec);
            (self.lib.destroy)(self.dec);
        }
    }
}

impl FrameDecoder for H264Decoder {
    fn codec(&self) -> Codec {
        Codec::H264
    }

    fn decode(&mut self, data: &[u8], _key: bool, want: bool) -> Result<Option<Pic>, String> {
        if data.is_empty() || data.len() > c_int::MAX as usize {
            return Ok(None);
        }
        let mut planes: [*mut c_uchar; 3] = [std::ptr::null_mut(); 3];
        // SAFETY: zeroed is a valid SBufferInfo (ints and null pointers)
        let mut info: SBufferInfo = unsafe { std::mem::zeroed() };
        // SAFETY: `data` lives through the call; the decoder writes the
        // plane pointers and the info it is given
        let state = unsafe {
            ((**self.dec).decode_frame_no_delay)(
                self.dec,
                data.as_ptr(),
                data.len() as c_int,
                planes.as_mut_ptr(),
                &mut info,
            )
        };
        if state != DS_ERROR_FREE {
            return Err(format!("H.264: the decoder said {state:#x}"));
        }
        if info.i_buffer_status != 1 || !want {
            return Ok(None);
        }
        let b = &info.usr_data;
        let (w, h) = (b.i_width, b.i_height);
        let (ys, uvs) = (b.i_stride[0], b.i_stride[1]);
        if w <= 0 || h <= 0 || ys < w || uvs < (w + 1) / 2 || planes.iter().any(|p| p.is_null()) {
            return Err("H.264: the decoder gave a bad picture".into());
        }
        let (w, h, ys, uvs) = (w as usize, h as usize, ys as usize, uvs as usize);
        let ch = h.div_ceil(2);
        // SAFETY: OpenH264 hands out planes of stride * rows for the picture
        // it describes; they stay valid until the next call on this decoder
        let (y, u, v) = unsafe {
            (
                std::slice::from_raw_parts(planes[0], ys * h),
                std::slice::from_raw_parts(planes[1], uvs * ch),
                std::slice::from_raw_parts(planes[2], uvs * ch),
            )
        };
        crate::pic::yuv420(&Yuv420 {
            width: w as u32,
            height: h as u32,
            y,
            u,
            v,
            y_stride: ys,
            uv_stride: uvs,
        })
        .map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_target_has_a_platform_entry() {
        if cfg!(any(target_arch = "x86_64", target_arch = "aarch64"))
            && cfg!(any(
                target_os = "linux",
                target_os = "macos",
                target_os = "windows"
            ))
        {
            assert!(PLATFORMS.iter().any(|p| p.target == TARGET), "{TARGET}");
        }
        for p in PLATFORMS {
            assert!(p.file.contains(VERSION_TEXT) && p.file.ends_with(".bz2"));
            assert!(url(p).starts_with("https://ciscobinary.openh264.org/"));
            assert!(!lib_name(p).ends_with(".bz2"));
            for pin in [p.bz2_sha256, p.lib_sha256].into_iter().flatten() {
                assert!(hex64(Some(pin)), "{pin}");
            }
        }
    }

    #[test]
    fn a_wrong_download_is_refused() {
        let p = Platform {
            target: "x",
            file: "x.bz2",
            bz2_sha256: Some("00".repeat(32).leak()),
            lib_sha256: Some("00".repeat(32).leak()),
        };
        let e = unpack(&p, b"BZh9 something else").unwrap_err();
        assert!(e.contains("not Cisco's"), "{e}");
        let none = Platform {
            bz2_sha256: None,
            ..p
        };
        assert!(unpack(&none, b"x").is_err());
    }

    #[test]
    fn struct_layouts_match_the_c_headers() {
        // (64-bit: pointer 8, int 4, bool 1, unsigned long long 8)
        assert_eq!(std::mem::size_of::<SVideoProperty>(), 8);
        assert_eq!(std::mem::size_of::<SDecodingParam>(), 32);
        assert_eq!(std::mem::size_of::<SSysMemBuffer>(), 20);
        assert_eq!(
            std::mem::size_of::<SBufferInfo>(),
            4 + 4 + 8 + 8 + 20 + 4 + 24
        );
        assert_eq!(
            std::mem::size_of::<Vtbl>(),
            10 * std::mem::size_of::<usize>()
        );
    }
}
