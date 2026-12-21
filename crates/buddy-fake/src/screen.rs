//! A bench screen: pictures of a phone's screen that say which one they
//! are, for the stream benchmark (examples/bench_stream.rs) and the media
//! tests. Each picture carries its number in a row of black and white
//! cells along the top (cells a sixth of the width high, so a JPEG, a
//! scaled picture or the H.264 test stream keeps them readable); the rest
//! is a still, made-up app screen (bars of "text", a few coloured tiles).
//!
//! The fake stamps the time a picture leaves it ([`BenchScreen::stamp`]);
//! the benchmark reads the number back from what the window shows and so
//! measures the time from the phone to the display.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use buddy_media::Rgba;

/// Encoded pictures, one per number.
pub type Encoded = Arc<Vec<Vec<u8>>>;

/// Cells across the top row: a white and a black marker, then the bits.
pub const CELLS: u32 = 16;
const BITS: u32 = 8;

pub struct BenchScreen {
    /// The display's size (what `screencap` gives).
    pub width: u32,
    pub height: u32,
    /// Distinct pictures, used in turn (at most 256).
    pub count: usize,
    next: AtomicUsize,
    sent: Mutex<Vec<Option<Instant>>>,
    /// Since when the screen shows a touch (the last cell white): the
    /// fake's input sets it, the benchmark clears it (tap-to-photon).
    touched: Mutex<Option<Instant>>,
    /// Encoded pictures by (kind, width, height): made once.
    cache: Mutex<HashMap<(u8, u32, u32), Encoded>>,
}

impl std::fmt::Debug for BenchScreen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "BenchScreen({}x{}, {})",
            self.width, self.height, self.count
        )
    }
}

/// The pictures just made were picture-sized buffers: glibc keeps their
/// pages in the arenas of the threads that made them. A benchmark that runs
/// the fake phone in its own process would count them as the program's
/// memory; they go back to the system here.
fn give_back_heap() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: malloc_trim only releases free memory; it takes no pointer
    unsafe {
        libc::malloc_trim(0);
    }
}

impl BenchScreen {
    pub fn new(width: u32, height: u32, count: usize) -> Arc<BenchScreen> {
        let count = count.clamp(2, 1 << BITS);
        Arc::new(BenchScreen {
            width,
            height,
            count,
            next: AtomicUsize::new(0),
            sent: Mutex::new(vec![None; count]),
            touched: Mutex::new(None),
            cache: Mutex::new(HashMap::new()),
        })
    }

    /// The bytes of the encoded pictures held so far (the fake phone's own
    /// memory, for a benchmark that runs it in its process).
    pub fn cached_bytes(&self) -> usize {
        self.cache
            .lock()
            .map(|c| {
                c.values()
                    .map(|e| e.iter().map(Vec::len).sum::<usize>())
                    .sum()
            })
            .unwrap_or(0)
    }

    /// The next picture's number (in turn).
    pub fn next_index(&self) -> usize {
        self.next.fetch_add(1, Ordering::Relaxed) % self.count
    }

    /// Picture `index` leaves the phone now.
    pub fn stamp(&self, index: usize) {
        if let Some(s) = self.sent.lock().unwrap().get_mut(index) {
            *s = Some(Instant::now());
        }
    }

    /// When picture `index` last left the phone.
    pub fn sent_at(&self, index: usize) -> Option<Instant> {
        self.sent.lock().unwrap().get(index).copied().flatten()
    }

    /// Input reached the phone: its pictures show the touch from now on.
    pub fn touch(&self) {
        let mut t = self.touched.lock().unwrap();
        if t.is_none() {
            *t = Some(Instant::now());
        }
    }

    /// The touch shown no more (the benchmark, before its next tap).
    pub fn untouch(&self) {
        *self.touched.lock().unwrap() = None;
    }

    pub fn touched(&self) -> bool {
        self.touched.lock().unwrap().is_some()
    }

    /// Picture `index` at `w` x `h` (RGBA, opaque), as the screen is now
    /// (touched or not).
    pub fn picture(&self, index: usize, w: u32, h: u32) -> Rgba {
        self.picture_as(index, w, h, self.touched())
    }

    pub fn picture_as(&self, index: usize, w: u32, h: u32, touched: bool) -> Rgba {
        let mut px = vec![0u8; (w * h * 4) as usize];
        paint_app(&mut px, w, h);
        paint_index(&mut px, w, h, index, touched);
        Rgba {
            width: w,
            height: h,
            pixels: px,
        }
    }

    /// Every picture encoded by `enc` at `w` x `h`, made once and kept
    /// (`kind` tells encodings apart), as the screen is now (touched or not).
    pub fn encoded(
        &self,
        kind: u8,
        w: u32,
        h: u32,
        enc: impl Fn(&Rgba) -> Vec<u8>,
    ) -> Arc<Vec<Vec<u8>>> {
        // (one picture at a time: the raw ones are not all held at once)
        self.cached(kind, w, h, |t| {
            (0..self.count)
                .map(|i| enc(&self.picture_as(i, w, h, t)))
                .collect()
        })
    }

    /// As [`Self::encoded`], the encoder given all pictures at once (the
    /// H.264 deltas: each from the one before).
    pub fn encoded_all(
        &self,
        kind: u8,
        w: u32,
        h: u32,
        enc: impl Fn(&[Rgba]) -> Vec<Vec<u8>>,
    ) -> Arc<Vec<Vec<u8>>> {
        self.cached(kind, w, h, |t| {
            let pics: Vec<Rgba> = (0..self.count)
                .map(|i| self.picture_as(i, w, h, t))
                .collect();
            enc(&pics)
        })
    }

    fn cached(
        &self,
        kind: u8,
        w: u32,
        h: u32,
        make: impl FnOnce(bool) -> Vec<Vec<u8>>,
    ) -> Arc<Vec<Vec<u8>>> {
        let t = self.touched();
        let kind = kind | if t { 0x80 } else { 0 };
        if let Some(c) = self.cache.lock().unwrap().get(&(kind, w, h)) {
            return c.clone();
        }
        let all = Arc::new(make(t));
        give_back_heap();
        self.cache.lock().unwrap().insert((kind, w, h), all.clone());
        all
    }

    /// `screencap`'s raw output of picture `index` at the display's size:
    /// the still part made once, the number painted in per request (a copy
    /// of a phone screen's bytes, as a phone would send).
    pub fn raw(&self, index: usize) -> Vec<u8> {
        let (w, h) = (self.width, self.height);
        let base = self.encoded_all(5, w, h, |_| {
            let mut px = vec![0u8; (w * h * 4) as usize];
            paint_app(&mut px, w, h);
            vec![screencap_raw(&Rgba {
                width: w,
                height: h,
                pixels: px,
            })]
        });
        let mut out = base[0].clone();
        paint_index(&mut out[16..], w, h, index, self.touched());
        out
    }

    /// The H.264 test stream of the screen now: (key frames, deltas).
    pub fn h264(&self, w: u32, h: u32) -> (Encoded, Encoded) {
        let keys = self.encoded(3, w, h, |p| {
            crate::h264::TestEncoder::new(w, h).encode(p, true).0
        });
        let deltas = self.encoded_all(4, w, h, |pics| crate::h264::TestStream::new(pics).deltas);
        (keys, deltas)
    }

    /// The height of the band the number is in (the rest never changes).
    pub fn band(w: u32) -> u32 {
        (w / CELLS).max(1)
    }

    /// The number a picture shows, read with `luma(x, y)`; None when the
    /// markers are not there (not a bench picture).
    pub fn read_index(w: u32, h: u32, luma: impl Fn(u32, u32) -> u8) -> Option<usize> {
        let cell = Self::band(w);
        if h < cell || w < CELLS {
            return None;
        }
        let at = |i: u32| luma(i * cell + cell / 2, cell / 2) > 128;
        if !at(0) || at(1) {
            return None;
        }
        let mut n = 0usize;
        for b in 0..BITS {
            if at(2 + b) {
                n |= 1 << b;
            }
        }
        Some(n)
    }

    /// Whether a picture shows the touch (read as [`Self::read_index`]).
    pub fn read_touched(w: u32, h: u32, luma: impl Fn(u32, u32) -> u8) -> bool {
        let cell = Self::band(w);
        h >= cell && luma((CELLS - 1) * cell + cell / 2, cell / 2) > 128
    }
}

/// A still app screen: a light ground, a title bar, rows of grey "text"
/// bars of varying length, coloured tiles.
fn paint_app(px: &mut [u8], w: u32, h: u32) {
    let put = |px: &mut [u8], x: u32, y: u32, c: [u8; 3]| {
        let i = ((y * w + x) * 4) as usize;
        px[i..i + 4].copy_from_slice(&[c[0], c[1], c[2], 255]);
    };
    let unit = (w / 40).max(1);
    for y in 0..h {
        let row = y / (unit * 3);
        let in_bar = (y % (unit * 3)) < unit * 2;
        for x in 0..w {
            let mut c = [246u8, 246, 250];
            if y < h / 12 {
                c = [33, 90, 160];
            } else if (row % 7 == 3) && x > w / 10 && x < w - w / 10 {
                // a tile
                let t = (x / (w / 5).max(1)) as u8;
                c = [60 + t * 35, 140, 200 - t * 30];
            } else if in_bar && x > w / 16 {
                // a "line of text": its length from the row
                let len = w / 3 + (row * 977 % (w / 2).max(1));
                if x < w / 16 + len && !(x / unit).is_multiple_of(9) {
                    c = [70, 70, 78];
                }
            }
            put(px, x, y, c);
        }
    }
}

fn paint_index(px: &mut [u8], w: u32, h: u32, index: usize, touched: bool) {
    let cell = BenchScreen::band(w);
    for y in 0..cell.min(h) {
        for x in 0..(cell * CELLS).min(w) {
            let i = x / cell;
            let white = match i {
                0 => true,
                1 => false,
                b if b < 2 + BITS => index >> (b - 2) & 1 == 1,
                b if b == CELLS - 1 => touched,
                _ => i.is_multiple_of(2),
            };
            let v = if white { 255 } else { 0 };
            let at = ((y * w + x) * 4) as usize;
            px[at..at + 4].copy_from_slice(&[v, v, v, 255]);
        }
    }
}

/// Microseconds on the fake phone's clock (the companion's `pts_us` and
/// `screen.clock`, the helper's PONG).
pub fn now_us() -> u64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_micros() as u64 + 1_000_000
}

/// The stream's size for a display (the companion's rule): the longer side
/// at most `max` (0: as it is), both sides even.
pub fn stream_size(w: u32, h: u32, max: u32) -> (u32, u32) {
    let long = w.max(h);
    let (w, h) = if max == 0 || long <= max {
        (w, h)
    } else {
        (
            (w as u64 * max as u64 / long as u64) as u32,
            (h as u64 * max as u64 / long as u64) as u32,
        )
    };
    ((w & !1).max(2), (h & !1).max(2))
}

/// `screencap`'s raw output (Android 9+: width, height, format 1 =
/// RGBA_8888, colour space 0, then the pixels).
pub fn screencap_raw(pic: &Rgba) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + pic.pixels.len());
    for v in [pic.width, pic.height, 1, 0] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&pic.pixels);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_say_their_number_also_as_jpeg() {
        let s = BenchScreen::new(1080, 2400, 64);
        for i in [0usize, 1, 37, 63] {
            let p = s.picture(i, 576, 1280);
            let luma = |x: u32, y: u32| p.pixels[((y * 576 + x) * 4) as usize];
            assert_eq!(BenchScreen::read_index(576, 1280, luma), Some(i));
            let jpeg = buddy_media::encode_jpeg(&p, 60).unwrap();
            let back = buddy_media::JpegDecoder.decode_frame(&jpeg).unwrap();
            let luma = |x: u32, y: u32| back.pixels[((y * 576 + x) * 4) as usize];
            assert_eq!(BenchScreen::read_index(576, 1280, luma), Some(i));
        }
        let plain = vec![128u8; 64 * 64 * 4];
        assert_eq!(
            BenchScreen::read_index(64, 64, |x, y| plain[((y * 64 + x) * 4) as usize]),
            None
        );
    }
}
