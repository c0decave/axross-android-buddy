//! The Clipboard page's data (docs/CLIPBOARD.md): what a clipboard holds,
//! on the phone or on this computer, its limits and how a clip is told from
//! another. Clips are secrets: they live in memory only, and every type
//! here prints sizes, never content.

pub mod concealed;
pub mod helper;
pub mod host;
pub mod live;
pub mod phone;

use std::sync::Arc;
use std::time::SystemTime;

/// The longest text taken from a clipboard.
pub const MAX_TEXT: usize = 1 << 20;
/// The longest text set on a phone (UTF-16 units: Android's binder
/// transaction carries not much more).
pub const MAX_SET_UNITS: usize = 100_000;
/// The largest picture, either way.
pub const MAX_IMAGE: usize = 20 << 20;
/// The clips of this session kept.
pub const HISTORY: usize = 10;
/// The history's pictures together stay under this.
pub const HISTORY_BYTES: usize = 60 << 20;
/// The preview's longest side.
pub const PREVIEW_SIDE: u32 = 1024;

/// What tells one clip from another: a SHA-256 over its kind and content
/// (a picture by its pixels, so that another encoding of it is the same).
pub type Key = [u8; 32];

fn digest(kind: u8, parts: &[&[u8]]) -> Key {
    let mut c = ring::digest::Context::new(&ring::digest::SHA256);
    c.update(&[kind]);
    for p in parts {
        c.update(p);
    }
    let mut k = [0u8; 32];
    k.copy_from_slice(c.finish().as_ref());
    k
}

pub fn text_key(text: &str) -> Key {
    // (a platform may change line ends)
    if text.contains('\r') {
        return digest(1, &[text.replace("\r\n", "\n").as_bytes()]);
    }
    digest(1, &[text.as_bytes()])
}

pub fn pixels_key(p: &buddy_media::Rgba) -> Key {
    digest(
        2,
        &[&p.width.to_le_bytes(), &p.height.to_le_bytes(), &p.pixels],
    )
}

/// A picture of a clipboard: its encoded bytes as they came (or as this
/// computer made them), and a small decoded copy to look at.
#[derive(Clone)]
pub struct Picture {
    pub bytes: Arc<[u8]>,
    pub mime: &'static str,
    /// The picture's size (0 x 0: a format this program cannot show).
    pub width: u32,
    pub height: u32,
    pub preview: Option<Arc<buddy_media::Rgba>>,
    pub key: Key,
}

impl PartialEq for Picture {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Picture({} {}x{}, {} bytes)",
            self.mime,
            self.width,
            self.height,
            self.bytes.len()
        )
    }
}

impl Picture {
    pub fn extension(&self) -> &'static str {
        match self.mime {
            "image/jpeg" => "jpg",
            "image/gif" => "gif",
            "image/webp" => "webp",
            _ => "png",
        }
    }

    /// The pixels in full (to put on this computer's clipboard); decoded
    /// again: a worker's job.
    pub fn pixels(&self) -> Result<buddy_media::Rgba, String> {
        let format = format_of(self.mime).ok_or_else(|| {
            "this picture's format can't be decoded here: save it as a file".to_owned()
        })?;
        buddy_media::decode_image(&self.bytes, format).map_err(|e| broken(&e))
    }
}

fn format_of(mime: &str) -> Option<image::ImageFormat> {
    match mime {
        "image/png" => Some(image::ImageFormat::Png),
        "image/jpeg" => Some(image::ImageFormat::Jpeg),
        _ => None,
    }
}

/// The type a picture's first bytes say.
pub fn sniff(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if b.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if b.len() >= 12 && b.starts_with(b"RIFF") && &b[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

fn broken(e: &str) -> String {
    log::debug!(
        "clipboard: a picture could not be decoded ({} chars of why)",
        e.len()
    );
    if e.contains("large") || e.contains("imit") {
        "the picture has more pixels than are taken (40 million, 8192 a side)".into()
    } else {
        "the picture is broken: it could not be decoded".into()
    }
}

pub const TOO_BIG_IMAGE: &str = "the picture is larger than 20 MB: not taken";
pub const TOO_BIG_TEXT: &str = "the text is longer than 1 MiB: not taken";

/// An untrusted picture checked (size, type, pixel limit before decoding)
/// and its preview made: on a worker.
pub fn picture(bytes: Vec<u8>) -> Result<Picture, String> {
    if bytes.len() > MAX_IMAGE {
        return Err(TOO_BIG_IMAGE.into());
    }
    let mime = sniff(&bytes).ok_or("it is not a picture (PNG, JPEG, GIF or WebP)")?;
    let Some(format) = format_of(mime) else {
        let key = digest(3, &[&bytes]);
        return Ok(Picture {
            bytes: bytes.into(),
            mime,
            width: 0,
            height: 0,
            preview: None,
            key,
        });
    };
    let full = buddy_media::decode_image(&bytes, format).map_err(|e| broken(&e))?;
    let key = pixels_key(&full);
    let (width, height) = (full.width, full.height);
    let preview = buddy_media::fit(full, PREVIEW_SIDE)?;
    Ok(Picture {
        bytes: bytes.into(),
        mime,
        width,
        height,
        preview: Some(Arc::new(preview)),
        key,
    })
}

/// A picture of pixels (this computer's clipboard), as a PNG.
pub fn picture_of(p: buddy_media::Rgba) -> Result<Picture, String> {
    let (w, h) = (p.width, p.height);
    if w == 0 || h == 0 || w > buddy_media::MAX_SIDE || h > buddy_media::MAX_SIDE {
        return Err("the picture has more pixels than are taken (40 million, 8192 a side)".into());
    }
    if u64::from(w) * u64::from(h) > buddy_media::MAX_PIXELS
        || p.pixels.len() as u64 != u64::from(w) * u64::from(h) * 4
    {
        return Err("the picture has more pixels than are taken (40 million, 8192 a side)".into());
    }
    let key = pixels_key(&p);
    let buf = image::RgbaImage::from_raw(w, h, p.pixels.clone()).ok_or("a broken picture")?;
    let mut png = std::io::Cursor::new(Vec::new());
    buf.write_to(&mut png, image::ImageFormat::Png)
        .map_err(|_| "the picture could not be written as PNG")?;
    let bytes = png.into_inner();
    if bytes.len() > MAX_IMAGE {
        return Err(TOO_BIG_IMAGE.into());
    }
    let preview = buddy_media::fit(p, PREVIEW_SIDE)?;
    Ok(Picture {
        bytes: bytes.into(),
        mime: "image/png",
        width: w,
        height: h,
        preview: Some(Arc::new(preview)),
        key,
    })
}

#[derive(Clone, PartialEq)]
pub enum Content {
    Empty,
    Text {
        text: Arc<str>,
        /// What else the clip holds and is only named (html, uri, more).
        also: Vec<&'static str>,
        /// Cut by the phone's side.
        truncated: bool,
    },
    Image(Picture),
    /// Marked sensitive on the phone: not fetched.
    Sensitive,
    /// Named, never opened (files, an address, an intent).
    Named(&'static str),
    /// There is something, but it is not taken: why.
    Refused(String),
}

impl std::fmt::Debug for Content {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Content::Empty => f.write_str("Empty"),
            Content::Text { text, .. } => write!(f, "Text({} bytes)", text.len()),
            Content::Image(p) => p.fmt(f),
            Content::Sensitive => f.write_str("Sensitive"),
            Content::Named(n) => write!(f, "Named({n})"),
            Content::Refused(_) => f.write_str("Refused"),
        }
    }
}

impl Content {
    pub fn text(text: impl Into<Arc<str>>) -> Content {
        Content::Text {
            text: text.into(),
            also: Vec::new(),
            truncated: false,
        }
    }

    /// What it is told by, when it can be carried across.
    pub fn key(&self) -> Option<Key> {
        match self {
            Content::Text { text, .. } => Some(text_key(text)),
            Content::Image(p) => Some(p.key),
            _ => None,
        }
    }

    pub fn size(&self) -> usize {
        match self {
            Content::Text { text, .. } => text.len(),
            Content::Image(p) => p.bytes.len() + p.preview.as_ref().map_or(0, |v| v.pixels.len()),
            _ => 0,
        }
    }
}

/// A clip as it was read.
#[derive(Clone, Debug, PartialEq)]
pub struct Clip {
    pub content: Content,
    /// The phone's own timestamp of the clip (0: none, or this computer's).
    pub stamp: u64,
    /// A sensitive clip the phone gave because the user asked.
    pub revealed: bool,
    /// Sensitive (revealed, or marked on this computer): the mark goes where
    /// the clip goes; never sent or copied by live; masked until asked.
    pub secret: bool,
    /// The computer's secret mark could not be read: live does not send it.
    pub unsure: bool,
    pub at: SystemTime,
    /// [`Content::key`], worked out once where the clip is made (a text's is
    /// a hash of up to 1 MiB: not once a frame).
    key: Option<Key>,
}

impl Clip {
    pub fn new(content: Content, stamp: u64) -> Clip {
        Clip {
            key: content.key(),
            content,
            stamp,
            revealed: false,
            secret: false,
            unsure: false,
            at: SystemTime::now(),
        }
    }

    /// What the clip is told by (the content is not changed after it is
    /// made).
    pub fn key(&self) -> Option<Key> {
        self.key
    }
}

/// The recent clips of this session: newest first, at most [`HISTORY`] and
/// [`HISTORY_BYTES`], in memory only.
#[derive(Default)]
pub struct History {
    pub items: std::collections::VecDeque<(String, Clip)>,
}

impl History {
    /// Kept when it can be carried across. (A sensitive one is listed
    /// masked: [`Secrets`].)
    pub fn add(&mut self, from: &str, clip: &Clip) {
        let Some(key) = clip.key() else {
            return;
        };
        // (seen again - a clip buddy carried across, say: where it first
        // came from stays)
        let from = self
            .items
            .iter()
            .find(|(_, c)| c.key() == Some(key))
            .map_or_else(|| from.to_owned(), |(f, _)| f.clone());
        self.items.retain(|(_, c)| c.key() != Some(key));
        self.items.push_front((from, clip.clone()));
        self.items.truncate(HISTORY);
        let mut total = 0;
        let mut keep = 0;
        for (_, c) in &self.items {
            total += c.content.size();
            if total > HISTORY_BYTES && keep > 0 {
                break;
            }
            keep += 1;
        }
        self.items.truncate(keep);
    }

    pub fn forget(&mut self) {
        self.items.clear();
    }
}

/// What is known to be a secret, by key: whatever carries one of these is
/// sensitive, however it came to be where it is (read back from this
/// computer's clipboard, the recent list, typed again).
#[derive(Default)]
pub struct Secrets(std::collections::HashSet<Key>);

impl Secrets {
    pub fn mark(&mut self, key: Key) {
        self.0.insert(key);
    }

    pub fn has(&self, key: Option<Key>) -> bool {
        key.is_some_and(|k| self.0.contains(&k))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clip_seen_again_keeps_where_it_first_came_from() {
        let mut h = History::default();
        let clip = Clip::new(Content::text("carried".to_owned()), 1);
        h.add("Pixel 9", &clip);
        h.add("This computer", &clip);
        assert_eq!(h.items.len(), 1);
        assert_eq!(h.items[0].0, "Pixel 9");
    }

    fn png(w: u32, h: u32) -> Vec<u8> {
        picture_of(buddy_media::Rgba {
            width: w,
            height: h,
            pixels: vec![200; (w * h * 4) as usize],
        })
        .unwrap()
        .bytes
        .to_vec()
    }

    #[test]
    fn a_picture_is_told_by_its_pixels_and_shown_small() {
        let p = picture(png(2000, 100)).unwrap();
        assert_eq!((p.width, p.height), (2000, 100));
        assert_eq!(p.preview.as_ref().unwrap().width, PREVIEW_SIDE);
        let again = picture_of(p.pixels().unwrap()).unwrap();
        assert_eq!(again.key, p.key);
    }

    #[test]
    fn broken_and_oversized_pictures_are_refused_in_words() {
        let mut broken = png(20, 20);
        broken.truncate(40);
        assert!(picture(broken).unwrap_err().contains("broken"));
        assert!(
            picture(b"<svg/>".to_vec())
                .unwrap_err()
                .contains("not a picture")
        );
        assert_eq!(picture(vec![0; MAX_IMAGE + 1]).unwrap_err(), TOO_BIG_IMAGE);
        // (a header that claims too many pixels: refused before decoding)
        let mut huge = png(8, 8);
        huge[16..20].copy_from_slice(&60_000u32.to_be_bytes());
        let crc = crc32(&huge[12..29]);
        huge[29..33].copy_from_slice(&crc.to_be_bytes());
        assert!(picture(huge).unwrap_err().contains("pixels"));
    }

    fn crc32(b: &[u8]) -> u32 {
        !b.iter().fold(!0u32, |mut c, &x| {
            c ^= u32::from(x);
            for _ in 0..8 {
                c = (c >> 1) ^ (0xedb8_8320 & 0u32.wrapping_sub(c & 1));
            }
            c
        })
    }

    #[test]
    fn printing_a_clip_shows_no_content() {
        let c = Clip::new(Content::text("hunter2-secret"), 4);
        let s = format!("{c:?}");
        assert!(!s.contains("hunter2"), "{s}");
        assert!(s.contains("14 bytes"));
    }

    #[test]
    fn the_history_keeps_ten_without_repeats() {
        let mut h = History::default();
        for i in 0..15 {
            h.add("Phone", &Clip::new(Content::text(format!("{i}")), i));
        }
        h.add("Phone", &Clip::new(Content::text("14"), 20));
        assert_eq!(h.items.len(), HISTORY);
        assert_eq!(h.items[0].1.content, Content::text("14"));
        // (not fetched: nothing to keep)
        h.add("Phone", &Clip::new(Content::Sensitive, 31));
        assert_eq!(h.items[0].1.content, Content::text("14"));
        h.forget();
        assert!(h.items.is_empty());
    }
}
