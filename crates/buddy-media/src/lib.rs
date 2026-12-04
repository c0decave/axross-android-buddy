//! The screen stream's pictures (SPEC section 6): decoders behind one
//! trait - JPEG now; H.264 later through Cisco's OpenH264 binary, fetched
//! only when the user asks (decision D2) - and an MJPEG AVI writer that
//! records the stream without decoding or re-encoding it.

pub mod audio;
pub mod avi;

use std::io::Cursor;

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
    /// none; a JPEG always one).
    fn decode(&mut self, data: &[u8], key: bool) -> Result<Option<Rgba>, String>;
}

/// JPEG frames (each one a whole picture).
#[derive(Default)]
pub struct JpegDecoder;

impl FrameDecoder for JpegDecoder {
    fn codec(&self) -> Codec {
        Codec::Jpeg
    }

    fn decode(&mut self, data: &[u8], _key: bool) -> Result<Option<Rgba>, String> {
        decode_image(data, ImageFormat::Jpeg).map(Some)
    }
}

impl JpegDecoder {
    /// One JPEG picture.
    pub fn decode_frame(&mut self, data: &[u8]) -> Result<Rgba, String> {
        decode_image(data, ImageFormat::Jpeg)
    }
}

/// The decoder for a codec; None where none is available yet (H.264
/// until the user has fetched OpenH264).
pub fn decoder_for(codec: Codec) -> Option<Box<dyn FrameDecoder>> {
    match codec {
        Codec::Jpeg => Some(Box::new(JpegDecoder)),
        Codec::H264 => None,
    }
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
        let back = JpegDecoder.decode(&jpeg, true).unwrap().unwrap();
        assert_eq!((back.width, back.height), (16, 8));
        assert!(back.pixels[0] > 150 && back.pixels[1] < 80);
        assert!(JpegDecoder.decode(b"not a jpeg", true).is_err());
        assert!(decoder_for(Codec::H264).is_none());
    }
}
