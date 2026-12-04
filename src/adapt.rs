//! The stream's settings adapted to what the link and this computer
//! manage (H.264 only: a JPEG stream adapts by dropping): the bit rate
//! comes down when pictures are dropped on the way or the latency grows,
//! the size comes down when decoding cannot keep up; both go back up
//! after a calm stretch. Sans I/O: the link feeds it its numbers every
//! round and sends what it says (`screen.adapt`, the fast mode's
//! BITRATE/MAXSIZE).

use std::time::{Duration, Instant};

use buddy_companion::remote::{Adaptation, StreamParams};

use crate::media::StreamStats;

/// How often a decision is made.
pub const PERIOD: Duration = Duration::from_secs(2);
/// Calm periods before stepping back up.
pub const CALM: u32 = 5;
pub const MIN_BIT_RATE: u32 = 500_000;
pub const MAX_BIT_RATE: u32 = 16_000_000;
/// Latency (encoder to picture) above which the link counts as congested.
pub const LATENCY_LIMIT_MS: f32 = 150.0;
/// The share of the time the decoder may be busy.
pub const DECODE_BUSY: f32 = 0.8;
/// The sizes stepped through (the longer side), largest first.
pub const SIZES: [u32; 3] = [1280, 960, 720];

pub struct Adapt {
    on: bool,
    bit_rate: u32,
    first_rate: u32,
    size: u32,
    first_size: u32,
    last: Instant,
    dropped: u64,
    calm: u32,
}

impl Adapt {
    pub fn new(p: StreamParams, on: bool) -> Adapt {
        Adapt::at(p, on, Instant::now())
    }

    pub fn at(p: StreamParams, on: bool, now: Instant) -> Adapt {
        let size = if p.max_size == 0 { 1280 } else { p.max_size };
        Adapt {
            on,
            bit_rate: p.bit_rate,
            first_rate: p.bit_rate,
            size,
            first_size: size,
            last: now,
            dropped: 0,
            calm: 0,
        }
    }

    pub fn bit_rate(&self) -> u32 {
        self.bit_rate
    }

    pub fn size(&self) -> u32 {
        self.size
    }

    /// The round's change, when one is due.
    pub fn tick(&mut self, s: &StreamStats, dropped: u64) -> Option<Adaptation> {
        self.tick_at(s, dropped, Instant::now())
    }

    pub fn tick_at(&mut self, s: &StreamStats, dropped: u64, now: Instant) -> Option<Adaptation> {
        if !self.on || now.saturating_duration_since(self.last) < PERIOD {
            return None;
        }
        self.last = now;
        let new_drops = dropped.saturating_sub(self.dropped);
        self.dropped = dropped;
        let late = s.latency_ms.is_some_and(|l| l > LATENCY_LIMIT_MS);
        let busy = s.decode_ms * s.decoded_fps / 1000.0 > DECODE_BUSY;
        let mut out = Adaptation::default();
        if new_drops > 0 || late || busy {
            self.calm = 0;
            if new_drops > 0 || late {
                let r = (self.bit_rate as u64 * 7 / 10) as u32;
                let r = r.max(MIN_BIT_RATE);
                if r != self.bit_rate {
                    self.bit_rate = r;
                    out.bit_rate = Some(r);
                }
            }
            if busy && let Some(&smaller) = SIZES.iter().find(|&&z| z < self.size) {
                self.size = smaller;
                out.max_size = Some(smaller);
            }
        } else {
            self.calm += 1;
            if self.calm >= CALM {
                self.calm = 0;
                let cap = (self.first_rate.saturating_mul(2)).min(MAX_BIT_RATE);
                let r = ((self.bit_rate as u64 * 5 / 4) as u32).min(cap);
                if r != self.bit_rate {
                    self.bit_rate = r;
                    out.bit_rate = Some(r);
                }
                if self.size < self.first_size
                    && let Some(&bigger) = SIZES.iter().rev().find(|&&z| z > self.size)
                {
                    self.size = bigger.min(self.first_size);
                    out.max_size = Some(self.size);
                }
            }
        }
        (out != Adaptation::default()).then_some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params() -> StreamParams {
        StreamParams {
            bit_rate: 4_000_000,
            max_size: 1280,
            ..StreamParams::default()
        }
    }

    #[test]
    fn drops_lower_the_rate_and_calm_raises_it() {
        let t = Instant::now();
        let mut a = Adapt::at(params(), true, t);
        let s = StreamStats::default();
        // within the period: nothing
        assert_eq!(a.tick_at(&s, 3, t + Duration::from_millis(500)), None);
        let c = a.tick_at(&s, 3, t + PERIOD).unwrap();
        assert_eq!(c.bit_rate, Some(2_800_000));
        assert_eq!(c.max_size, None);
        // no new drops: calm periods, then up by a quarter
        let mut now = t + PERIOD;
        let mut up = None;
        for _ in 0..CALM {
            now += PERIOD;
            up = up.or(a.tick_at(&s, 3, now));
        }
        assert_eq!(up.unwrap().bit_rate, Some(3_500_000));
    }

    #[test]
    fn slow_decoding_lowers_the_size_and_calm_restores_it() {
        let t = Instant::now();
        let mut a = Adapt::at(params(), true, t);
        let busy = StreamStats {
            decode_ms: 20.0,
            decoded_fps: 60.0,
            ..Default::default()
        };
        let c = a.tick_at(&busy, 0, t + PERIOD).unwrap();
        assert_eq!((c.max_size, c.bit_rate), (Some(960), None));
        let c = a.tick_at(&busy, 0, t + PERIOD * 2).unwrap();
        assert_eq!(c.max_size, Some(720));
        assert_eq!(a.tick_at(&busy, 0, t + PERIOD * 3), None, "the smallest");
        let calm = StreamStats::default();
        let mut now = t + PERIOD * 3;
        let mut back = None;
        for _ in 0..CALM {
            now += PERIOD;
            back = back.or(a.tick_at(&calm, 0, now));
        }
        assert_eq!(back.unwrap().max_size, Some(960));
    }

    #[test]
    fn latency_counts_and_off_is_off() {
        let t = Instant::now();
        let late = StreamStats {
            latency_ms: Some(400.0),
            ..Default::default()
        };
        let mut a = Adapt::at(params(), true, t);
        assert!(a.tick_at(&late, 0, t + PERIOD).unwrap().bit_rate.is_some());
        let mut off = Adapt::at(params(), false, t);
        assert_eq!(off.tick_at(&late, 9, t + PERIOD), None);
        // never below the floor
        let mut low = Adapt::at(
            StreamParams {
                bit_rate: MIN_BIT_RATE,
                ..params()
            },
            true,
            t,
        );
        assert_eq!(low.tick_at(&late, 5, t + PERIOD), None);
    }
}
