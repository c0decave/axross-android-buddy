//! Phone audio on the computer (README "Phone audio"): the jitter buffer
//! between the phone's PCM stream and this computer's output device, with
//! its drift control and resampler. Pure arithmetic - no I/O, no clock, no
//! thread: the network reader pushes, the output device's callback renders.
//!
//! - **Jitter buffer.** Packets arrive in bursts (USB, the adb server, the
//!   phone's 21 ms capture blocks). Playback starts once `target` of audio
//!   is buffered and keeps that much in hand; it never grows past `max`
//!   (the oldest audio is dropped back to the target: late sound is worse
//!   than a skip), and an empty buffer is an underrun - silence, then the
//!   buffer fills to the target again before playing on.
//! - **Drift.** The phone's 48 kHz and the output device's clock are two
//!   crystals: a few hundred ppm apart, which would grow or drain the buffer
//!   by tens of milliseconds a minute. The fill level, smoothed, steers the
//!   resampler's step by at most ±0.5 % (inaudible), so the delay stays at
//!   the target - and so does the sound's delay behind the picture (the
//!   live view shows each picture as it comes; a constant audio delay is
//!   the A/V offset, it never drifts).
//! - **Resampling.** 48 kHz to the device's rate (44.1, 48, 96 kHz ...) by
//!   4-point cubic Hermite interpolation with a variable step - cheap enough
//!   for any output callback, exact at a ratio of 1.
//! - **Volume.** A gain ramped over a few milliseconds (no clicks).
//!
//! The content is never logged or kept: the buffer holds a few hundred
//! milliseconds of sound, at most [`MAX_MS`].

use std::collections::VecDeque;

/// The phone's stream: 48 kHz, stereo, signed 16-bit little-endian.
pub const PHONE_RATE: u32 = 48_000;
pub const PHONE_CHANNELS: usize = 2;
/// The default delay kept in hand.
pub const TARGET_MS: u32 = 50;
/// The most kept before the oldest is dropped (above the target).
pub const HEADROOM_MS: u32 = 120;
/// No setting keeps more than this.
pub const MAX_MS: u32 = 2_000;
/// The drift correction's limit (a fraction of the rate).
pub const MAX_CORRECTION: f64 = 0.005;
/// The drift control's gain: the correction per fraction of the target
/// the smoothed level is off by.
const GAIN: f64 = 0.02;
/// The volume ramp: this many output frames from one gain to the next.
const RAMP_FRAMES: f32 = 480.0;

/// A stereo frame.
type Frame = [f32; 2];

/// What the buffer did, for the window's status line (never the content).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct JitterStats {
    /// Frames buffered now, in milliseconds of the phone's audio.
    pub level_ms: f32,
    /// Times the buffer ran empty while playing.
    pub underruns: u64,
    /// Frames dropped because the buffer grew past its maximum.
    pub dropped: u64,
    /// Frames played (at the phone's rate).
    pub played: u64,
    /// The drift correction in use (a fraction: 0.001 = 0.1 % faster).
    pub correction: f64,
    /// Whether sound is coming out (false: filling up).
    pub playing: bool,
}

/// The jitter buffer, the drift control and the resampler.
#[derive(Debug)]
pub struct Jitter {
    queue: VecDeque<Frame>,
    in_rate: u32,
    target: usize,
    max: usize,
    playing: bool,
    /// The resampler: the four frames around the point (between h[1] and
    /// h[2]) and where the point is between them (0..1).
    hist: [Frame; 4],
    pos: f64,
    /// The smoothed fill level (frames) and the correction it gives.
    level_avg: f64,
    correction: f64,
    gain: f32,
    gain_target: f32,
    stats: JitterStats,
}

impl Jitter {
    /// A buffer for audio at `in_rate` keeping `target_ms` in hand (at most
    /// `target_ms + HEADROOM_MS`, never more than [`MAX_MS`]).
    pub fn new(in_rate: u32, target_ms: u32) -> Jitter {
        let in_rate = in_rate.clamp(8_000, 192_000);
        let target_ms = target_ms.clamp(10, MAX_MS - HEADROOM_MS);
        let frames = |ms: u32| (in_rate as u64 * ms as u64 / 1000) as usize;
        let target = frames(target_ms);
        Jitter {
            queue: VecDeque::with_capacity(frames(target_ms + HEADROOM_MS) + 4096),
            in_rate,
            target,
            max: frames(target_ms + HEADROOM_MS),
            playing: false,
            hist: [[0.0; 2]; 4],
            pos: 0.0,
            level_avg: target as f64,
            correction: 0.0,
            gain: 1.0,
            gain_target: 1.0,
            stats: JitterStats::default(),
        }
    }

    pub fn in_rate(&self) -> u32 {
        self.in_rate
    }

    /// The target delay in frames of the phone's audio.
    pub fn target_frames(&self) -> usize {
        self.target
    }

    /// Frames buffered now.
    pub fn len(&self) -> usize {
        self.queue.len()
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    /// Interleaved signed 16-bit little-endian PCM of `channels` channels
    /// (1 or 2; more: the first two are kept). A trailing partial frame is
    /// ignored. When the buffer grows past its maximum the oldest frames go,
    /// back down to the target.
    pub fn push_s16le(&mut self, pcm: &[u8], channels: usize) {
        let channels = channels.max(1);
        let sample = |b: &[u8]| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0;
        for f in pcm.chunks_exact(2 * channels) {
            let l = sample(&f[0..2]);
            let r = if channels >= 2 { sample(&f[2..4]) } else { l };
            self.queue.push_back([l, r]);
        }
        self.trim();
    }

    /// Frames as floats (the tests' and the fake's way in).
    pub fn push_frames(&mut self, frames: &[[f32; 2]]) {
        self.queue.extend(frames.iter().copied());
        self.trim();
    }

    fn trim(&mut self) {
        if self.queue.len() > self.max {
            let n = self.queue.len() - self.target;
            self.queue.drain(..n);
            self.stats.dropped += n as u64;
            // (the smoothed level starts again at the target)
            self.level_avg = self.target as f64;
        }
    }

    /// Everything buffered dropped; filling up again.
    pub fn clear(&mut self) {
        self.queue.clear();
        self.playing = false;
        self.level_avg = self.target as f64;
        self.correction = 0.0;
    }

    /// The volume, 0.0 (silent) to 2.0 (twice), reached over a few
    /// milliseconds.
    pub fn set_volume(&mut self, v: f32) {
        self.gain_target = if v.is_finite() {
            v.clamp(0.0, 2.0)
        } else {
            0.0
        };
    }

    pub fn stats(&self) -> JitterStats {
        JitterStats {
            level_ms: self.queue.len() as f32 * 1000.0 / self.in_rate as f32,
            correction: self.correction,
            playing: self.playing,
            ..self.stats
        }
    }

    /// Fills `out` (interleaved, `channels` channels at `out_rate`) with
    /// the buffered audio, resampled; silence while filling up or after an
    /// underrun. Never allocates: callable from an output callback.
    pub fn render(&mut self, out: &mut [f32], channels: usize, out_rate: u32) {
        let channels = channels.max(1);
        let frames = out.len() / channels;
        if !self.playing && self.queue.len() >= self.target.max(4) {
            self.start();
        }
        if self.playing {
            self.steer(frames, out_rate);
        }
        let step = self.in_rate as f64 / out_rate.max(1) as f64 * (1.0 + self.correction);
        let ramp = 1.0 / RAMP_FRAMES;
        for i in 0..frames {
            let o = &mut out[i * channels..(i + 1) * channels];
            if !self.playing {
                o.fill(0.0);
                continue;
            }
            let [l, r] = self.point();
            // the gain moves towards its target, a step a frame
            let d = self.gain_target - self.gain;
            self.gain += d.clamp(-ramp, ramp);
            let (l, r) = (l * self.gain, r * self.gain);
            match channels {
                1 => o[0] = 0.5 * (l + r),
                _ => {
                    o[0] = l;
                    o[1] = r;
                    o[2..].fill(0.0);
                }
            }
            self.pos += step;
            while self.pos >= 1.0 {
                self.pos -= 1.0;
                match self.queue.pop_front() {
                    Some(f) => {
                        self.hist = [self.hist[1], self.hist[2], self.hist[3], f];
                        self.stats.played += 1;
                    }
                    None => {
                        // an underrun: silence, and filling up again
                        self.playing = false;
                        self.stats.underruns += 1;
                        self.level_avg = self.target as f64;
                        self.correction = 0.0;
                        break;
                    }
                }
            }
        }
    }

    /// Playing starts: the resampler's window gets the first frames.
    fn start(&mut self) {
        let first = self.queue.pop_front().unwrap_or_default();
        let second = self.queue.pop_front().unwrap_or(first);
        let third = self.queue.pop_front().unwrap_or(second);
        // (the point sits on `first`: h[1])
        self.hist = [first, first, second, third];
        self.pos = 0.0;
        self.stats.played += 3;
        self.playing = true;
        self.level_avg = self.queue.len() as f64;
    }

    /// The drift control: the fill level, smoothed over about two seconds,
    /// sets the step's correction (proportional, limited).
    fn steer(&mut self, frames: usize, out_rate: u32) {
        let dt = frames as f64 / out_rate.max(1) as f64;
        let alpha = (dt / 2.0).min(1.0);
        self.level_avg += alpha * (self.queue.len() as f64 - self.level_avg);
        let error = (self.level_avg - self.target as f64) / self.target.max(1) as f64;
        // (a quarter of the target too much: 0.5 % faster - the level comes
        // back in a few seconds, critically damped with the smoothing; the
        // pitch moves by less than a tenth of a semitone)
        self.correction = (error * GAIN).clamp(-MAX_CORRECTION, MAX_CORRECTION);
    }

    /// The cubic Hermite (Catmull-Rom) point between h[1] and h[2].
    fn point(&self) -> Frame {
        let t = self.pos as f32;
        let [h0, h1, h2, h3] = self.hist;
        let mut out = [0.0; 2];
        for c in 0..2 {
            let (y0, y1, y2, y3) = (h0[c], h1[c], h2[c], h3[c]);
            let a = -0.5 * y0 + 1.5 * y1 - 1.5 * y2 + 0.5 * y3;
            let b = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
            let cc = -0.5 * y0 + 0.5 * y2;
            out[c] = ((a * t + b) * t + cc) * t + y1;
        }
        out
    }
}

/// A packet's PCM length checked: whole frames of `channels` 16-bit
/// samples, at most `max` bytes.
pub fn pcm_ok(len: usize, channels: usize, max: usize) -> bool {
    channels > 0 && len <= max && len.is_multiple_of(2 * channels)
}

/// A test tone as the phone would send it: `frames` frames of a sine at
/// `hz` (stereo, the right channel at half the amplitude so the channels
/// can be told apart), from frame `start` on, as s16le.
pub fn sine_s16le(start: u64, frames: usize, hz: f64, rate: u32, amplitude: f64) -> Vec<u8> {
    let mut out = Vec::with_capacity(frames * 4);
    for i in 0..frames as u64 {
        let t = (start + i) as f64 / rate as f64;
        let v = (2.0 * std::f64::consts::PI * hz * t).sin() * amplitude;
        let l = (v * 32767.0).round() as i16;
        let r = (v * 0.5 * 32767.0).round() as i16;
        out.extend_from_slice(&l.to_le_bytes());
        out.extend_from_slice(&r.to_le_bytes());
    }
    out
}

/// The root mean square of a channel of interleaved samples.
pub fn rms(samples: &[f32], channels: usize, channel: usize) -> f32 {
    let channels = channels.max(1);
    let (mut sum, mut n) = (0.0f64, 0usize);
    for f in samples.chunks_exact(channels) {
        sum += (f[channel] as f64).powi(2);
        n += 1;
    }
    if n == 0 {
        0.0
    } else {
        (sum / n as f64).sqrt() as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(start: u64, frames: usize, hz: f64) -> Vec<u8> {
        sine_s16le(start, frames, hz, PHONE_RATE, 0.5)
    }

    /// Rising zero crossings a second of the left channel.
    fn frequency(out: &[f32], channels: usize, rate: u32) -> f64 {
        let left: Vec<f32> = out.chunks_exact(channels).map(|f| f[0]).collect();
        let ups: Vec<usize> = (1..left.len())
            .filter(|&i| left[i - 1] < 0.0 && left[i] >= 0.0)
            .collect();
        let (first, last) = (ups[0], *ups.last().unwrap());
        (ups.len() - 1) as f64 * rate as f64 / (last - first) as f64
    }

    #[test]
    fn silent_until_the_target_is_buffered() {
        let mut j = Jitter::new(PHONE_RATE, 50);
        // 40 ms: not yet
        j.push_s16le(&sine(0, 1920, 440.0), 2);
        let mut out = vec![1.0f32; 960];
        j.render(&mut out, 2, 48_000);
        assert!(out.iter().all(|&v| v == 0.0), "silence while filling");
        assert!(!j.stats().playing);
        // 50 ms: playing
        j.push_s16le(&sine(1920, 480, 440.0), 2);
        j.render(&mut out, 2, 48_000);
        assert!(j.stats().playing);
        assert!(out.iter().any(|&v| v != 0.0));
    }

    #[test]
    fn at_the_same_rate_the_samples_come_out_unchanged() {
        // (the level at the target: no correction, the point on a sample)
        let mut j = Jitter::new(PHONE_RATE, 100);
        let pcm = sine(0, 4803, 1000.0);
        j.push_s16le(&pcm, 2);
        let mut out = vec![0.0f32; 2 * 1000];
        j.render(&mut out, 2, 48_000);
        let want: Vec<f32> = pcm
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0)
            .collect();
        let off = want
            .windows(8)
            .position(|w| w == &out[..8])
            .expect("the output is the input");
        for (a, b) in out.iter().zip(&want[off..]).take(1600) {
            assert!((a - b).abs() < 2e-3, "{a} vs {b}");
        }
    }

    #[test]
    fn resampled_to_44100_the_pitch_and_level_stay() {
        let mut j = Jitter::new(PHONE_RATE, 50);
        let mut sent = 0u64;
        let mut out = Vec::new();
        let mut block = vec![0.0f32; 2 * 441];
        for _ in 0..100 {
            j.push_s16le(&sine(sent, 480, 1000.0), 2);
            sent += 480;
            j.render(&mut block, 2, 44_100);
            out.extend_from_slice(&block);
        }
        let played = &out[out.len() / 2..];
        let f = frequency(played, 2, 44_100);
        assert!((f - 1000.0).abs() < 2.0, "1 kHz came out as {f} Hz");
        // a sine of amplitude 0.5: RMS 0.354; the right channel half that
        let (l, r) = (rms(played, 2, 0), rms(played, 2, 1));
        assert!((l - 0.3536).abs() < 0.01, "left RMS {l}");
        assert!((r - 0.1768).abs() < 0.01, "right RMS {r}");
        assert_eq!(j.stats().underruns, 0);
    }

    #[test]
    fn an_underrun_is_silence_then_it_fills_up_again() {
        let mut j = Jitter::new(PHONE_RATE, 20);
        j.push_s16le(&sine(0, 960, 440.0), 2);
        let mut out = vec![0.0f32; 2 * 2000];
        j.render(&mut out, 2, 48_000);
        let s = j.stats();
        assert_eq!(s.underruns, 1);
        assert!(!s.playing);
        assert!(
            out[2 * 1500..].iter().all(|&v| v == 0.0),
            "silence after it ran out"
        );
        // 10 ms more: still filling (the target is 20 ms)
        j.push_s16le(&sine(960, 480, 440.0), 2);
        j.render(&mut out[..200], 2, 48_000);
        assert!(!j.stats().playing);
        j.push_s16le(&sine(1440, 480, 440.0), 2);
        j.render(&mut out[..200], 2, 48_000);
        assert!(j.stats().playing);
    }

    #[test]
    fn too_much_is_dropped_back_to_the_target() {
        let mut j = Jitter::new(PHONE_RATE, 50);
        // 50 + 120 ms is the most: 200 ms in one go goes back to 50
        j.push_s16le(&sine(0, 9600, 440.0), 2);
        assert_eq!(j.len(), 2400);
        assert_eq!(j.stats().dropped, 7200);
        assert!(j.stats().level_ms <= 50.0 + 0.1);
    }

    /// The phone's clock 0.1 % fast (or slow) for two minutes: the drift
    /// control holds the delay near the target, nothing is dropped and the
    /// buffer never runs dry.
    #[test]
    fn clock_drift_is_absorbed() {
        for ppm in [1000i64, -1000, 300, -300] {
            let mut j = Jitter::new(PHONE_RATE, 50);
            let mut out = vec![0.0f32; 2 * 240];
            let (mut sent, mut owed) = (0u64, 0.0f64);
            let mut worst = 0.0f32;
            for tick in 0..12_000 {
                // the phone sends at 48 kHz by its own clock: 480 frames a
                // 10 ms of ours, plus the drift
                owed += 480.0 * (1.0 + ppm as f64 / 1e6);
                let n = owed.floor() as usize;
                owed -= n as f64;
                j.push_s16le(&sine(sent, n, 440.0), 2);
                sent += n as u64;
                j.render(&mut out, 2, 48_000);
                j.render(&mut out, 2, 48_000);
                if tick > 3000 {
                    worst = worst.max((j.stats().level_ms - 50.0).abs());
                }
            }
            let s = j.stats();
            assert_eq!(s.dropped, 0, "{ppm} ppm: dropped");
            assert_eq!(s.underruns, 0, "{ppm} ppm: ran dry");
            assert!(worst < 15.0, "{ppm} ppm: the delay wandered {worst} ms");
            assert!(
                (s.correction * 1e6 - ppm as f64).abs() < 300.0,
                "{ppm} ppm: corrected {}",
                s.correction * 1e6
            );
        }
    }

    #[test]
    fn bursts_are_smoothed() {
        // the phone's 1024-frame blocks arriving two at a time (USB and
        // the adb server bunch them): 43 ms of sound every 43 ms, played
        // 5 ms at a time
        let mut j = Jitter::new(PHONE_RATE, 50);
        let mut out = vec![0.0f32; 2 * 240];
        let (mut sent, mut owed) = (0u64, 0usize);
        for _ in 0..4000 {
            owed += 240;
            if owed >= 2048 {
                j.push_s16le(&sine(sent, 2048, 440.0), 2);
                sent += 2048;
                owed -= 2048;
            }
            j.render(&mut out, 2, 48_000);
        }
        let s = j.stats();
        assert_eq!(s.underruns, 0, "{s:?}");
        assert_eq!(s.dropped, 0, "{s:?}");
    }

    #[test]
    fn volume_ramps_without_clicks() {
        let mut j = Jitter::new(PHONE_RATE, 50);
        let mut sent = 0u64;
        let mut out = vec![0.0f32; 2 * 4800];
        let mut block = |j: &mut Jitter, out: &mut [f32]| {
            j.push_s16le(&sine(sent, 4800, 440.0), 2);
            sent += 4800;
            j.render(out, 2, 48_000);
        };
        block(&mut j, &mut out);
        block(&mut j, &mut out);
        let full = rms(&out, 2, 0);
        j.set_volume(0.5);
        block(&mut j, &mut out);
        block(&mut j, &mut out);
        let half = rms(&out, 2, 0);
        assert!((half / full - 0.5).abs() < 0.01, "{half} / {full}");
        // the ramp: no sample-to-sample jump larger than the sine's own
        j.set_volume(0.0);
        block(&mut j, &mut out);
        let left: Vec<f32> = out.as_chunks::<2>().0.iter().map(|f| f[0]).collect();
        let max_jump = left
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0f32, f32::max);
        assert!(max_jump < 0.05, "a click: {max_jump}");
        assert!(left[1000..].iter().all(|&v| v.abs() < 1e-6), "silent at 0");
        assert!(full > 0.3);
        j.set_volume(f32::NAN);
        assert_eq!(j.gain_target, 0.0);
        j.set_volume(9.0);
        assert_eq!(j.gain_target, 2.0);
    }

    #[test]
    fn mono_and_surround_devices() {
        let mut j = Jitter::new(PHONE_RATE, 10);
        j.push_s16le(&sine(0, 4800, 440.0), 2);
        let mut mono = vec![0.0f32; 960];
        j.render(&mut mono, 1, 48_000);
        // (left 0.5, right 0.25 amplitude: mono is their mean, 0.375)
        let r = rms(&mono[480..], 1, 0);
        assert!((r - 0.375 / 2f32.sqrt()).abs() < 0.01, "{r}");
        let mut six = vec![1.0f32; 6 * 200];
        j.render(&mut six, 6, 48_000);
        for f in six.as_chunks::<6>().0 {
            assert!(
                f[2..].iter().all(|&v| v == 0.0),
                "only front left and right"
            );
        }
        // a mono stream: both sides the same
        let mut m = Jitter::new(PHONE_RATE, 10);
        let pcm: Vec<u8> = (0..960i16).flat_map(|i| (i * 20).to_le_bytes()).collect();
        m.push_s16le(&pcm, 1);
        let mut out = vec![0.0f32; 200];
        m.render(&mut out, 2, 48_000);
        assert!(out.as_chunks::<2>().0.iter().all(|f| f[0] == f[1]));
    }

    #[test]
    fn odd_input_is_harmless() {
        let mut j = Jitter::new(0, 0);
        assert_eq!(j.in_rate(), 8_000);
        j.push_s16le(&[1, 2, 3], 2);
        assert!(j.is_empty(), "a partial frame is ignored");
        let mut out = vec![0.0f32; 7];
        j.render(&mut out, 0, 0);
        j.render(&mut [], 2, 48_000);
        assert!(pcm_ok(4096, 2, 65536));
        assert!(!pcm_ok(4098, 2, 65536));
        assert!(!pcm_ok(4096, 0, 65536));
        assert!(!pcm_ok(70_000, 2, 65536));
        let mut big = Jitter::new(192_000, u32::MAX);
        big.push_frames(&vec![[0.1, 0.1]; 1_000_000]);
        assert!(big.stats().level_ms <= MAX_MS as f32);
        big.clear();
        assert!(big.is_empty());
    }

    /// The output callback's work: a second of 48 kHz stereo at 44.1 kHz
    /// in well under a second of CPU (a debug build; the release build is
    /// tens of times faster).
    #[test]
    fn rendering_is_cheap() {
        let mut j = Jitter::new(PHONE_RATE, 50);
        let mut out = vec![0.0f32; 2 * 441];
        let t = std::time::Instant::now();
        let mut sent = 0;
        for _ in 0..1000 {
            j.push_s16le(&sine(sent, 480, 440.0), 2);
            sent += 480;
            j.render(&mut out, 2, 44_100);
        }
        // 10 s of audio
        let took = t.elapsed();
        assert!(
            took < std::time::Duration::from_secs(5),
            "10 s of audio took {took:?}"
        );
    }
}
