//! The live view's media pipeline (design "concurrency architecture",
//! section 9.2): whatever brings the phone's pictures - the companion's
//! stream (JPEG or H.264), the ADB fast mode's helper (H.264), `screencap`
//! over ADB (raw or PNG) - puts its frames into a small queue that never
//! waits (buddy_companion::frame::MediaGate: JPEG and screenshots drop the
//! oldest, H.264 drops to the next key frame); one decoder thread per
//! stream decodes only what will be shown (H.264 decodes every frame but
//! makes a picture of the newest only), straight into the texture's pixel
//! layout, and hands the newest picture to the window through a
//! [`FrameSlot`] - which wakes the window once (the repaint throttle), so
//! the window paints when a picture came and never polls.
//!
//! A picture that is the same as the one before is not handed over at all
//! (a still screen costs no frame and no upload); one that changed in a
//! band of rows carries that band, so the window updates only those rows
//! of its texture.
//!
//! Nothing here touches the disk (a recording is the recorder's, on the
//! user's click) or logs a picture's content.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use buddy_companion::frame::MediaGate;
use buddy_companion::{MediaFrame, MediaType};
use buddy_media::{Codec, FrameDecoder, Pic};
use buddy_rt::{FrameSlot, Repaint, Watch};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};

/// A picture for the view.
#[derive(Clone)]
pub struct ViewFrame {
    pub seq: u64,
    pub image: Arc<egui::ColorImage>,
    /// Only rows `band.0 ..` changed since picture `prev_seq`: the window
    /// that shows that one updates just these rows.
    pub band: Option<(usize, Arc<egui::ColorImage>)>,
    pub prev_seq: u64,
    /// The JPEG it came from (to save, to record), when it was one.
    pub jpeg: Option<Arc<Vec<u8>>>,
    pub size: [u32; 2],
    /// The phone's time of the picture (its stream's clock).
    pub pts_us: u64,
    /// When its bytes were all here; when its picture was ready.
    pub arrived: Instant,
    pub ready: Instant,
    /// The phone's clock as this computer's (when known): the picture's
    /// time here, for the encode-to-display latency.
    pub encoded_at: Option<Instant>,
}

/// What the stream does, for the panel (updated once a second).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StreamStats {
    pub codec: &'static str,
    /// Pictures handed to the window a second.
    pub fps: f32,
    /// Frames decoded a second (H.264: all of them).
    pub decoded_fps: f32,
    /// Pictures the same as the one before (not handed over) a second.
    pub unchanged_fps: f32,
    /// Frames the queue let go (all along).
    pub dropped: u64,
    pub errors: u64,
    /// Milliseconds a picture's decoding took (mean).
    pub decode_ms: f32,
    pub kbps: f32,
    /// From the phone's encoder to a ready picture (mean), when the
    /// phone's clock is known.
    pub latency_ms: Option<f32>,
    /// From a picture's last byte here to its picture ready (mean).
    pub pipeline_ms: f32,
}

/// The phone's media clock on this computer's: one request's middle
/// (NTP-style; the link's round trip is short and even).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhoneClock {
    pub at: Instant,
    pub phone_us: u64,
}

impl PhoneClock {
    pub fn from_round_trip(sent: Instant, received: Instant, phone_us: u64) -> PhoneClock {
        PhoneClock {
            at: sent + received.saturating_duration_since(sent) / 2,
            phone_us,
        }
    }

    /// A phone time as this computer's.
    pub fn local(&self, pts_us: u64) -> Option<Instant> {
        if pts_us >= self.phone_us {
            self.at
                .checked_add(Duration::from_micros(pts_us - self.phone_us))
        } else {
            self.at
                .checked_sub(Duration::from_micros(self.phone_us - pts_us))
        }
    }
}

/// One view's pictures: shared by its producers, its decoder and the
/// window. Lives as long as the view (across reconnects: the last picture
/// stays until a new one is ready).
#[derive(Clone)]
pub struct Media {
    pub slot: FrameSlot<ViewFrame>,
    pub stats: Watch<StreamStats>,
    /// A recording's tap (bounded; full: the recorder is behind, a picture
    /// is let go there - never here).
    pub recorder: Watch<Option<Sender<ViewFrame>>>,
    /// Since when the pictures have been black (a protected screen).
    pub black_since: Watch<Option<Instant>>,
    pub clock: Watch<Option<PhoneClock>>,
    /// H.264 cannot be decoded here (why): no decoder, [`H264_GIVE_UP_KEYS`]
    /// key frames in a row that did not decode, or no picture for
    /// [`H264_GIVE_UP_AFTER`] while frames came. The link goes back to
    /// JPEG (the companion) or ends the fast mode, and says so. Cleared by
    /// a new decoder.
    pub h264_broken: Watch<Option<String>>,
    /// The last inputs' times through the link (the view's "input to
    /// picture" by stage).
    pub input_marks: InputMarks,
    seq: Arc<AtomicU64>,
}

/// One input's way through the link: made (in the window), taken by the
/// link, the look at the window in front done (the guard), the call that
/// injects it on the phone answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputMark {
    pub made: Instant,
    pub began: Instant,
    pub checked: Instant,
    pub done: Instant,
}

/// "Input to picture" by stage, in ms: waiting (in the window and the
/// link's queue), the look at the window in front, the call that injects
/// it, the phone (the app's redraw, capture, encoding, the way here - from
/// the call's answer to the picture's last byte here), decoding, showing
/// (from the picture ready to the frame that shows it).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InputStages {
    pub total: u32,
    pub wait: u32,
    pub look: u32,
    pub inject: u32,
    pub phone: u32,
    pub decode: u32,
    pub show: u32,
}

impl InputStages {
    /// The stages of the input made at `mark.made`, its picture's bytes
    /// here at `arrived`, ready at `ready`, shown at `shown`.
    pub fn of(mark: &InputMark, arrived: Instant, ready: Instant, shown: Instant) -> InputStages {
        let ms =
            |a: Instant, b: Instant| b.saturating_duration_since(a).as_millis().min(600_000) as u32;
        InputStages {
            total: ms(mark.made, shown),
            wait: ms(mark.made, mark.began),
            look: ms(mark.began, mark.checked),
            inject: ms(mark.checked, mark.done),
            // (a picture may come while the call still waits for its answer
            // - a gesture is answered when it has played)
            phone: ms(mark.done, arrived),
            decode: ms(arrived.max(mark.made), ready),
            show: ms(ready.max(mark.made), shown),
        }
    }

    pub fn text(&self) -> String {
        format!(
            "wait {} · look {} · inject {} · phone {} · decode {} · show {}",
            self.wait, self.look, self.inject, self.phone, self.decode, self.show
        )
    }
}

/// The last few [`InputMark`]s (shared by the link and the window).
#[derive(Clone, Default)]
pub struct InputMarks(Arc<std::sync::Mutex<std::collections::VecDeque<InputMark>>>);

impl InputMarks {
    const KEEP: usize = 32;

    // gui-worker: the link's thread (each input it did)
    pub fn push(&self, m: InputMark) {
        let mut q = self.0.lock().unwrap();
        if q.len() >= Self::KEEP {
            q.pop_front();
        }
        q.push_back(m);
    }

    /// The mark of the input made at `made`.
    pub fn find(&self, made: Instant) -> Option<InputMark> {
        // (the link holds this lock only to push a mark: never across a
        // call)
        let q = self.0.lock().unwrap(); // gui-ok: held by the link only to push one mark
        q.iter().rev().find(|m| m.made == made).copied()
    }
}

impl Media {
    /// `repaint` wakes the window when a picture is ready.
    pub fn new(repaint: Option<Repaint>) -> Media {
        Media {
            slot: FrameSlot::new(repaint),
            stats: Watch::new(StreamStats::default(), None),
            recorder: Watch::new(None, None),
            black_since: Watch::new(None, None),
            clock: Watch::new(None, None),
            h264_broken: Watch::new(None, None),
            input_marks: InputMarks::default(),
            seq: Arc::new(AtomicU64::new(0)),
        }
    }

    /// The newest picture's size (for mapping input).
    pub fn size(&self) -> Option<(u32, u32)> {
        self.slot.latest().map(|f| (f.size[0], f.size[1]))
    }
}

/// A frame of a picture that needs no decoder of its own (`screencap`'s).
pub fn local_frame(kind: MediaType, data: Vec<u8>) -> MediaFrame {
    MediaFrame {
        stream: 0,
        kind,
        key: true,
        pts_us: 0,
        data,
        at: Instant::now(),
    }
}

/// Key frames in a row that did not decode: H.264 is given up.
pub const H264_GIVE_UP_KEYS: u32 = 3;
/// No H.264 picture for this long while frames came: given up.
pub const H264_GIVE_UP_AFTER: Duration = Duration::from_secs(8);

/// The decoder of one stream, on a thread of its own, until `on` is
/// cleared or its input ends. Decode errors of H.264 mark the stream lost
/// (`gate`: the deltas wait, a key frame is asked for).
pub fn spawn_decoder(
    media: Media,
    input: Receiver<MediaFrame>,
    gate: Arc<MediaGate>,
    on: Arc<AtomicBool>,
) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("buddy-decode".into())
        .spawn(move || Decoder::new(media, gate).run(&input, &on))
        .map(|_| ())
}

struct Decoder {
    media: Media,
    gate: Arc<MediaGate>,
    h264: Option<Box<dyn FrameDecoder>>,
    /// The picture handed over last (what bands are measured against).
    prev: Option<(u64, Arc<egui::ColorImage>)>,
    black: bool,
    // this second's counts
    window: Instant,
    published: u32,
    decoded: u32,
    unchanged: u32,
    errors: u64,
    bytes: u64,
    decode_time: Duration,
    pipeline: Duration,
    latency: (Duration, u32),
    codec: &'static str,
    // H.264's health: key frames in a row that failed, the last picture
    // (or the first frame), and whether it was given up
    h264_failed_keys: u32,
    h264_good_at: Option<Instant>,
    h264_given_up: bool,
    /// The stream's last CONFIG (SPS/PPS): a decoder made again after a
    /// panic gets it before its first frame - the helper sends it only
    /// when its encoder starts (review 020-correctness L4).
    h264_config: Option<Vec<u8>>,
}

/// The largest CONFIG kept for a remade decoder (SPS/PPS are a few dozen
/// bytes).
const MAX_CONFIG: usize = 64 << 10;

// gui-worker: the decoder's own thread (spawn_decoder)
impl Decoder {
    fn new(media: Media, gate: Arc<MediaGate>) -> Decoder {
        media.h264_broken.set(None);
        let prev = media.slot.latest().map(|f| (f.seq, f.image.clone()));
        Decoder {
            media,
            gate,
            h264: None,
            prev,
            black: false,
            window: Instant::now(),
            published: 0,
            decoded: 0,
            unchanged: 0,
            errors: 0,
            bytes: 0,
            decode_time: Duration::ZERO,
            pipeline: Duration::ZERO,
            latency: (Duration::ZERO, 0),
            codec: "",
            h264_failed_keys: 0,
            h264_good_at: None,
            h264_given_up: false,
            h264_config: None,
        }
    }

    fn run(mut self, input: &Receiver<MediaFrame>, on: &AtomicBool) {
        while on.load(Ordering::Acquire) {
            let first = match input.recv_timeout(Duration::from_millis(100)) {
                Ok(m) => m,
                Err(RecvTimeoutError::Timeout) => {
                    self.tick();
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => break,
            };
            // everything waiting: only the newest picture is made
            let mut batch = vec![first];
            batch.extend(input.try_iter());
            let newest = batch.iter().rposition(|m| m.kind != MediaType::Config);
            for (i, m) in batch.into_iter().enumerate() {
                if !on.load(Ordering::Acquire) {
                    return;
                }
                // (a panic in a decoder ends at this frame: counted and
                // logged, the stream goes on - an H.264 one from its next
                // key frame)
                let kind = m.kind;
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    self.frame(m, Some(i) == newest)
                }));
                if r.is_err() {
                    self.errors += 1;
                    if matches!(kind, MediaType::H264 | MediaType::Config) {
                        self.h264 = None;
                        self.gate.lost();
                        self.h264_failed(true, "the decoder failed");
                    }
                    log::warn!("live view: a picture's decoding panicked; let go");
                }
            }
            self.tick();
        }
    }

    fn frame(&mut self, mut m: MediaFrame, want: bool) {
        self.bytes += m.data.len() as u64;
        let standalone = matches!(
            m.kind,
            MediaType::Jpeg | MediaType::ScreencapRaw | MediaType::Png
        );
        if standalone && !want {
            // (a newer whole picture waits: this one is never shown)
            return;
        }
        let t = Instant::now();
        let pic = match m.kind {
            MediaType::Jpeg => {
                self.codec = "JPEG";
                buddy_media::pic::jpeg(&m.data).map(Some)
            }
            MediaType::ScreencapRaw => {
                self.codec = "screenshots";
                buddy_media::pic::screencap_raw_owned(std::mem::take(&mut m.data)).map(Some)
            }
            MediaType::Png => {
                self.codec = "screenshots (PNG)";
                buddy_media::decode_image(&m.data, image::ImageFormat::Png)
                    .and_then(|r| Pic::from_rgba(&r))
                    .map(Some)
            }
            MediaType::Config | MediaType::H264 => {
                self.codec = "H.264";
                if self.h264_given_up {
                    // (said once; the link switches)
                    return;
                }
                self.h264_good_at.get_or_insert(t);
                if m.kind == MediaType::Config {
                    self.h264_config = (m.data.len() <= MAX_CONFIG).then(|| m.data.clone());
                }
                if self.h264.is_none() {
                    self.h264 = buddy_media::decoder_for(Codec::H264);
                    let Some(d) = self.h264.as_mut() else {
                        self.give_up("no H.264 decoder here");
                        return;
                    };
                    // (a decoder made again mid-stream: the parameter sets
                    // first, or every frame fails "no parameter sets")
                    if m.kind != MediaType::Config
                        && let Some(c) = &self.h264_config
                    {
                        let _ = d.decode(c, true, false);
                    }
                }
                match self.h264.as_mut() {
                    Some(d) => d.decode(&m.data, m.key, want),
                    None => Err("no H.264 decoder".into()),
                }
            }
            MediaType::Other(_) => Ok(None),
        };
        let pic = match pic {
            Ok(Some(p)) => p,
            Ok(None) => {
                if m.kind == MediaType::H264 {
                    self.decoded += 1;
                    if m.key {
                        self.h264_failed_keys = 0;
                    }
                    if want {
                        // (a picture asked for and none made)
                        self.h264_stalled(t);
                    } else {
                        // (decoded; only its picture not made)
                        self.h264_good_at = Some(t);
                    }
                }
                return;
            }
            Err(e) => {
                self.errors += 1;
                if matches!(m.kind, MediaType::H264 | MediaType::Config) {
                    // (the stream is broken until a key frame: asked for)
                    self.gate.lost();
                    log::debug!("live view: an H.264 frame did not decode: {e}");
                    self.h264_failed(m.key, "its key frames do not decode");
                    self.h264_stalled(t);
                }
                return;
            }
        };
        if m.kind == MediaType::H264 {
            self.h264_failed_keys = 0;
            self.h264_good_at = Some(Instant::now());
        }
        self.decoded += 1;
        self.decode_time += t.elapsed();
        let jpeg = (m.kind == MediaType::Jpeg).then(|| Arc::new(m.data));
        self.publish(pic, jpeg, m.pts_us, m.at);
    }

    /// A key frame (or the decoder) failed: given up after
    /// [`H264_GIVE_UP_KEYS`] in a row.
    fn h264_failed(&mut self, key: bool, why: &str) {
        if key {
            self.h264_failed_keys += 1;
            if self.h264_failed_keys >= H264_GIVE_UP_KEYS {
                self.give_up(why);
            }
        }
    }

    /// Frames come, pictures do not: given up after [`H264_GIVE_UP_AFTER`].
    fn h264_stalled(&mut self, now: Instant) {
        if self
            .h264_good_at
            .is_some_and(|t| now.saturating_duration_since(t) >= H264_GIVE_UP_AFTER)
        {
            self.give_up("no picture decoded for a while");
        }
    }

    fn give_up(&mut self, why: &str) {
        if !self.h264_given_up {
            self.h264_given_up = true;
            self.h264 = None;
            log::warn!("live view: H.264 given up: {why}");
            self.media.h264_broken.set(Some(why.to_owned()));
        }
    }

    fn publish(&mut self, pic: Pic, jpeg: Option<Arc<Vec<u8>>>, pts_us: u64, arrived: Instant) {
        let pic = buddy_media::pic::fit(pic, crate::texture::max_side() as u32);
        let (w, h) = (pic.width as usize, pic.height as usize);
        // (a black picture: a protected screen, FLAG_SECURE - said, never
        // worked around)
        let black = crate::messenger::is_black(pic.bytes(), w, h);
        if black != self.black {
            self.black = black;
            self.media.black_since.set(black.then(Instant::now));
        }
        // (the decoded pixels become the texture's image as they are: the
        // same layout, no copy)
        let image = Arc::new(egui::ColorImage::new(
            [w, h],
            bytemuck::allocation::cast_vec(pic.px),
        ));
        let (band, prev_seq) = match &self.prev {
            Some((seq, old)) if old.size == image.size => match changed_rows(old, &image) {
                None => {
                    self.unchanged += 1;
                    return;
                }
                Some((a, b)) if (b - a) * 4 < h * 3 => {
                    let rows = image.pixels[a * w..b * w].to_vec();
                    (
                        Some((a, Arc::new(egui::ColorImage::new([w, b - a], rows)))),
                        *seq,
                    )
                }
                Some(_) => (None, *seq),
            },
            _ => (None, 0),
        };
        let ready = Instant::now();
        let encoded_at = (*self.media.clock.get()).and_then(|c| c.local(pts_us));
        if let Some(e) = encoded_at {
            self.latency.0 += ready.saturating_duration_since(e);
            self.latency.1 += 1;
        }
        self.pipeline += ready.saturating_duration_since(arrived);
        let seq = self.media.seq.fetch_add(1, Ordering::SeqCst) + 1;
        let f = ViewFrame {
            seq,
            image: image.clone(),
            band,
            prev_seq,
            jpeg,
            size: [w as u32, h as u32],
            pts_us,
            arrived,
            ready,
            encoded_at,
        };
        if let Some(rec) = self.media.recorder.get().as_ref() {
            let _ = rec.try_send(f.clone());
        }
        self.media.slot.set(f);
        self.prev = Some((seq, image));
        self.published += 1;
    }

    /// The stats, once a second.
    fn tick(&mut self) {
        let secs = self.window.elapsed().as_secs_f32();
        if secs < 1.0 {
            return;
        }
        let per = |n: u32| n as f32 / secs;
        let made = self.published.max(1) as f32;
        self.media.stats.set(StreamStats {
            codec: self.codec,
            fps: per(self.published),
            decoded_fps: per(self.decoded),
            unchanged_fps: per(self.unchanged),
            dropped: self.gate.dropped(),
            errors: self.errors,
            decode_ms: self.decode_time.as_secs_f32() * 1000.0 / self.decoded.max(1) as f32,
            kbps: self.bytes as f32 * 8.0 / 1000.0 / secs,
            latency_ms: (self.latency.1 > 0)
                .then(|| self.latency.0.as_secs_f32() * 1000.0 / self.latency.1 as f32),
            pipeline_ms: self.pipeline.as_secs_f32() * 1000.0 / made,
        });
        self.window = Instant::now();
        (self.published, self.decoded, self.unchanged, self.bytes) = (0, 0, 0, 0);
        self.decode_time = Duration::ZERO;
        self.pipeline = Duration::ZERO;
        self.latency = (Duration::ZERO, 0);
    }
}

/// The rows (first, end) where two pictures of one size differ; None when
/// they are the same. (A memcmp a row.)
pub fn changed_rows(old: &egui::ColorImage, new: &egui::ColorImage) -> Option<(usize, usize)> {
    let w = new.size[0];
    let h = new.size[1];
    if old.size != new.size || w == 0 {
        return Some((0, h));
    }
    let a: &[u8] = bytemuck::cast_slice(&old.pixels);
    let b: &[u8] = bytemuck::cast_slice(&new.pixels);
    let stride = w * 4;
    let differs = |y: usize| a[y * stride..(y + 1) * stride] != b[y * stride..(y + 1) * stride];
    let first = (0..h).find(|&y| differs(y))?;
    let last = (first..h).rev().find(|&y| differs(y)).unwrap_or(first);
    Some((first, last + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn img(w: usize, h: usize, v: u8, white: &[usize]) -> egui::ColorImage {
        let mut px = [v, v, v, 255].repeat(w * h);
        for &i in white {
            px[i * 4..i * 4 + 4].copy_from_slice(&[255; 4]);
        }
        egui::ColorImage::from_rgba_unmultiplied([w, h], &px)
    }

    #[test]
    fn bands() {
        let a = img(4, 6, 10, &[]);
        assert_eq!(changed_rows(&a, &img(4, 6, 10, &[])), None);
        let b = img(4, 6, 10, &[4 * 2 + 1, 4 * 4]);
        assert_eq!(changed_rows(&a, &b), Some((2, 5)));
        assert_eq!(changed_rows(&a, &img(6, 4, 10, &[])), Some((0, 4)));
    }

    #[test]
    fn the_phone_clock() {
        let t0 = Instant::now();
        let c = PhoneClock::from_round_trip(t0, t0 + Duration::from_millis(10), 1_000_000);
        assert_eq!(c.at, t0 + Duration::from_millis(5));
        assert_eq!(c.local(1_020_000), Some(t0 + Duration::from_millis(25)));
        assert_eq!(c.local(1_000_000), Some(t0 + Duration::from_millis(5)));
        assert!(c.local(999_000).unwrap() < c.at);
    }

    /// A decoder that needs its CONFIG ("CFG") before any frame and
    /// panics at a frame "PANIC".
    struct NeedsConfig(bool);

    impl buddy_media::FrameDecoder for NeedsConfig {
        fn codec(&self) -> Codec {
            Codec::H264
        }
        fn decode(
            &mut self,
            data: &[u8],
            _key: bool,
            want: bool,
        ) -> Result<Option<buddy_media::Pic>, String> {
            if data == b"CFG" {
                self.0 = true;
                return Ok(None);
            }
            assert!(data != b"PANIC", "the decoder broke");
            if !self.0 {
                return Err("no parameter sets".into());
            }
            Ok(want.then(|| buddy_media::Pic::black(16, 16).unwrap()))
        }
    }

    /// (review 020-correctness L4) a decoder made again after a panic gets
    /// the stream's last CONFIG before its first frame: the next key frame
    /// makes a picture.
    #[test]
    fn a_remade_decoder_gets_the_config_again() {
        buddy_media::set_h264(Some(Arc::new(|| {
            Ok(Box::new(NeedsConfig(false)) as Box<dyn buddy_media::FrameDecoder>)
        })));
        let media = Media::new(None);
        let (tx, rx) = crossbeam_channel::bounded(8);
        let on = Arc::new(AtomicBool::new(true));
        spawn_decoder(
            media.clone(),
            rx,
            Arc::new(MediaGate::default()),
            on.clone(),
        )
        .unwrap();
        let frame = |kind, data: &[u8]| MediaFrame {
            stream: 1,
            kind,
            key: true,
            pts_us: 0,
            data: data.to_vec(),
            at: Instant::now(),
        };
        tx.send(frame(MediaType::Config, b"CFG")).unwrap();
        tx.send(frame(MediaType::H264, b"PANIC")).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        tx.send(frame(MediaType::H264, b"KEY")).unwrap();
        let mut shown = 0;
        let t = Instant::now();
        while media.slot.take_if_newer(&mut shown).is_none() {
            assert!(
                t.elapsed() < Duration::from_secs(10),
                "no picture from the remade decoder"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        on.store(false, Ordering::Release);
        buddy_media::set_h264(None);
    }

    fn jpeg_frame(v: u8) -> MediaFrame {
        let pic = buddy_media::Rgba {
            width: 32,
            height: 32,
            pixels: [v, v, v, 255].repeat(32 * 32),
        };
        local_frame(MediaType::Jpeg, buddy_media::encode_jpeg(&pic, 90).unwrap())
    }

    /// Only the newest of what waits is made; the same picture again is
    /// not handed over; the window is woken once per picture at most.
    #[test]
    fn newest_only_and_unchanged_skipped() {
        let rp = Repaint::none();
        let media = Media::new(Some(rp.clone()));
        let (tx, rx) = crossbeam_channel::bounded(8);
        for v in [10, 120, 240] {
            tx.send(jpeg_frame(v)).unwrap();
        }
        let on = Arc::new(AtomicBool::new(true));
        spawn_decoder(
            media.clone(),
            rx,
            Arc::new(MediaGate::default()),
            on.clone(),
        )
        .unwrap();
        let mut shown = 0;
        let t = Instant::now();
        let f = loop {
            if let Some(f) = media.slot.take_if_newer(&mut shown) {
                break f;
            }
            assert!(t.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(f.seq, 1, "the older two were never made");
        assert!(f.image.pixels[0].r() > 200);
        assert!(f.jpeg.is_some() && f.band.is_none());
        rp.frame_start();
        // the same picture again: nothing new
        tx.send(jpeg_frame(240)).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert!(media.slot.take_if_newer(&mut shown).is_none());
        assert_eq!(rp.wakes(), 1);
        on.store(false, Ordering::Release);
    }
}
