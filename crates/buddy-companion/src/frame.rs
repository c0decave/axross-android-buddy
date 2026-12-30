//! Frames: `length u32 BE | kind u8 | payload`, kinds JSON (1), BLOB (2)
//! and - from the companion only - MEDIA (3, revision 3).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

use buddy_adb::{AdbError, Conn, Result};
use crossbeam_channel::{Receiver, Sender, TryRecvError, TrySendError};

pub const KIND_JSON: u8 = 1;
pub const KIND_BLOB: u8 = 2;
pub const KIND_MEDIA: u8 = 3;
/// A relay frame (PROTOCOL.md section 14): only inside the sealed channel,
/// and only on a session that enabled the relay.
pub const KIND_RELAY: u8 = 0x10;
pub const MAX_FRAME: usize = 16 * 1024 * 1024;
/// The largest JSON frame this client sends (the companion's limit).
pub const MAX_JSON_OUT: usize = 4 * 1024 * 1024;
pub const MEDIA_HEADER: usize = 14;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaType {
    Config,
    H264,
    Jpeg,
    /// Never on the wire: `screencap`'s raw output (the ADB mirror's
    /// pictures through the same pipeline).
    ScreencapRaw,
    /// Never on the wire: a PNG (`screencap -p`, the older phones' way).
    Png,
    Other(u8),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaFrame {
    pub stream: u32,
    pub kind: MediaType,
    pub key: bool,
    pub pts_us: u64,
    pub data: Vec<u8>,
    /// When its last byte arrived here.
    pub at: Instant,
}

impl MediaFrame {
    /// A picture that later ones depend on not being lost (an H.264
    /// delta); everything else stands on its own.
    pub fn is_delta(&self) -> bool {
        self.kind == MediaType::H264 && !self.key
    }
}

/// The media queue's state (design 9.2): JPEG and screenshots drop the
/// oldest; H.264 never drops a delta from the middle - when the queue is
/// full the new delta goes, and every delta after it, until a key frame
/// (which then clears the queue of everything older): a slow consumer sees
/// fewer pictures, never broken ones. A key frame is asked for at the gap
/// and again every [`KEY_AGAIN`] while it is still waited for
/// ([`MediaGate::take_key_request`]): a request can be lost on the way or
/// by the encoder, and the phone's safety key frame may be 10 s away.
#[derive(Debug, Default)]
pub struct MediaGate {
    need_key: AtomicBool,
    want_key: AtomicBool,
    dropped: AtomicU64,
    /// When a key frame was last asked for (the gap's first request on).
    key_asked: std::sync::Mutex<Option<Instant>>,
}

/// A key frame still waited for is asked for again this often.
pub const KEY_AGAIN: std::time::Duration = std::time::Duration::from_secs(1);

impl MediaGate {
    /// Frames let go so far.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Whether a key frame should be asked for now: at a gap, and again
    /// every [`KEY_AGAIN`] while one is still waited for.
    pub fn take_key_request(&self) -> bool {
        self.take_key_request_at(Instant::now())
    }

    /// [`MediaGate::take_key_request`] at `now`.
    pub fn take_key_request_at(&self, now: Instant) -> bool {
        let first = self.want_key.swap(false, Ordering::AcqRel);
        let mut asked = self.key_asked.lock().unwrap_or_else(|e| e.into_inner());
        let again = self.need_key.load(Ordering::Acquire)
            && asked.is_some_and(|t| now.saturating_duration_since(t) >= KEY_AGAIN);
        if first || again {
            *asked = Some(now);
            return true;
        }
        false
    }

    /// The consumer lost the stream (a decode error): deltas wait for the
    /// next key frame, which is asked for.
    pub fn lost(&self) {
        if !self.need_key.swap(true, Ordering::AcqRel) {
            self.want_key.store(true, Ordering::Release);
        }
    }

    pub fn waiting_for_key(&self) -> bool {
        self.need_key.load(Ordering::Acquire)
    }

    /// `m` into the queue, never waiting.
    pub fn offer(&self, tx: &Sender<MediaFrame>, rx: &Receiver<MediaFrame>, m: MediaFrame) {
        let drop1 = || {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        };
        if m.is_delta() {
            if self.need_key.load(Ordering::Acquire) {
                drop1();
                return;
            }
            match tx.try_send(m) {
                Ok(()) | Err(TrySendError::Disconnected(_)) => {}
                Err(TrySendError::Full(_)) => {
                    drop1();
                    self.lost();
                }
            }
            return;
        }
        let key_like = m.kind == MediaType::H264 || m.kind == MediaType::Config;
        if m.kind == MediaType::H264 {
            self.need_key.store(false, Ordering::Release);
        }
        let mut m = m;
        loop {
            match tx.try_send(m) {
                Ok(()) | Err(TrySendError::Disconnected(_)) => return,
                Err(TrySendError::Full(back)) => {
                    m = back;
                    if key_like {
                        // (a key frame makes everything older needless -
                        // but a config frame before it is kept)
                        let mut config = None;
                        loop {
                            match rx.try_recv() {
                                Ok(old) if old.kind == MediaType::Config => config = Some(old),
                                Ok(_) => drop1(),
                                Err(TryRecvError::Empty) => break,
                                Err(TryRecvError::Disconnected) => return,
                            }
                        }
                        if let Some(c) = config
                            && m.kind != MediaType::Config
                        {
                            let _ = tx.try_send(c);
                        }
                    } else {
                        // the newest wins: the oldest goes
                        drop1();
                        match rx.try_recv() {
                            Ok(_) | Err(TryRecvError::Empty) => {}
                            Err(TryRecvError::Disconnected) => return,
                        }
                    }
                }
            }
        }
    }
}

#[derive(Debug)]
pub enum Frame {
    Json(Vec<u8>),
    Blob {
        id: u32,
        last: bool,
        data: Vec<u8>,
    },
    Media(MediaFrame),
    /// The payload (type, sid, body) of a relay frame.
    Relay(Vec<u8>),
}

/// Where frames are read from.
pub trait Source {
    /// Some bytes, as many as are there (0: the end).
    fn read_some(&mut self, buf: &mut [u8]) -> Result<usize>;

    /// All of `buf`, or an error.
    fn read_exact(&mut self, buf: &mut [u8]) -> Result<()>;
}

impl Source for Conn {
    fn read_some(&mut self, buf: &mut [u8]) -> Result<usize> {
        Conn::read_some(self, buf)
    }
    fn read_exact(&mut self, buf: &mut [u8]) -> Result<()> {
        Conn::read_exact(self, buf)
    }
}

/// A source read ahead: what has arrived is taken in one call and handed out
/// frame by frame. It never waits for more than the caller asked for. Only
/// for a source that nobody else reads from afterwards.
pub struct Buffered<'a, S> {
    inner: &'a mut S,
    buf: Box<[u8]>,
    start: usize,
    end: usize,
}

/// Read ahead at most this much.
const READ_AHEAD: usize = 64 * 1024;

impl<'a, S: Source> Buffered<'a, S> {
    pub fn new(inner: &'a mut S) -> Buffered<'a, S> {
        Buffered {
            inner,
            buf: vec![0; READ_AHEAD].into_boxed_slice(),
            start: 0,
            end: 0,
        }
    }
}

impl<S: Source> Source for Buffered<'_, S> {
    fn read_some(&mut self, out: &mut [u8]) -> Result<usize> {
        if self.start == self.end {
            // (a large read with nothing held goes straight to its place)
            if out.len() >= self.buf.len() {
                return self.inner.read_some(out);
            }
            self.end = self.inner.read_some(&mut self.buf)?;
            self.start = 0;
        }
        let n = out.len().min(self.end - self.start);
        out[..n].copy_from_slice(&self.buf[self.start..self.start + n]);
        self.start += n;
        Ok(n)
    }

    fn read_exact(&mut self, out: &mut [u8]) -> Result<()> {
        let mut off = 0;
        while off < out.len() {
            // (with nothing held, the rest of a large read is the source's)
            if self.start == self.end && out.len() - off >= self.buf.len() {
                return self.inner.read_exact(&mut out[off..]);
            }
            let n = self.read_some(&mut out[off..])?;
            if n == 0 {
                // (the source says it, and notes the broken link, as it does
                // for its own reads)
                return self.inner.read_exact(&mut out[off..]);
            }
            off += n;
        }
        Ok(())
    }
}

/// One frame; None at a clean end of the stream (before a frame's first byte).
pub fn read(conn: &mut impl Source) -> Result<Option<Frame>> {
    let mut head = [0u8; 5];
    if conn.read_some(&mut head[..1])? == 0 {
        return Ok(None);
    }
    conn.read_exact(&mut head[1..])?;
    let len = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
    if len == 0 || len > MAX_FRAME {
        return Err(AdbError::Protocol("a frame length out of range".into()));
    }
    let kind = head[4];
    if !matches!(kind, KIND_JSON | KIND_BLOB | KIND_MEDIA) {
        return Err(AdbError::Protocol("an unknown frame kind".into()));
    }
    if kind == KIND_MEDIA {
        // (the header apart, the picture read straight into its own buffer:
        // no copy of it)
        if len - 1 < MEDIA_HEADER {
            return Err(AdbError::Protocol(
                "a MEDIA frame shorter than its header".into(),
            ));
        }
        let mut h = [0u8; MEDIA_HEADER];
        conn.read_exact(&mut h)?;
        let mut data = vec![0u8; len - 1 - MEDIA_HEADER];
        conn.read_exact(&mut data)?;
        return Ok(Some(Frame::Media(media_from(&h, data))));
    }
    let mut payload = vec![0u8; len - 1];
    conn.read_exact(&mut payload)?;
    decode(kind, payload).map(Some)
}

/// A frame's payload as the frame it is (JSON, a blob chunk, a MEDIA frame).
fn decode(kind: u8, mut payload: Vec<u8>) -> Result<Frame> {
    match kind {
        KIND_JSON => Ok(Frame::Json(payload)),
        // (the clear reader refuses the kind before it gets here)
        KIND_RELAY if payload.len() <= crate::relay::codec::MAX_PAYLOAD => {
            Ok(Frame::Relay(payload))
        }
        KIND_MEDIA => {
            if payload.len() < MEDIA_HEADER {
                return Err(AdbError::Protocol(
                    "a MEDIA frame shorter than its header".into(),
                ));
            }
            let h: [u8; MEDIA_HEADER] = payload[..MEDIA_HEADER].try_into().unwrap();
            Ok(Frame::Media(media_from(
                &h,
                payload[MEDIA_HEADER..].to_vec(),
            )))
        }
        KIND_BLOB => {
            if payload.len() < 5 {
                return Err(AdbError::Protocol(
                    "a blob chunk shorter than its header".into(),
                ));
            }
            let id = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
            let flags = payload[4];
            if id == 0 || flags & !1 != 0 {
                return Err(AdbError::Protocol("a bad blob chunk".into()));
            }
            payload.drain(..5);
            Ok(Frame::Blob {
                id,
                last: flags & 1 != 0,
                data: payload,
            })
        }
        _ => Err(AdbError::Protocol("an unknown frame kind".into())),
    }
}

/// [`read`] on a session whose frames are sealed ([`crate::secure`]): every
/// frame must be one, and must open under the next counter - a frame in the
/// clear, a changed one, a replayed one ends the session.
pub fn read_sealed(
    conn: &mut impl Source,
    opener: &mut Option<crate::secure::Half>,
) -> Result<Option<Frame>> {
    let Some(half) = opener else {
        return read(conn);
    };
    let mut head = [0u8; 5];
    if conn.read_some(&mut head[..1])? == 0 {
        return Ok(None);
    }
    conn.read_exact(&mut head[1..])?;
    let len = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
    // (the inner frame's kind byte and the tag come on top of the payload)
    if !(2 + 16..=MAX_FRAME + 17).contains(&len) {
        return Err(AdbError::Protocol("a frame length out of range".into()));
    }
    if head[4] != crate::secure::KIND_SEALED {
        return Err(AdbError::Protocol(
            "a frame in the clear on an encrypted session".into(),
        ));
    }
    let mut sealed = vec![0u8; len - 1];
    conn.read_exact(&mut sealed)?;
    let inner = half
        .open(sealed)
        .ok_or_else(|| AdbError::Protocol("a frame that does not authenticate".into()))?;
    let Some((kind, payload)) = inner.split_first() else {
        return Err(AdbError::Protocol("an empty sealed frame".into()));
    };
    decode(*kind, payload.to_vec()).map(Some)
}

fn media_from(h: &[u8; MEDIA_HEADER], data: Vec<u8>) -> MediaFrame {
    let stream = u32::from_be_bytes([h[0], h[1], h[2], h[3]]);
    let kind = match h[4] {
        1 => MediaType::Config,
        2 => MediaType::H264,
        3 => MediaType::Jpeg,
        t => MediaType::Other(t),
    };
    MediaFrame {
        stream,
        kind,
        key: h[5] & 1 != 0,
        pts_us: u64::from_be_bytes(h[6..14].try_into().unwrap()),
        data,
        at: Instant::now(),
    }
}

#[cfg(test)]
fn parse_media(p: Vec<u8>) -> Result<MediaFrame> {
    if p.len() < MEDIA_HEADER {
        return Err(AdbError::Protocol(
            "a MEDIA frame shorter than its header".into(),
        ));
    }
    let h: [u8; MEDIA_HEADER] = p[..MEDIA_HEADER].try_into().unwrap();
    Ok(media_from(&h, p[MEDIA_HEADER..].to_vec()))
}

/// A JSON frame's bytes.
pub fn json(v: &serde_json::Value) -> Result<Vec<u8>> {
    let text = serde_json::to_vec(v).map_err(|e| AdbError::Protocol(e.to_string()))?;
    if text.len() > MAX_JSON_OUT {
        return Err(AdbError::TooLarge("the request"));
    }
    let mut out = Vec::with_capacity(5 + text.len());
    out.extend_from_slice(&((text.len() + 1) as u32).to_be_bytes());
    out.push(KIND_JSON);
    out.extend_from_slice(&text);
    Ok(out)
}

/// A MEDIA frame's bytes (the fakes and the tests write them).
pub fn media(m: &MediaFrame) -> Vec<u8> {
    let t = match m.kind {
        MediaType::Config => 1,
        MediaType::H264 => 2,
        MediaType::Jpeg => 3,
        MediaType::ScreencapRaw | MediaType::Png => 0,
        MediaType::Other(t) => t,
    };
    let mut out = Vec::with_capacity(5 + MEDIA_HEADER + m.data.len());
    out.extend_from_slice(&((1 + MEDIA_HEADER + m.data.len()) as u32).to_be_bytes());
    out.push(KIND_MEDIA);
    out.extend_from_slice(&m.stream.to_be_bytes());
    out.push(t);
    out.push(m.key as u8);
    out.extend_from_slice(&m.pts_us.to_be_bytes());
    out.extend_from_slice(&m.data);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A source that hands out at most `most` bytes a call, and counts them.
    struct Calls {
        data: Vec<u8>,
        at: usize,
        most: usize,
        calls: usize,
    }

    impl Source for Calls {
        fn read_some(&mut self, buf: &mut [u8]) -> Result<usize> {
            self.calls += 1;
            let n = buf.len().min(self.most).min(self.data.len() - self.at);
            buf[..n].copy_from_slice(&self.data[self.at..self.at + n]);
            self.at += n;
            Ok(n)
        }
        fn read_exact(&mut self, buf: &mut [u8]) -> Result<()> {
            let mut off = 0;
            while off < buf.len() {
                let n = self.read_some(&mut buf[off..])?;
                if n == 0 {
                    return Err(AdbError::Protocol("the connection ended early".into()));
                }
                off += n;
            }
            Ok(())
        }
    }

    /// What has arrived is read in one call, not three a frame; and frames
    /// that arrive in pieces come out whole.
    #[test]
    fn frames_that_wait_are_read_ahead_and_pieces_are_put_together() {
        let bytes: Vec<u8> = (0..100)
            .flat_map(|i| json(&serde_json::json!({"n": i})).unwrap())
            .collect();
        for (most, at_most) in [(usize::MAX, 2), (7, usize::MAX)] {
            let mut src = Calls {
                data: bytes.clone(),
                at: 0,
                most,
                calls: 0,
            };
            let mut buffered = Buffered::new(&mut src);
            for i in 0..100 {
                match read(&mut buffered).unwrap() {
                    Some(Frame::Json(b)) => assert_eq!(b, format!("{{\"n\":{i}}}").as_bytes()),
                    f => panic!("{f:?}"),
                }
            }
            assert!(read(&mut buffered).unwrap().is_none());
            assert!(src.calls <= at_most, "{} reads", src.calls);
        }
    }

    /// The companion's own test vector (RemoteTest.mediaFrameLayout).
    #[test]
    fn media_layout_matches_the_companion() {
        let m = MediaFrame {
            stream: 5,
            kind: MediaType::H264,
            key: true,
            pts_us: 0x01_0203_0405,
            data: vec![9, 8, 7],
            at: Instant::now(),
        };
        assert_eq!(
            media(&m),
            vec![
                0, 0, 0, 18, 3, 0, 0, 0, 5, 2, 1, 0, 0, 0, 1, 2, 3, 4, 5, 9, 8, 7
            ]
        );
        let back = parse_media(media(&m)[5..].to_vec()).unwrap();
        assert_eq!(back, MediaFrame { at: back.at, ..m });
    }

    #[test]
    fn json_frames() {
        let f = json(&serde_json::json!({"id": 1})).unwrap();
        assert_eq!(&f[..5], &[0, 0, 0, 9, 1]);
        assert_eq!(&f[5..], br#"{"id":1}"#);
    }

    fn mf(kind: MediaType, key: bool, n: u8) -> MediaFrame {
        MediaFrame {
            stream: 1,
            kind,
            key,
            pts_us: n as u64,
            data: vec![n],
            at: Instant::now(),
        }
    }

    fn queue(rx: &Receiver<MediaFrame>) -> Vec<(MediaType, u8)> {
        rx.try_iter().map(|m| (m.kind, m.data[0])).collect()
    }

    /// A key frame still waited for is asked for again every KEY_AGAIN
    /// (review of companion 0.4.1, F2: a lost request froze the picture
    /// until the phone's safety key frame); none once it came.
    #[test]
    fn a_key_frame_waited_for_is_asked_again_every_second() {
        let (tx, rx) = crossbeam_channel::bounded(8);
        let g = MediaGate::default();
        let t0 = Instant::now();
        assert!(!g.take_key_request_at(t0), "no gap: nothing asked");
        g.lost();
        assert!(g.take_key_request_at(t0), "the gap: asked");
        assert!(!g.take_key_request_at(t0 + KEY_AGAIN / 2));
        assert!(
            g.take_key_request_at(t0 + KEY_AGAIN),
            "still waited for: asked again"
        );
        assert!(!g.take_key_request_at(t0 + KEY_AGAIN + KEY_AGAIN / 2));
        assert!(g.take_key_request_at(t0 + KEY_AGAIN * 2));
        // (deltas still wait)
        g.offer(&tx, &rx, mf(MediaType::H264, false, 1));
        assert!(queue(&rx).is_empty());
        // the key frame came: nothing more asked
        g.offer(&tx, &rx, mf(MediaType::H264, true, 2));
        assert!(!g.waiting_for_key());
        assert!(!g.take_key_request_at(t0 + KEY_AGAIN * 5));
        // a new gap is asked for at once again
        g.lost();
        assert!(g.take_key_request_at(t0 + KEY_AGAIN * 5));
    }

    /// JPEG: the newest wins, the oldest goes.
    #[test]
    fn jpeg_drops_the_oldest() {
        let (tx, rx) = crossbeam_channel::bounded(2);
        let g = MediaGate::default();
        for n in 1..=4 {
            g.offer(&tx, &rx, mf(MediaType::Jpeg, true, n));
        }
        assert_eq!(queue(&rx), vec![(MediaType::Jpeg, 3), (MediaType::Jpeg, 4)]);
        assert_eq!(g.dropped(), 2);
        assert!(!g.take_key_request());
    }

    /// H.264: a full queue drops the new delta and every later one until a
    /// key frame (asked for once); the key frame clears what is older but
    /// keeps its config.
    #[test]
    fn h264_drops_to_the_next_key_frame() {
        use MediaType::{Config, H264};
        let (tx, rx) = crossbeam_channel::bounded(3);
        let g = MediaGate::default();
        g.offer(&tx, &rx, mf(Config, true, 1));
        g.offer(&tx, &rx, mf(H264, true, 2));
        g.offer(&tx, &rx, mf(H264, false, 3));
        g.offer(&tx, &rx, mf(H264, false, 4)); // full: dropped, gap
        assert!(g.waiting_for_key());
        assert!(g.take_key_request());
        assert!(!g.take_key_request(), "asked once per gap");
        g.offer(&tx, &rx, mf(H264, false, 5)); // after the gap: dropped
        g.offer(&tx, &rx, mf(Config, true, 6)); // full: the queue cleared
        g.offer(&tx, &rx, mf(H264, true, 7));
        assert!(!g.waiting_for_key());
        g.offer(&tx, &rx, mf(H264, false, 8));
        assert_eq!(
            queue(&rx),
            vec![(Config, 6), (H264, 7), (H264, 8)],
            "the old pictures went, the new config and key came"
        );
        // a key frame alone into a full queue keeps the config that waits
        g.offer(&tx, &rx, mf(Config, true, 9));
        g.offer(&tx, &rx, mf(H264, false, 10));
        g.offer(&tx, &rx, mf(H264, false, 11));
        g.offer(&tx, &rx, mf(H264, true, 12));
        assert_eq!(queue(&rx), vec![(Config, 9), (H264, 12)]);
        // the decoder lost it: the deltas wait, a key frame is asked for
        g.lost();
        assert!(g.take_key_request());
        g.offer(&tx, &rx, mf(H264, false, 13));
        assert!(rx.is_empty());
    }
}
