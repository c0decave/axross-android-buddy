//! The live view's pictures, laid out as the window's textures take them:
//! [`Px`] has egui's `Color32` layout (RGBA, 4-aligned), so a [`Pic`] made
//! here becomes the texture's image without a copy or a conversion on the
//! GUI thread. Every way the stream's pictures come in ends here, in one
//! pass each: a JPEG decoded straight into it, H.264's YUV converted into
//! it, `screencap`'s raw pixels moved into it.

use zune_core::bytestream::ZCursor;
use zune_core::colorspace::ColorSpace;
use zune_core::options::DecoderOptions;

use crate::{MAX_PIXELS, MAX_SIDE};

/// One opaque pixel, RGBA (egui's `Color32` layout: an opaque colour is
/// the same premultiplied or not).
#[repr(C, align(4))]
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Px(pub [u8; 4]);

// SAFETY: four bytes, 4-aligned, size 4: no padding, every bit pattern valid
unsafe impl bytemuck::Zeroable for Px {}
// SAFETY: as above; Copy and 'static
unsafe impl bytemuck::Pod for Px {}

/// A picture of the stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pic {
    pub width: u32,
    pub height: u32,
    pub px: Vec<Px>,
}

impl Pic {
    /// A picture of this size, all black (the allocation is the OS's zeroed
    /// pages: no pass over it).
    pub fn black(width: u32, height: u32) -> Result<Pic, String> {
        check_size(width, height)?;
        Ok(Pic {
            width,
            height,
            px: vec![Px([0, 0, 0, 255]); (width * height) as usize],
        })
    }

    fn zeroed(width: u32, height: u32) -> Result<Pic, String> {
        check_size(width, height)?;
        Ok(Pic {
            width,
            height,
            px: bytemuck::zeroed_vec((width * height) as usize),
        })
    }

    pub fn row(&self, y: u32) -> &[Px] {
        let w = self.width as usize;
        &self.px[y as usize * w..(y as usize + 1) * w]
    }

    /// As RGBA bytes.
    pub fn bytes(&self) -> &[u8] {
        bytemuck::cast_slice(&self.px)
    }

    /// From an RGBA picture (one copy; the previews' path).
    pub fn from_rgba(r: &crate::Rgba) -> Result<Pic, String> {
        check_size(r.width, r.height)?;
        if r.pixels.len() != (r.width * r.height * 4) as usize {
            return Err("a picture of the wrong size".into());
        }
        let px = r
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| Px([p[0], p[1], p[2], 255]))
            .collect();
        Ok(Pic {
            width: r.width,
            height: r.height,
            px,
        })
    }

    pub fn to_rgba(&self) -> crate::Rgba {
        crate::Rgba {
            width: self.width,
            height: self.height,
            pixels: self.bytes().to_vec(),
        }
    }
}

fn check_size(w: u32, h: u32) -> Result<(), String> {
    if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE || w as u64 * h as u64 > MAX_PIXELS {
        return Err("the picture is too large (or empty)".into());
    }
    Ok(())
}

/// A JPEG decoded straight into a picture (zune-jpeg, RGBA out).
pub fn jpeg(data: &[u8]) -> Result<Pic, String> {
    let options = DecoderOptions::default()
        .jpeg_set_out_colorspace(ColorSpace::RGBA)
        .set_strict_mode(false)
        .set_max_width(MAX_SIDE as usize)
        .set_max_height(MAX_SIDE as usize);
    let mut d = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(data), options);
    d.decode_headers().map_err(|e| format!("JPEG: {e:?}"))?;
    let (w, h) = d.dimensions().ok_or("JPEG: no size")?;
    let mut pic = Pic::zeroed(w as u32, h as u32)?;
    d.decode_into(bytemuck::cast_slice_mut(&mut pic.px))
        .map_err(|e| format!("JPEG: {e:?}"))?;
    // (a JPEG has no alpha: zune gives 255 already; a CMYK or odd one is
    // made opaque here rather than shown see-through)
    if pic.px.first().is_some_and(|p| p.0[3] != 255) {
        for p in &mut pic.px {
            p.0[3] = 255;
        }
    }
    Ok(pic)
}

/// The planes of a 4:2:0 picture (H.264's output).
pub struct Yuv420<'a> {
    pub width: u32,
    pub height: u32,
    pub y: &'a [u8],
    pub u: &'a [u8],
    pub v: &'a [u8],
    pub y_stride: usize,
    pub uv_stride: usize,
}

impl Yuv420<'_> {
    /// Whether the planes hold what the size and strides say.
    pub fn check(&self) -> Result<(), String> {
        check_size(self.width, self.height)?;
        let (w, h) = (self.width as usize, self.height as usize);
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        if self.y_stride < w
            || self.uv_stride < cw
            || self.y.len() < (h - 1) * self.y_stride + w
            || self.u.len() < (ch - 1) * self.uv_stride + cw
            || self.v.len() < (ch - 1) * self.uv_stride + cw
        {
            return Err("H.264: planes smaller than the picture".into());
        }
        Ok(())
    }
}

/// BT.601 limited range (what Android's encoders give when they say
/// nothing else), in 8.8 fixed point: one pass, two rows per chroma row.
pub fn yuv420(f: &Yuv420<'_>) -> Result<Pic, String> {
    f.check()?;
    let mut pic = Pic::zeroed(f.width, f.height)?;
    let (w, h) = (f.width as usize, f.height as usize);
    let cw = w.div_ceil(2);
    // (the rounding term 128 is in each channel's chroma part; the luma
    // term is a product, not a table: the loop below is vector code)
    let clamp = |v: i32| (v >> 8).clamp(0, 255) as u8;
    for (row, out) in pic.px.chunks_exact_mut(w).enumerate().take(h) {
        let ys = &f.y[row * f.y_stride..row * f.y_stride + w];
        let cr = (row / 2) * f.uv_stride;
        let us = &f.u[cr..cr + cw];
        let vs = &f.v[cr..cr + cw];
        // (two pixels share a chroma pair: its terms made once)
        let (pairs, last) = out.as_chunks_mut::<2>();
        let (y2, y_last) = ys.as_chunks::<2>();
        for (((p, y), &u), &v) in pairs.iter_mut().zip(y2).zip(us).zip(vs) {
            let (u, v) = (u as i32 - 128, v as i32 - 128);
            let (r, g, b) = (409 * v + 128, -100 * u - 208 * v + 128, 516 * u + 128);
            for k in 0..2 {
                let l = 298 * (y[k] as i32 - 16);
                p[k] = Px([clamp(l + r), clamp(l + g), clamp(l + b), 255]);
            }
        }
        // (an odd width: its last pixel has a chroma pair of its own)
        if let (Some(p), Some(&y)) = (last.first_mut(), y_last.first()) {
            let (u, v) = (us[w / 2] as i32 - 128, vs[w / 2] as i32 - 128);
            let l = 298 * (y as i32 - 16);
            *p = Px([
                clamp(l + 409 * v + 128),
                clamp(l - 100 * u - 208 * v + 128),
                clamp(l + 516 * u + 128),
                255,
            ]);
        }
    }
    Ok(pic)
}

/// `screencap`'s raw output: width, height and format (u32 each, little
/// endian), Android 9+ a colour space too, then the pixels. The header's
/// length is told by the output's (12 or 16 bytes before them). Formats:
/// 1 RGBA_8888, 2 RGBX_8888, 3 RGB_888, 4 RGB_565, 5 BGRA_8888.
pub fn screencap_raw(data: &[u8]) -> Result<Pic, String> {
    if data.len() < 12 {
        return Err("screencap: no header".into());
    }
    let le = |i: usize| u32::from_le_bytes(data[i..i + 4].try_into().unwrap());
    let (w, h, format) = (le(0), le(4), le(8));
    check_size(w, h).map_err(|e| format!("screencap: {e}"))?;
    let bpp = match format {
        1 | 2 | 5 => 4,
        3 => 3,
        4 => 2,
        _ => return Err(format!("screencap: pixel format {format} is not supported")),
    };
    let n = w as usize * h as usize;
    let body = n * bpp;
    let header = if data.len() == 16 + body {
        16
    } else if data.len() == 12 + body {
        12
    } else {
        return Err("screencap: the output's length does not fit its header".into());
    };
    let src = &data[header..];
    let mut pic = Pic::zeroed(w, h)?;
    match format {
        1 | 2 => {
            for (p, s) in pic.px.iter_mut().zip(src.as_chunks::<4>().0) {
                *p = Px([s[0], s[1], s[2], 255]);
            }
        }
        5 => {
            for (p, s) in pic.px.iter_mut().zip(src.as_chunks::<4>().0) {
                *p = Px([s[2], s[1], s[0], 255]);
            }
        }
        3 => {
            for (p, s) in pic.px.iter_mut().zip(src.as_chunks::<3>().0) {
                *p = Px([s[0], s[1], s[2], 255]);
            }
        }
        _ => {
            for (p, s) in pic.px.iter_mut().zip(src.as_chunks::<2>().0) {
                let v = u16::from_le_bytes(*s);
                let (r, g, b) = ((v >> 11) & 31, (v >> 5) & 63, v & 31);
                *p = Px([
                    (r << 3 | r >> 2) as u8,
                    (g << 2 | g >> 4) as u8,
                    (b << 3 | b >> 2) as u8,
                    255,
                ]);
            }
        }
    }
    Ok(pic)
}

/// As [`screencap_raw`], from the buffer itself: a 4-byte-pixel format
/// (RGBA, RGBX, BGRA - nearly every phone) becomes the picture in place:
/// the header cut off and the pixels fixed where they lie, no second
/// picture-sized buffer and no copy. Other formats are converted as
/// [`screencap_raw`] does.
pub fn screencap_raw_owned(mut data: Vec<u8>) -> Result<Pic, String> {
    if data.len() < 12 {
        return Err("screencap: no header".into());
    }
    let le = |i: usize| u32::from_le_bytes(data[i..i + 4].try_into().unwrap());
    let (w, h, format) = (le(0), le(4), le(8));
    if !matches!(format, 1 | 2 | 5) {
        return screencap_raw(&data);
    }
    check_size(w, h).map_err(|e| format!("screencap: {e}"))?;
    let body = w as usize * h as usize * 4;
    let header = if data.len() == 16 + body {
        16
    } else if data.len() == 12 + body {
        12
    } else {
        return Err("screencap: the output's length does not fit its header".into());
    };
    data.drain(..header);
    if format == 5 {
        for p in data.as_chunks_mut::<4>().0 {
            *p = [p[2], p[1], p[0], 255];
        }
    } else {
        for p in data.as_chunks_mut::<4>().0 {
            p[3] = 255;
        }
    }
    match bytemuck::allocation::try_cast_vec::<u8, Px>(data) {
        Ok(px) => Ok(Pic {
            width: w,
            height: h,
            px,
        }),
        Err((_, mut data)) => {
            // (a capacity that is not a multiple of four: one copy)
            data.shrink_to_fit();
            let px = data.as_chunks::<4>().0.iter().map(|p| Px(*p)).collect();
            Ok(Pic {
                width: w,
                height: h,
                px,
            })
        }
    }
}

/// Whether `data` is `screencap` raw output this module reads (its header
/// and length agree; the pixels are not looked at).
pub fn screencap_raw_fits(data: &[u8]) -> bool {
    if data.len() < 12 {
        return false;
    }
    let le = |i: usize| u32::from_le_bytes(data[i..i + 4].try_into().unwrap());
    let (w, h, format) = (le(0), le(4), le(8));
    let bpp = match format {
        1 | 2 | 5 => 4,
        3 => 3,
        4 => 2,
        _ => return false,
    };
    check_size(w, h).is_ok() && {
        let body = w as usize * h as usize * bpp;
        data.len() == 16 + body || data.len() == 12 + body
    }
}

/// `pic` made to fit `max_side` (its proportions kept) by averaging whole
/// blocks of pixels (sharp text, one pass); as it is when it fits.
pub fn fit(pic: Pic, max_side: u32) -> Pic {
    let long = pic.width.max(pic.height);
    if long <= max_side.max(1) {
        return pic;
    }
    let k = long.div_ceil(max_side.max(1)) as usize;
    let (w, h) = (pic.width as usize / k, pic.height as usize / k);
    let (w, h) = (w.max(1), h.max(1));
    let mut px = Vec::with_capacity(w * h);
    let (sw, sh) = (pic.width as usize, pic.height as usize);
    let mut acc = vec![[0u32; 4]; w];
    for oy in 0..h {
        if k == 2 && oy * 2 + 1 < sh {
            // (the usual case, halving: whole 2x2 blocks, no accumulator)
            let r0 = &pic.px[oy * 2 * sw..oy * 2 * sw + w * 2];
            let r1 = &pic.px[(oy * 2 + 1) * sw..(oy * 2 + 1) * sw + w * 2];
            px.extend(
                r0.as_chunks::<2>()
                    .0
                    .iter()
                    .zip(r1.as_chunks::<2>().0.iter())
                    .map(|(a, b)| {
                        let mut o = [0u8, 0, 0, 255];
                        for c in 0..3 {
                            let s = a[0].0[c] as u16
                                + a[1].0[c] as u16
                                + b[0].0[c] as u16
                                + b[1].0[c] as u16;
                            o[c] = ((s + 2) >> 2) as u8;
                        }
                        Px(o)
                    }),
            );
            continue;
        }
        acc.iter_mut().for_each(|a| *a = [0; 4]);
        // (a picture lower than a block: the rows there are)
        let rows = (oy * k..(oy * k + k).min(sh)).len().max(1);
        let n = (rows * k) as u32;
        for sy in oy * k..(oy * k + k).min(sh) {
            let row = &pic.px[sy * sw..sy * sw + w * k];
            // (four lanes a pixel, the block's width fixed for the usual
            // 2 and 3: the loops the compiler makes vector code of)
            match k {
                2 => add_blocks::<2>(&mut acc, row),
                3 => add_blocks::<3>(&mut acc, row),
                _ => {
                    for (a, block) in acc.iter_mut().zip(row.chunks_exact(k)) {
                        for p in block {
                            for (l, v) in a.iter_mut().zip(p.0) {
                                *l += v as u32;
                            }
                        }
                    }
                }
            }
        }
        // (the rounded mean without a division a channel: a reciprocal,
        // exact while the sums are small - always for blocks under 64x64)
        let r = (1u64 << 32).div_ceil(n as u64);
        let mean = |v: u32| {
            let x = v + n / 2;
            if n < 4096 {
                ((x as u64 * r) >> 32) as u8
            } else {
                (x / n) as u8
            }
        };
        px.extend(
            acc.iter()
                .map(|a| Px([mean(a[0]), mean(a[1]), mean(a[2]), 255])),
        );
    }
    Pic {
        width: w as u32,
        height: h as u32,
        px,
    }
}

fn add_blocks<const K: usize>(acc: &mut [[u32; 4]], row: &[Px]) {
    for (a, block) in acc.iter_mut().zip(row.as_chunks::<K>().0.iter()) {
        for p in block {
            for (l, v) in a.iter_mut().zip(p.0) {
                *l += v as u32;
            }
        }
    }
}

/// The rows that differ between two pictures of one size: `(first, end)`;
/// None when they are the same (or of different sizes: then everything is
/// new - see [`Change::Size`]).
pub fn changed_rows(old: &Pic, new: &Pic) -> Change {
    if old.width != new.width || old.height != new.height {
        return Change::Size;
    }
    // (rows compared as bytes: a memcmp each)
    fn row(p: &Pic, y: u32) -> &[u8] {
        bytemuck::cast_slice(p.row(y))
    }
    let differs = |y: u32| row(old, y) != row(new, y);
    let Some(first) = (0..new.height).find(|&y| differs(y)) else {
        return Change::None;
    };
    let last = (first..new.height)
        .rev()
        .find(|&y| differs(y))
        .unwrap_or(first);
    Change::Rows(first, last + 1)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// The same picture.
    None,
    /// Only these rows (first, end).
    Rows(u32, u32),
    /// Another size: all of it.
    Size,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_is_egui_s() {
        assert_eq!(std::mem::size_of::<Px>(), 4);
        assert_eq!(std::mem::align_of::<Px>(), 4);
    }

    #[test]
    fn jpeg_into_pixels() {
        let pic = crate::Rgba {
            width: 32,
            height: 16,
            pixels: [200u8, 30, 30, 255].repeat(32 * 16),
        };
        let j = crate::encode_jpeg(&pic, 90).unwrap();
        let p = jpeg(&j).unwrap();
        assert_eq!((p.width, p.height), (32, 16));
        assert!(
            p.px.iter()
                .all(|p| p.0[0] > 150 && p.0[1] < 80 && p.0[3] == 255)
        );
        assert!(jpeg(b"not a jpeg").is_err());
    }

    /// The conversion written plainly, a pixel at a time.
    fn yuv_plain(f: &Yuv420<'_>) -> Vec<Px> {
        let clamp = |v: i32| (v >> 8).clamp(0, 255) as u8;
        let mut out = Vec::new();
        for row in 0..f.height as usize {
            for x in 0..f.width as usize {
                let y = 298 * (f.y[row * f.y_stride + x] as i32 - 16) + 128;
                let c = (row / 2) * f.uv_stride + x / 2;
                let (u, v) = (f.u[c] as i32 - 128, f.v[c] as i32 - 128);
                out.push(Px([
                    clamp(y + 409 * v),
                    clamp(y - 100 * u - 208 * v),
                    clamp(y + 516 * u),
                    255,
                ]));
            }
        }
        out
    }

    #[test]
    fn yuv_same_as_the_plain_conversion_on_odd_sizes_and_strides() {
        for (w, h, ys, uvs) in [
            (7u32, 5u32, 9usize, 6usize),
            (8, 6, 8, 4),
            (1, 1, 3, 2),
            (33, 2, 40, 19),
        ] {
            let (wu, hu) = (w as usize, h as usize);
            let y: Vec<u8> = (0..ys * hu).map(|i| (i * 37 + 11) as u8).collect();
            let n = uvs * hu.div_ceil(2);
            let u: Vec<u8> = (0..n).map(|i| (i * 53 + 7) as u8).collect();
            let v: Vec<u8> = (0..n).map(|i| (i * 29 + 200) as u8).collect();
            let f = Yuv420 {
                width: w,
                height: h,
                y: &y,
                u: &u,
                v: &v,
                y_stride: ys,
                uv_stride: uvs,
            };
            assert_eq!(yuv420(&f).unwrap().px, yuv_plain(&f), "{wu}x{hu}");
        }
    }

    #[test]
    fn yuv_grey_red_and_bounds() {
        // 4x2: Y 16 (black) left half, 235 (white) right half; neutral chroma
        let y = [16u8, 16, 235, 235, 16, 16, 235, 235];
        let (u, v) = ([128u8, 128], [128u8, 128]);
        let f = Yuv420 {
            width: 4,
            height: 2,
            y: &y,
            u: &u,
            v: &v,
            y_stride: 4,
            uv_stride: 2,
        };
        let p = yuv420(&f).unwrap();
        assert_eq!(p.px[0], Px([0, 0, 0, 255]));
        assert_eq!(p.px[3], Px([255, 255, 255, 255]));
        // red: Y 81, U 90, V 240 (BT.601)
        let f = Yuv420 {
            width: 2,
            height: 2,
            y: &[81, 81, 81, 81],
            u: &[90],
            v: &[240],
            y_stride: 2,
            uv_stride: 1,
        };
        let p = yuv420(&f).unwrap();
        assert!(
            p.px[0].0[0] > 240 && p.px[0].0[1] < 15 && p.px[0].0[2] < 15,
            "{:?}",
            p.px[0]
        );
        // planes too small: refused, never read past
        let f = Yuv420 {
            width: 4,
            height: 4,
            y: &y,
            u: &u,
            v: &v,
            y_stride: 4,
            uv_stride: 2,
        };
        assert!(yuv420(&f).is_err());
    }

    #[test]
    fn raw_screencap_owned_matches() {
        for format in [1u32, 2, 5] {
            for header in [12usize, 16] {
                let mut d = Vec::new();
                for v in [3u32, 2, format, 0][..header / 4].iter() {
                    d.extend_from_slice(&v.to_le_bytes());
                }
                d.extend((0..24).map(|i| (i * 9 + 1) as u8));
                let a = screencap_raw(&d).unwrap();
                let b = screencap_raw_owned(d).unwrap();
                assert_eq!(a, b, "format {format} header {header}");
            }
        }
        // a format that is converted, a bad length
        let mut d = Vec::new();
        for v in [1u32, 1, 4, 0] {
            d.extend_from_slice(&v.to_le_bytes());
        }
        d.extend_from_slice(&[0, 0xf8]);
        assert_eq!(
            screencap_raw_owned(d.clone()).unwrap(),
            screencap_raw(&d).unwrap()
        );
        assert!(screencap_raw_owned(d[..13].to_vec()).is_err());
    }

    #[test]
    fn raw_screencap_formats() {
        let mut d = Vec::new();
        for v in [2u32, 1, 1, 0] {
            d.extend_from_slice(&v.to_le_bytes());
        }
        d.extend_from_slice(&[1, 2, 3, 0, 4, 5, 6, 0]);
        let p = screencap_raw(&d).unwrap();
        assert_eq!(p.px, vec![Px([1, 2, 3, 255]), Px([4, 5, 6, 255])]);
        // the old 12-byte header, BGRA
        let mut d = Vec::new();
        for v in [1u32, 1, 5] {
            d.extend_from_slice(&v.to_le_bytes());
        }
        d.extend_from_slice(&[1, 2, 3, 9]);
        assert_eq!(screencap_raw(&d).unwrap().px, vec![Px([3, 2, 1, 255])]);
        // RGB 565: pure red
        let mut d = Vec::new();
        for v in [1u32, 1, 4] {
            d.extend_from_slice(&v.to_le_bytes());
        }
        d.extend_from_slice(&0xf800u16.to_le_bytes());
        assert_eq!(screencap_raw(&d).unwrap().px, vec![Px([255, 0, 0, 255])]);
        // lengths that do not fit, odd formats, huge sizes
        assert!(screencap_raw(&d[..13]).is_err());
        let mut bad = d.clone();
        bad[8] = 9;
        assert!(screencap_raw(&bad).is_err());
        let mut huge = Vec::new();
        for v in [100_000u32, 100_000, 1] {
            huge.extend_from_slice(&v.to_le_bytes());
        }
        assert!(screencap_raw(&huge).is_err());
    }

    #[test]
    fn fit_averages_blocks() {
        let mut p = Pic::black(4, 2).unwrap();
        p.px[0] = Px([255, 255, 255, 255]);
        p.px[1] = Px([255, 255, 255, 255]);
        let s = fit(p.clone(), 2);
        assert_eq!((s.width, s.height), (2, 1));
        assert_eq!(s.px[0], Px([128, 128, 128, 255]));
        assert_eq!(s.px[1], Px([0, 0, 0, 255]));
        assert_eq!(fit(p.clone(), 4), p);
        // wider than tall by more than a block: no row past the end
        let wide = Pic::black(6000, 2).unwrap();
        let s = fit(wide, 2048);
        assert_eq!((s.width, s.height), (2000, 1));
    }

    #[test]
    fn changed_rows_band() {
        let a = Pic::black(3, 5).unwrap();
        let mut b = a.clone();
        assert_eq!(changed_rows(&a, &b), Change::None);
        b.px[3 + 2] = Px([1, 1, 1, 255]);
        b.px[3 * 3] = Px([1, 1, 1, 255]);
        assert_eq!(changed_rows(&a, &b), Change::Rows(1, 4));
        assert_eq!(changed_rows(&a, &Pic::black(5, 3).unwrap()), Change::Size);
    }
}
