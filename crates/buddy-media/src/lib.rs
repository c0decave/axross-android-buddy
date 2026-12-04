//! The screen stream's pictures (SPEC section 6): decoders behind one
//! trait - JPEG (zune-jpeg, straight into the texture's layout) and H.264
//! through Cisco's OpenH264 binary, fetched only when the user asks
//! (decision D2, [`openh264`]) - `screencap`'s raw pixels, and an MJPEG AVI
//! writer that records the stream without decoding or re-encoding it.

pub mod audio;
pub mod avi;
pub mod bzip2;
pub mod openh264;
pub mod pic;

pub use pic::{Change, Pic, Px};

use std::io::Cursor;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use image::{ImageFormat, ImageReader, Limits};

/// The largest picture decoded (pixels): far above any phone screen.
pub const MAX_PIXELS: u64 = 40_000_000;
/// The longest side decoded (20000 x 2 is within MAX_PIXELS but no GPU
/// takes it: buddy review 1, M1).
pub const MAX_SIDE: u32 = 8192;

/// A decoded picture: RGBA, row by row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rgba {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    Jpeg,
    H264,
}

/// A decoder of one stream's frames, run on the decoder thread.
pub trait FrameDecoder: Send {
    fn codec(&self) -> Codec;
    /// One frame in, zero or one picture out (an H.264 config frame gives
    /// none; a JPEG always one). `want`: false when the picture will not be
    /// shown (a newer one is waiting) - H.264 still decodes it (later
    /// pictures need it) but skips making the picture.
    fn decode(&mut self, data: &[u8], key: bool, want: bool) -> Result<Option<Pic>, String>;
}

/// JPEG frames (each one a whole picture).
#[derive(Default)]
pub struct JpegDecoder;

impl FrameDecoder for JpegDecoder {
    fn codec(&self) -> Codec {
        Codec::Jpeg
    }

    fn decode(&mut self, data: &[u8], _key: bool, want: bool) -> Result<Option<Pic>, String> {
        if !want {
            return Ok(None);
        }
        pic::jpeg(data).map(Some)
    }
}

impl JpegDecoder {
    /// One JPEG picture (RGBA bytes).
    pub fn decode_frame(&mut self, data: &[u8]) -> Result<Rgba, String> {
        decode_image(data, ImageFormat::Jpeg)
    }
}

/// What makes an H.264 decoder: OpenH264 once loaded, or the tests'.
pub type H264Factory = Arc<dyn Fn() -> Result<Box<dyn FrameDecoder>, String> + Send + Sync>;

static H264: Mutex<Option<H264Factory>> = Mutex::new(None);
static H264_READY: AtomicBool = AtomicBool::new(false);

/// H.264 decoders are made by `f` from now on (None: no H.264).
pub fn set_h264(f: Option<H264Factory>) {
    let ready = f.is_some();
    *H264.lock().unwrap_or_else(|p| p.into_inner()) = f;
    H264_READY.store(ready, Ordering::Release);
}

/// Whether H.264 can be decoded (one atomic load: the GUI may ask).
pub fn h264_ready() -> bool {
    H264_READY.load(Ordering::Acquire)
}

/// The decoder for a codec; None where none is available (H.264 until
/// OpenH264 is loaded).
pub fn decoder_for(codec: Codec) -> Option<Box<dyn FrameDecoder>> {
    match codec {
        Codec::Jpeg => Some(Box::new(JpegDecoder)),
        Codec::H264 => {
            let f = H264.lock().unwrap_or_else(|p| p.into_inner()).clone()?;
            match f() {
                Ok(d) => Some(d),
                Err(e) => {
                    log_h264_failure(&e);
                    None
                }
            }
        }
    }
}

fn log_h264_failure(e: &str) {
    // (the program's log; never the stream's content)
    log::warn!("H.264: no decoder: {e}");
}

/// A JPEG or PNG, by the format named (never by what the data claims),
/// within [`MAX_PIXELS`].
pub fn decode_image(data: &[u8], format: ImageFormat) -> Result<Rgba, String> {
    let mut reader = ImageReader::with_format(Cursor::new(data), format);
    let mut limits = Limits::default();
    limits.max_alloc = Some(MAX_PIXELS * 4 + (1 << 20));
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    reader.limits(limits);
    let img = reader.decode().map_err(|e| e.to_string())?.to_rgba8();
    let (width, height) = img.dimensions();
    if width as u64 * height as u64 > MAX_PIXELS || width > MAX_SIDE || height > MAX_SIDE {
        return Err("the picture is too large".into());
    }
    Ok(Rgba {
        width,
        height,
        pixels: img.into_raw(),
    })
}

/// A PNG (the fakes' screenshots, `screencap -p`).
pub fn decode_png(data: &[u8]) -> Result<Rgba, String> {
    decode_image(data, ImageFormat::Png)
}

/// A picture decoded and made to fit `max_side` (a preview).
pub fn decode_fit(data: &[u8], format: ImageFormat, max_side: u32) -> Result<Rgba, String> {
    fit(decode_image(data, format)?, max_side)
}

/// `pic` scaled down (its proportions kept) so that neither side is above
/// `max_side`; as it is when it fits.
pub fn fit(pic: Rgba, max_side: u32) -> Result<Rgba, String> {
    let max_side = max_side.max(1);
    if pic.width <= max_side && pic.height <= max_side {
        return Ok(pic);
    }
    let buf = image::RgbaImage::from_raw(pic.width, pic.height, pic.pixels)
        .ok_or("a picture of the wrong size")?;
    let scale = max_side as f64 / pic.width.max(pic.height) as f64;
    let (w, h) = (
        ((pic.width as f64 * scale) as u32).clamp(1, max_side),
        ((pic.height as f64 * scale) as u32).clamp(1, max_side),
    );
    let small = image::imageops::thumbnail(&buf, w, h);
    Ok(Rgba {
        width: w,
        height: h,
        pixels: small.into_raw(),
    })
}

/// A JPEG of an RGBA picture (the fakes' frames; screenshots of the view).
pub fn encode_jpeg(rgba: &Rgba, quality: u8) -> Result<Vec<u8>, String> {
    let rgb: Vec<u8> = rgba
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| [p[0], p[1], p[2]])
        .collect();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)
        .encode(
            &rgb,
            rgba.width,
            rgba.height,
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|e| e.to_string())?;
    Ok(out)
}

/// A PNG of an RGBA picture (the fakes' screenshots).
pub fn encode_png(rgba: &Rgba) -> Result<Vec<u8>, String> {
    use image::ImageEncoder;
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(
            &rgba.pixels,
            rgba.width,
            rgba.height,
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|e| e.to_string())?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jpeg_round_trip() {
        let pic = Rgba {
            width: 16,
            height: 8,
            pixels: [200u8, 30, 30, 255].repeat(16 * 8),
        };
        let jpeg = encode_jpeg(&pic, 90).unwrap();
        let back = JpegDecoder.decode(&jpeg, true, true).unwrap().unwrap();
        assert_eq!((back.width, back.height), (16, 8));
        assert!(back.px[0].0[0] > 150 && back.px[0].0[1] < 80);
        assert!(JpegDecoder.decode(b"not a jpeg", true, true).is_err());
        assert!(
            JpegDecoder
                .decode(b"not a jpeg", true, false)
                .unwrap()
                .is_none()
        );
        assert!(!h264_ready() || decoder_for(Codec::H264).is_some());
    }
}
