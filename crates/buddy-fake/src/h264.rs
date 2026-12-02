//! A tiny H.264 test stream, made here (licence-clean: our own code and
//! our own pictures): Constrained Baseline, CAVLC, every coded macroblock
//! I_PCM (the samples as they are), every unchanged one P_Skip. A key
//! frame (IDR) codes every macroblock; a P frame only those that changed
//! since the last frame - a still screen with a ticking corner, as a phone
//! mostly is. Any H.264 decoder decodes it (OpenH264 too); [`TestDecoder`]
//! decodes exactly this subset, for the tests and the benchmark where
//! Cisco's binary is not at hand.
//!
//! Annex B byte stream: start code 00 00 00 01, emulation prevention.

use buddy_media::pic::{Pic, Yuv420};
use buddy_media::{Codec, FrameDecoder, Rgba};

/// A 4:2:0 picture (BT.601 limited range), sized in whole macroblocks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Yuv {
    pub width: u32,
    pub height: u32,
    /// Padded to whole macroblocks.
    pub mb_w: u32,
    pub mb_h: u32,
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
}

impl Yuv {
    fn stride(&self) -> usize {
        self.mb_w as usize * 16
    }

    /// From RGBA (edges repeated into the padding).
    pub fn from_rgba(p: &Rgba) -> Yuv {
        let (w, h) = (p.width as usize, p.height as usize);
        let (mb_w, mb_h) = (w.div_ceil(16), h.div_ceil(16));
        let (sw, sh) = (mb_w * 16, mb_h * 16);
        let mut y = vec![0u8; sw * sh];
        let mut u = vec![0u8; sw * sh / 4];
        let mut v = vec![0u8; sw * sh / 4];
        let px = |x: usize, yy: usize| {
            let i = (yy.min(h - 1) * w + x.min(w - 1)) * 4;
            (
                p.pixels[i] as i32,
                p.pixels[i + 1] as i32,
                p.pixels[i + 2] as i32,
            )
        };
        for yy in 0..sh {
            for x in 0..sw {
                let (r, g, b) = px(x, yy);
                y[yy * sw + x] =
                    (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16).clamp(1, 255) as u8;
            }
        }
        for cy in 0..sh / 2 {
            for cx in 0..sw / 2 {
                let (mut r, mut g, mut b) = (0, 0, 0);
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let c = px(cx * 2 + dx, cy * 2 + dy);
                    r += c.0;
                    g += c.1;
                    b += c.2;
                }
                let (r, g, b) = (r / 4, g / 4, b / 4);
                u[cy * sw / 2 + cx] =
                    (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128).clamp(1, 255) as u8;
                v[cy * sw / 2 + cx] =
                    (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128).clamp(1, 255) as u8;
            }
        }
        Yuv {
            width: p.width,
            height: p.height,
            mb_w: mb_w as u32,
            mb_h: mb_h as u32,
            y,
            u,
            v,
        }
    }

    fn mb_equal(&self, o: &Yuv, mx: usize, my: usize) -> bool {
        let s = self.stride();
        for r in 0..16 {
            let a = (my * 16 + r) * s + mx * 16;
            if self.y[a..a + 16] != o.y[a..a + 16] {
                return false;
            }
        }
        for r in 0..8 {
            let a = (my * 8 + r) * s / 2 + mx * 8;
            if self.u[a..a + 8] != o.u[a..a + 8] || self.v[a..a + 8] != o.v[a..a + 8] {
                return false;
            }
        }
        true
    }
}

// --- bits ---

#[derive(Default)]
struct BitWriter {
    out: Vec<u8>,
    cur: u32,
    n: u32,
}

impl BitWriter {
    fn u(&mut self, bits: u32, v: u32) {
        for i in (0..bits).rev() {
            self.cur = (self.cur << 1) | ((v >> i) & 1);
            self.n += 1;
            if self.n == 8 {
                self.out.push(self.cur as u8);
                self.cur = 0;
                self.n = 0;
            }
        }
    }

    fn ue(&mut self, v: u32) {
        let v1 = v as u64 + 1;
        let len = 64 - v1.leading_zeros();
        self.u(len - 1, 0);
        self.u(len, v1 as u32);
    }

    fn se(&mut self, v: i32) {
        self.ue(if v > 0 {
            (2 * v - 1) as u32
        } else {
            (-2 * v) as u32
        });
    }

    fn align_zero(&mut self) {
        while self.n != 0 {
            self.u(1, 0);
        }
    }

    fn bytes(&mut self, b: &[u8]) {
        debug_assert_eq!(self.n, 0);
        self.out.extend_from_slice(b);
    }

    fn trailing(mut self) -> Vec<u8> {
        self.u(1, 1);
        self.align_zero();
        self.out
    }
}

/// A NAL unit with its start code, emulation prevention applied.
fn nal(ref_idc: u8, kind: u8, rbsp: &[u8]) -> Vec<u8> {
    let mut out = vec![0, 0, 0, 1, (ref_idc << 5) | kind];
    let mut zeros = 0;
    for &b in rbsp {
        if zeros >= 2 && b <= 3 {
            out.push(3);
            zeros = 0;
        }
        out.push(b);
        zeros = if b == 0 { zeros + 1 } else { 0 };
    }
    out
}

/// The encoder of the test stream.
pub struct TestEncoder {
    width: u32,
    height: u32,
    last: Option<Yuv>,
    frame_num: u32,
    idr_id: u32,
}

impl TestEncoder {
    pub fn new(width: u32, height: u32) -> TestEncoder {
        TestEncoder {
            width,
            height,
            last: None,
            frame_num: 0,
            idr_id: 0,
        }
    }

    /// SPS and PPS (what a MEDIA "config" frame carries).
    pub fn config(&self) -> Vec<u8> {
        let (mb_w, mb_h) = (self.width.div_ceil(16), self.height.div_ceil(16));
        let mut s = BitWriter::default();
        s.u(8, 66); // profile_idc: Baseline
        s.u(8, 0xc0); // constraint_set0 and 1: Constrained Baseline
        s.u(8, 51); // level_idc 5.1
        s.ue(0); // seq_parameter_set_id
        s.ue(0); // log2_max_frame_num_minus4: frame_num has 4 bits
        s.ue(2); // pic_order_cnt_type 2
        s.ue(1); // max_num_ref_frames
        s.u(1, 0); // gaps_in_frame_num_value_allowed_flag
        s.ue(mb_w - 1);
        s.ue(mb_h - 1);
        s.u(1, 1); // frame_mbs_only_flag
        s.u(1, 1); // direct_8x8_inference_flag
        let (cr, cb) = (mb_w * 16 - self.width, mb_h * 16 - self.height);
        if cr > 0 || cb > 0 {
            s.u(1, 1); // frame_cropping_flag (units of 2 samples in 4:2:0)
            s.ue(0);
            s.ue(cr / 2);
            s.ue(0);
            s.ue(cb / 2);
        } else {
            s.u(1, 0);
        }
        s.u(1, 0); // vui_parameters_present_flag
        let mut out = nal(3, 7, &s.trailing());
        let mut p = BitWriter::default();
        p.ue(0); // pic_parameter_set_id
        p.ue(0); // seq_parameter_set_id
        p.u(1, 0); // entropy_coding_mode_flag: CAVLC
        p.u(1, 0); // bottom_field_pic_order_in_frame_present_flag
        p.ue(0); // num_slice_groups_minus1
        p.ue(0); // num_ref_idx_l0_default_active_minus1
        p.ue(0); // num_ref_idx_l1_default_active_minus1
        p.u(1, 0); // weighted_pred_flag
        p.u(2, 0); // weighted_bipred_idc
        p.se(0); // pic_init_qp_minus26
        p.se(0); // pic_init_qs_minus26
        p.se(0); // chroma_qp_index_offset
        p.u(1, 1); // deblocking_filter_control_present_flag
        p.u(1, 0); // constrained_intra_pred_flag
        p.u(1, 0); // redundant_pic_cnt_present_flag
        out.extend(nal(3, 8, &p.trailing()));
        out
    }

    /// One picture: a key frame when asked (or the first), else a P frame of
    /// what changed. (Annex B access unit, whether it is a key frame.)
    pub fn encode(&mut self, pic: &Rgba, key: bool) -> (Vec<u8>, bool) {
        assert_eq!((pic.width, pic.height), (self.width, self.height));
        let yuv = Yuv::from_rgba(pic);
        let key = key || self.last.is_none();
        let (mb_w, mb_h) = (yuv.mb_w as usize, yuv.mb_h as usize);
        let mut s = BitWriter::default();
        s.ue(0); // first_mb_in_slice
        s.ue(if key { 7 } else { 5 }); // slice_type: I or P (all slices)
        s.ue(0); // pic_parameter_set_id
        if key {
            self.frame_num = 0;
        } else {
            self.frame_num = (self.frame_num + 1) % 16;
        }
        s.u(4, self.frame_num);
        if key {
            s.ue(self.idr_id % 65536); // idr_pic_id
            self.idr_id += 1;
        } else {
            s.u(1, 0); // num_ref_idx_active_override_flag
            s.u(1, 0); // ref_pic_list_modification_flag_l0
        }
        if key {
            s.u(1, 0); // no_output_of_prior_pics_flag
            s.u(1, 0); // long_term_reference_flag
        } else {
            s.u(1, 0); // adaptive_ref_pic_marking_mode_flag
        }
        s.se(0); // slice_qp_delta
        s.ue(1); // disable_deblocking_filter_idc: off (the samples stay)
        let mut skip = 0u32;
        for my in 0..mb_h {
            for mx in 0..mb_w {
                let same = !key && self.last.as_ref().is_some_and(|l| l.mb_equal(&yuv, mx, my));
                if same {
                    skip += 1;
                    continue;
                }
                if !key {
                    s.ue(skip);
                    skip = 0;
                    s.ue(30); // mb_type I_PCM in a P slice (5 + 25)
                } else {
                    s.ue(25); // I_PCM
                }
                s.align_zero(); // pcm_alignment_zero_bit
                let st = yuv.stride();
                for r in 0..16 {
                    let a = (my * 16 + r) * st + mx * 16;
                    s.bytes(&yuv.y[a..a + 16]);
                }
                for plane in [&yuv.u, &yuv.v] {
                    for r in 0..8 {
                        let a = (my * 8 + r) * st / 2 + mx * 8;
                        s.bytes(&plane[a..a + 8]);
                    }
                }
            }
        }
        if skip > 0 {
            s.ue(skip);
        }
        self.last = Some(yuv);
        let au = if key {
            nal(3, 5, &s.trailing())
        } else {
            nal(2, 1, &s.trailing())
        };
        (au, key)
    }
}

/// A stream of pictures that cycle (the bench screen's): every picture as
/// a key frame, and as a P frame from the picture before it (the first
/// from the last), so a sender can go round and start anywhere.
pub struct TestStream {
    pub config: Vec<u8>,
    pub keys: Vec<Vec<u8>>,
    pub deltas: Vec<Vec<u8>>,
}

impl TestStream {
    pub fn new(pics: &[Rgba]) -> TestStream {
        let (w, h) = (pics[0].width, pics[0].height);
        let mut e = TestEncoder::new(w, h);
        let config = e.config();
        let keys = pics.iter().map(|p| e.encode(p, true).0).collect();
        let n = pics.len();
        let mut deltas = vec![Vec::new(); n];
        e.encode(&pics[n - 1], true);
        for (i, p) in pics.iter().enumerate() {
            deltas[i] = e.encode(p, false).0;
        }
        TestStream {
            config,
            keys,
            deltas,
        }
    }
}

/// A P frame of [`TestEncoder`] with its frame_num set to `n` (mod 16):
/// what a sender does that starts the deltas anywhere. (frame_num is bits
/// 7..10 of the slice's first bytes - ue(0), ue(5), ue(0) before it - and
/// both bytes keep a one bit, so no emulation prevention changes.)
pub fn with_frame_num(delta: &[u8], n: u32) -> Vec<u8> {
    let mut out = delta.to_vec();
    if out.len() > 7 && out[..4] == [0, 0, 0, 1] && out[4] & 0x1f == 1 {
        let n = (n % 16) as u8;
        out[5] = (out[5] & 0xfe) | (n >> 3);
        out[6] = (out[6] & 0x1f) | ((n & 7) << 5);
    }
    out
}

// --- the test decoder ---

struct BitReader<'a> {
    d: &'a [u8],
    pos: usize,
}

impl BitReader<'_> {
    fn u(&mut self, n: u32) -> Result<u32, String> {
        let mut v = 0u32;
        for _ in 0..n {
            let b = *self
                .d
                .get(self.pos / 8)
                .ok_or("H.264 test: the data ends early")?;
            v = (v << 1) | ((b >> (7 - self.pos % 8)) & 1) as u32;
            self.pos += 1;
        }
        Ok(v)
    }

    fn ue(&mut self) -> Result<u32, String> {
        let mut zeros = 0;
        while self.u(1)? == 0 {
            zeros += 1;
            if zeros > 31 {
                return Err("H.264 test: a bad code".into());
            }
        }
        Ok(((1u64 << zeros) - 1 + self.u(zeros)? as u64) as u32)
    }

    fn se(&mut self) -> Result<i32, String> {
        let v = self.ue()? as i64;
        Ok(if v % 2 == 1 { (v + 1) / 2 } else { -v / 2 } as i32)
    }

    fn align(&mut self) {
        self.pos = self.pos.div_ceil(8) * 8;
    }

    fn bytes(&mut self, n: usize) -> Result<&[u8], String> {
        let at = self.pos / 8;
        let b = self
            .d
            .get(at..at + n)
            .ok_or("H.264 test: the data ends early")?;
        self.pos += n * 8;
        Ok(b)
    }

    /// more_rbsp_data(): anything before the stop bit.
    fn more(&self) -> bool {
        let last = self.d.iter().rposition(|&b| b != 0);
        let Some(last) = last else { return false };
        let stop = last * 8 + 7 - self.d[last].trailing_zeros() as usize;
        self.pos < stop
    }
}

/// The NAL units of an Annex B stream, emulation prevention removed.
pub fn nal_units(data: &[u8]) -> Vec<(u8, Vec<u8>)> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut out = Vec::new();
    for (k, &s) in starts.iter().enumerate() {
        let mut end = starts.get(k + 1).map(|&n| n - 3).unwrap_or(data.len());
        while end > s && data[end - 1] == 0 {
            end -= 1;
        }
        if end <= s {
            continue;
        }
        let mut rbsp = Vec::with_capacity(end - s);
        let mut zeros = 0;
        for &b in &data[s + 1..end] {
            if zeros >= 2 && b == 3 {
                zeros = 0;
                continue;
            }
            rbsp.push(b);
            zeros = if b == 0 { zeros + 1 } else { 0 };
        }
        out.push((data[s] & 0x1f, rbsp));
    }
    out
}

/// Decodes [`TestEncoder`]'s streams (and nothing else).
#[derive(Default)]
pub struct TestDecoder {
    size: Option<(u32, u32, u32, u32)>,
    frame: Option<Yuv>,
}

impl FrameDecoder for TestDecoder {
    fn codec(&self) -> Codec {
        Codec::H264
    }

    fn decode(&mut self, data: &[u8], _key: bool, want: bool) -> Result<Option<Pic>, String> {
        let mut shown = false;
        for (kind, rbsp) in nal_units(data) {
            match kind {
                7 => self.sps(&rbsp)?,
                8 => {}
                1 | 5 => {
                    self.slice(&rbsp, kind == 5)?;
                    shown = true;
                }
                _ => {}
            }
        }
        if !shown || !want {
            return Ok(None);
        }
        let f = self.frame.as_ref().ok_or("H.264 test: no picture")?;
        let st = f.stride();
        buddy_media::pic::yuv420(&Yuv420 {
            width: f.width,
            height: f.height,
            y: &f.y,
            u: &f.u,
            v: &f.v,
            y_stride: st,
            uv_stride: st / 2,
        })
        .map(Some)
    }
}

impl TestDecoder {
    fn sps(&mut self, d: &[u8]) -> Result<(), String> {
        let mut r = BitReader { d, pos: 0 };
        if r.u(8)? != 66 {
            return Err("H.264 test: not the test stream's profile".into());
        }
        r.u(16)?;
        r.ue()?;
        if r.ue()? != 0 || r.ue()? != 2 {
            return Err("H.264 test: not the test stream's SPS".into());
        }
        r.ue()?;
        r.u(1)?;
        let (mb_w, mb_h) = (r.ue()? + 1, r.ue()? + 1);
        if mb_w > 512 || mb_h > 512 {
            return Err("H.264 test: too large".into());
        }
        r.u(2)?;
        let (mut w, mut h) = (mb_w * 16, mb_h * 16);
        if r.u(1)? == 1 {
            let (_l, right, _t, bottom) = (r.ue()?, r.ue()?, r.ue()?, r.ue()?);
            w = w.saturating_sub(right * 2);
            h = h.saturating_sub(bottom * 2);
        }
        self.size = Some((w.max(2), h.max(2), mb_w, mb_h));
        Ok(())
    }

    fn slice(&mut self, d: &[u8], idr: bool) -> Result<(), String> {
        let (w, h, mb_w, mb_h) = self.size.ok_or("H.264 test: a slice before its SPS")?;
        let mut r = BitReader { d, pos: 0 };
        if r.ue()? != 0 {
            return Err("H.264 test: one slice a picture".into());
        }
        let ty = r.ue()? % 5;
        r.ue()?;
        r.u(4)?;
        if idr {
            r.ue()?;
        } else {
            r.u(2)?;
        }
        r.u(if idr { 2 } else { 1 })?;
        r.se()?;
        r.ue()?;
        if idr
            || self
                .frame
                .as_ref()
                .is_none_or(|f| (f.mb_w, f.mb_h) != (mb_w, mb_h))
        {
            if !idr {
                return Err("H.264 test: a P frame without its reference".into());
            }
            let n = (mb_w * 16 * mb_h * 16) as usize;
            self.frame = Some(Yuv {
                width: w,
                height: h,
                mb_w,
                mb_h,
                y: vec![0; n],
                u: vec![128; n / 4],
                v: vec![128; n / 4],
            });
        }
        let f = self.frame.as_mut().unwrap();
        (f.width, f.height) = (w, h);
        let st = f.stride();
        let total = (mb_w * mb_h) as usize;
        let mut mb = 0usize;
        while mb < total {
            if ty == 0 {
                mb += r.ue()? as usize;
                if mb >= total || !r.more() {
                    break;
                }
            }
            let t = r.ue()?;
            if (ty == 2 && t != 25) || (ty == 0 && t != 30) {
                return Err("H.264 test: not an I_PCM macroblock".into());
            }
            r.align();
            let (mx, my) = (mb % mb_w as usize, mb / mb_w as usize);
            for row in 0..16 {
                let a = (my * 16 + row) * st + mx * 16;
                f.y[a..a + 16].copy_from_slice(r.bytes(16)?);
            }
            for plane in [&mut f.u, &mut f.v] {
                for row in 0..8 {
                    let a = (my * 8 + row) * st / 2 + mx * 8;
                    plane[a..a + 8].copy_from_slice(r.bytes(8)?);
                }
            }
            mb += 1;
            if !r.more() {
                break;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pic(w: u32, h: u32, shade: u8, corner: u8) -> Rgba {
        let mut px = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let c = if x < 16 && y < 16 { corner } else { shade };
                px.extend_from_slice(&[c, c / 2, 255 - c, 255]);
            }
        }
        Rgba {
            width: w,
            height: h,
            pixels: px,
        }
    }

    #[test]
    fn key_and_p_frames_round_trip() {
        let (w, h) = (50, 34); // not whole macroblocks: cropped
        let mut e = TestEncoder::new(w, h);
        let mut d = TestDecoder::default();
        assert!(d.decode(&e.config(), true, true).unwrap().is_none());
        let (k, key) = e.encode(&pic(w, h, 100, 100), false);
        assert!(key);
        let a = d.decode(&k, true, true).unwrap().unwrap();
        assert_eq!((a.width, a.height), (w, h));
        // only the corner changes: a small P frame
        let (p, key) = e.encode(&pic(w, h, 100, 200), false);
        assert!(!key && p.len() < k.len() / 4, "{} vs {}", p.len(), k.len());
        let b = d.decode(&p, false, true).unwrap().unwrap();
        assert_ne!(a.px[0], b.px[0]);
        assert_eq!(a.px[(20 * w + 40) as usize], b.px[(20 * w + 40) as usize]);
        // nothing changed: a frame of skips
        let (s, _) = e.encode(&pic(w, h, 100, 200), false);
        assert!(s.len() < 16);
        assert_eq!(d.decode(&s, false, true).unwrap().unwrap(), b);
        // a P frame to a fresh decoder: refused (it waits for a key frame)
        let mut fresh = TestDecoder::default();
        fresh.decode(&e.config(), true, true).unwrap();
        assert!(fresh.decode(&p, false, true).is_err());
    }

    #[test]
    fn a_cycling_stream_starts_anywhere() {
        let pics: Vec<Rgba> = (0..4).map(|i| pic(48, 32, 100, 40 + i * 50)).collect();
        let st = TestStream::new(&pics);
        let mut d = TestDecoder::default();
        d.decode(&st.config, true, true).unwrap();
        // start at 2, go round twice
        let first = d.decode(&st.keys[2], true, true).unwrap().unwrap();
        let mut want = TestDecoder::default();
        want.decode(&st.config, true, true).unwrap();
        assert_eq!(
            want.decode(&st.keys[2], true, true).unwrap().unwrap(),
            first
        );
        for (n, i) in [3usize, 0, 1, 2, 3, 0].into_iter().enumerate() {
            let p = with_frame_num(&st.deltas[i], n as u32 + 1);
            let got = d.decode(&p, false, true).unwrap().unwrap();
            let mut k = TestDecoder::default();
            k.decode(&st.config, true, true).unwrap();
            assert_eq!(
                got,
                k.decode(&st.keys[i], true, true).unwrap().unwrap(),
                "step {n}"
            );
        }
        // frame_num lands where the decoder reads it
        let p = with_frame_num(&st.deltas[1], 13);
        let rbsp = &nal_units(&p)[0].1;
        let mut r = BitReader { d: rbsp, pos: 0 };
        r.ue().unwrap();
        r.ue().unwrap();
        r.ue().unwrap();
        assert_eq!(r.u(4).unwrap(), 13);
    }

    #[test]
    fn emulation_prevention_round_trips() {
        let rbsp = [0u8, 0, 1, 0, 0, 0, 0, 3, 7];
        let n = nal(3, 5, &rbsp);
        let back = nal_units(&n);
        assert_eq!(back, vec![(5, rbsp.to_vec())]);
    }
}
