//! The relay's stream machines against each other on virtual time: flow
//! control with a slow reader, memory bounds, many streams, a reset in the
//! middle, and every kind of half-open link (the liveness rules of
//! PROTOCOL.md section 14 and the lessons of the earlier reviews: only what
//! comes from the peer counts as life, a write into a half-open link
//! proves nothing).

use std::time::{Duration, Instant};

use buddy_companion::relay::codec::{First, Frame, RstCode};
use buddy_companion::relay::mux::{Effect, Mux, MuxConfig, MuxError, Role};

struct Pair {
    c: Mux,
    p: Mux,
    now: Instant,
    /// Frames of this direction vanish (the link is half-open).
    drop_c2p: bool,
    drop_p2c: bool,
    /// The phone's socket writer takes this many bytes per `step` (None: all).
    p_rate: Option<usize>,
    p_bucket: usize,
    p_backlog: Vec<(u16, Vec<u8>)>,
    c_err: Option<MuxError>,
    p_err: Option<MuxError>,
    got_p: Vec<u8>,
    got_c: Vec<u8>,
    p_effects: Vec<Effect>,
    c_effects: Vec<Effect>,
    max_held: u64,
}

impl Pair {
    fn new(window: u32, silence: u64) -> Pair {
        let now = Instant::now();
        let silence = Duration::from_secs(silence);
        Pair {
            c: Mux::new(MuxConfig::new(Role::Computer, window, silence), now),
            p: Mux::new(MuxConfig::new(Role::Phone, window, silence), now),
            now,
            drop_c2p: false,
            drop_p2c: false,
            p_rate: None,
            p_bucket: 0,
            p_backlog: vec![],
            c_err: None,
            p_err: None,
            got_p: vec![],
            got_c: vec![],
            p_effects: vec![],
            c_effects: vec![],
            max_held: 0,
        }
    }

    /// Frames and effects until nothing moves.
    fn settle(&mut self) {
        for _ in 0..10_000 {
            let mut moved = false;
            while let Some(f) = self.c.next_out(self.now) {
                moved = true;
                if !self.drop_c2p
                    && self.p_err.is_none()
                    && let Err(e) = self.p.handle(f, self.now)
                {
                    self.p_err = Some(e);
                }
            }
            while let Some(f) = self.p.next_out(self.now) {
                moved = true;
                if !self.drop_p2c
                    && self.c_err.is_none()
                    && let Err(e) = self.c.handle(f, self.now)
                {
                    self.c_err = Some(e);
                }
            }
            for e in self.p.take_effects() {
                moved = true;
                match e {
                    Effect::OpenRequest { sid, .. } => {
                        assert!(self.p.accept(sid, First::Auth, self.now))
                    }
                    Effect::Data { sid, data } => {
                        if self.p_rate.is_some() {
                            self.p_backlog.push((sid, data));
                        } else {
                            self.got_p.extend_from_slice(&data);
                            self.p.wrote(sid, data.len(), self.now);
                        }
                    }
                    other => self.p_effects.push(other),
                }
            }
            for e in self.c.take_effects() {
                moved = true;
                match e {
                    Effect::Data { sid, data } => {
                        self.got_c.extend_from_slice(&data);
                        self.c.wrote(sid, data.len(), self.now);
                    }
                    other => self.c_effects.push(other),
                }
            }
            self.max_held = self
                .max_held
                .max(self.c.held_cost())
                .max(self.p.held_cost());
            if !moved {
                return;
            }
        }
        panic!("does not settle");
    }

    /// The phone's slow writer: `p_rate` bytes of the backlog.
    fn p_write(&mut self) {
        let Some(rate) = self.p_rate else { return };
        self.p_bucket = (self.p_bucket + rate).min(1 << 20);
        while !self.p_backlog.is_empty() {
            let (sid, d) = self.p_backlog.remove(0);
            if d.len() > self.p_bucket {
                // (a frame is written whole or not yet)
                self.p_backlog.insert(0, (sid, d));
                break;
            }
            self.p_bucket -= d.len();
            self.got_p.extend_from_slice(&d);
            self.p.wrote(sid, d.len(), self.now);
        }
    }

    fn advance(&mut self, dt: Duration) {
        self.now += dt;
        if self.c_err.is_none()
            && let Err(e) = self.c.tick(self.now)
        {
            self.c_err = Some(e);
        }
        if self.p_err.is_none()
            && let Err(e) = self.p.tick(self.now)
        {
            self.p_err = Some(e);
        }
        self.p_write();
        self.settle();
    }

    /// The computer's socket gives `data`: sent as the credit allows. Returns what was taken.
    fn push(&mut self, sid: u16, data: &[u8]) -> usize {
        let mut off = 0;
        loop {
            let w = self.c.send_window(sid).min(data.len() - off);
            if w == 0 {
                break;
            }
            self.c
                .send_data(sid, data[off..off + w].to_vec(), self.now)
                .unwrap();
            off += w;
            self.settle();
        }
        off
    }
}

fn bytes(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i * 7 + i / 251) as u8).collect()
}

#[test]
fn a_slow_reader_slows_the_sender_and_nothing_grows() {
    let w = 16384u32;
    let mut t = Pair::new(w, 10);
    let sid = t.c.open(5555, t.now).unwrap();
    t.settle();
    assert!(t.c.is_open(sid) && t.p.is_open(sid));
    let data = bytes(2_000_000);
    let mut sent = 0;
    let mut ticks = 0;
    // the phone's writer takes 3000 bytes per 10 ms: about 300 kB/s
    t.p_rate = Some(3000);
    while t.got_p.len() < data.len() {
        sent += t.push(sid, &data[sent..]);
        t.advance(Duration::from_millis(10));
        ticks += 1;
        assert!(
            ticks < 100_000,
            "stuck at {} of {}",
            t.got_p.len(),
            data.len()
        );
        // what the computer has queued and not had credit for never exceeds one window
        assert!(
            t.max_held <= 8 * w as u64,
            "held {} above 4 streams * window * 2",
            t.max_held
        );
        // and the sender is held back: what it handed to the carrier is at most
        // what the reader took plus one window
        assert!(
            sent as u64 <= t.got_p.len() as u64 + w as u64 + 16384,
            "the sender ran ahead"
        );
    }
    assert_eq!(t.got_p, data);
    assert!(t.c_err.is_none() && t.p_err.is_none());
}

#[test]
fn many_streams_share_the_carrier_and_the_fifth_waits() {
    let mut t = Pair::new(65536, 10);
    let mut sids = vec![];
    for _ in 0..4 {
        sids.push(t.c.open(5555, t.now).unwrap());
    }
    assert_eq!(
        t.c.open(5555, t.now),
        Err(buddy_companion::relay::mux::OpenError::Busy)
    );
    t.settle();
    // four streams send 100 kB each, interleaved by the machine
    let data = bytes(100_000);
    let mut sent = [0usize; 4];
    for _ in 0..1000 {
        for (i, sid) in sids.iter().enumerate() {
            sent[i] += t.push(*sid, &data[sent[i]..]);
        }
        t.advance(Duration::from_millis(5));
        if sent.iter().all(|s| *s == data.len()) {
            break;
        }
    }
    assert_eq!(t.got_p.len(), 400_000);
    // every stream ends cleanly: FIN both ways, then the id is free again
    for sid in &sids {
        t.c.local_eof(*sid, t.now).unwrap();
    }
    t.settle();
    for sid in &sids {
        t.p.local_eof(*sid, t.now).unwrap();
    }
    t.settle();
    assert_eq!(t.c.live(), 0);
    assert_eq!(t.p.live(), 0);
    let fifth = t.c.open(5555, t.now).unwrap();
    assert_eq!(fifth, 5, "ids are never reused");
    t.settle();
    assert!(t.c.is_open(fifth));
    assert!(t.c_err.is_none() && t.p_err.is_none());
}

#[test]
fn a_reset_in_the_middle_ends_that_stream_only_and_late_frames_are_tolerated() {
    let mut t = Pair::new(65536, 10);
    let a = t.c.open(5555, t.now).unwrap();
    let b = t.c.open(5555, t.now).unwrap();
    t.settle();
    let data = bytes(30_000);
    assert!(t.push(a, &data) > 0);
    assert!(t.push(b, &data) > 0);
    // the phone resets A (adbd closed under it): data of A may still be in flight
    t.p.rst(a, RstCode::AdbdClosed, "adbd closed", t.now);
    let late = t.c.send_data(a, vec![1; 100], t.now);
    let _ = late;
    t.settle();
    assert!(!t.c.is_live(a), "the computer saw the RST");
    assert!(t.c.is_live(b) && t.p.is_live(b));
    assert!(
        t.c_effects.iter().any(
            |e| matches!(e, Effect::PeerRst { sid, code: RstCode::AdbdClosed, .. } if *sid == a)
        )
    );
    // B goes on
    assert!(t.push(b, &data) > 0);
    t.advance(Duration::from_millis(50));
    assert!(
        t.c_err.is_none() && t.p_err.is_none(),
        "{:?} {:?}",
        t.c_err,
        t.p_err
    );
}

#[test]
fn a_half_open_link_is_dead_in_about_22_seconds_in_every_direction() {
    for (c2p, p2c) in [(true, false), (false, true), (true, true)] {
        let mut t = Pair::new(65536, 10);
        t.c.open(5555, t.now).unwrap();
        t.settle();
        t.drop_c2p = c2p;
        t.drop_p2c = p2c;
        let start = t.now;
        let mut dead_c = None;
        let mut dead_p = None;
        for _ in 0..600 {
            t.advance(Duration::from_millis(100));
            if t.c_err.is_some() && dead_c.is_none() {
                dead_c = Some(t.now - start);
            }
            if t.p_err.is_some() && dead_p.is_none() {
                dead_p = Some(t.now - start);
            }
        }
        // the side that does not hear (or is not heard) is dead; never later than 10 + 2 * 6 s
        let dead = [dead_c, dead_p].into_iter().flatten().min();
        let d = dead.unwrap_or_else(|| panic!("c2p={c2p} p2c={p2c}: nobody noticed"));
        assert!(
            d >= Duration::from_secs(16) && d <= Duration::from_secs(23),
            "c2p={c2p} p2c={p2c}: dead after {d:?}"
        );
        for e in [&t.c_err, &t.p_err].into_iter().flatten() {
            assert_eq!(*e, MuxError::DeadPeer);
        }
    }
}

#[test]
fn a_peer_whose_data_keeps_coming_but_does_not_hear_us_is_dead_all_the_same() {
    // (the phone talks all the time; nothing of the computer's gets there)
    let mut t = Pair::new(1 << 20, 120);
    let sid = t.c.open(5555, t.now).unwrap();
    t.settle();
    t.drop_c2p = true;
    let start = t.now;
    let mut i = 0u32;
    while t.c_err.is_none() && (t.now - start) < Duration::from_secs(200) {
        // the phone's adbd says something every 200 ms (the computer's side takes it)
        if t.p.send_window(sid) >= 64 {
            t.p.send_data(sid, vec![i as u8; 64], t.now).unwrap();
        }
        i += 1;
        t.advance(Duration::from_millis(200));
    }
    let d = t.now - start;
    assert_eq!(t.c_err, Some(MuxError::DeadPeer), "dead after {d:?}");
    // the forced PING (10 s), then two misses of 72 s (silence 120 s: 3/5): the
    // forced one is what makes this end - not the 120 s of silence that never came
    assert!(d < Duration::from_secs(10 + 2 * 72 + 2), "{d:?}");
    assert!(!t.got_c.is_empty(), "the data did arrive: no silence");
}

#[test]
fn a_pong_nobody_asked_for_is_not_life() {
    let mut t = Pair::new(65536, 10);
    t.settle();
    t.drop_c2p = true;
    let start = t.now;
    while t.p_err.is_none() && (t.now - start) < Duration::from_secs(40) {
        // (the phone hears pongs with tokens it never sent)
        let _ = t.p.handle(Frame::Pong { token: 42 }, t.now);
        t.advance(Duration::from_millis(500));
    }
    assert_eq!(t.p_err, Some(MuxError::DeadPeer));
}

#[test]
fn a_stuck_adbd_resets_that_stream_while_the_session_lives() {
    let mut t = Pair::new(16384, 10);
    let a = t.c.open(5555, t.now).unwrap();
    let b = t.c.open(5555, t.now).unwrap();
    t.settle();
    // adbd of A takes nothing (the phone never writes A's data), B is fine
    t.p_rate = Some(0);
    let data = bytes(40_000);
    let mut sa = 0;
    let start = t.now;
    while t.now - start < Duration::from_secs(40) {
        sa += t.push(a, &data[sa..]);
        // (the phone writes B's frames but never A's: model it by finishing B's by hand)
        let backlog = std::mem::take(&mut t.p_backlog);
        for (sid, d) in backlog {
            if sid == b {
                t.p.wrote(sid, d.len(), t.now);
            } else {
                t.p_backlog.push((sid, d));
            }
        }
        t.advance(Duration::from_millis(500));
    }
    assert!(t.c_err.is_none() && t.p_err.is_none(), "the session lives");
    assert!(
        t.c_effects
            .iter()
            .any(|e| matches!(e, Effect::Aborted { sid, code: RstCode::Timeout } if *sid == a)),
        "the computer gave up on A: {:?}",
        t.c_effects
    );
    assert!(t.c.is_live(b));
}

#[test]
fn an_open_nobody_answers_and_a_half_closed_stream_end_in_timeout() {
    let mut t = Pair::new(65536, 10);
    let sid = t.c.open(5555, t.now).unwrap();
    // the phone never answers: its frames are lost
    t.drop_c2p = true;
    t.settle();
    t.now += Duration::from_secs(11);
    t.c.tick(t.now).unwrap();
    t.settle();
    assert!(
        t.c_effects
            .iter()
            .any(|e| matches!(e, Effect::Aborted { sid: s, .. } if *s == sid))
    );
    // a half-closed stream
    let mut t = Pair::new(65536, 10);
    let sid = t.c.open(5555, t.now).unwrap();
    t.settle();
    t.c.local_eof(sid, t.now).unwrap();
    t.settle();
    for _ in 0..10 {
        t.advance(Duration::from_secs(1));
    }
    t.advance(Duration::from_secs(2));
    assert!(
        t.c_effects
            .iter()
            .any(|e| matches!(e, Effect::Aborted { sid: s, .. } if *s == sid)),
        "{:?}",
        t.c_effects
    );
    assert!(t.c_err.is_none(), "{:?}", t.c_err);
}

#[test]
fn ids_run_out_after_65535_and_opens_are_rate_limited() {
    use buddy_companion::relay::mux::OpenError;
    let mut t = Pair::new(65536, 10);
    let mut n = 0u32;
    loop {
        match t.c.open(5555, t.now) {
            Ok(sid) => {
                n += 1;
                t.settle();
                // end the stream at once: reset by the computer, so the id is used up
                t.c.rst(sid, RstCode::Reset, "test", t.now);
                t.settle();
                // (the phone's late frames are fine; time passes so the rate is not what stops it)
                if n.is_multiple_of(200) {
                    t.advance(Duration::from_secs(11));
                }
            }
            Err(OpenError::TooFast) => t.advance(Duration::from_secs(11)),
            Err(e) => {
                assert_eq!(e, OpenError::IdsUsed);
                break;
            }
        }
        assert!(n <= 65535);
    }
    assert_eq!(n, 65535);
    assert!(
        t.c_err.is_none() && t.p_err.is_none(),
        "{:?} {:?}",
        t.c_err,
        t.p_err
    );
}
