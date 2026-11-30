//! Recording the stream: JPEG frames as they came, in an MJPEG AVI
//! (RIFF: `hdrl` with one video stream, `movi` with `00dc` chunks, `idx1`).
//! Players (VLC, mpv, ffmpeg) take it as it is; the sizes are written at
//! the end, so a recording cut by a crash still plays in most of them.

use std::io::{self, Seek, SeekFrom, Write};

pub struct MjpegWriter<W: Write + Seek> {
    out: W,
    width: u32,
    height: u32,
    fps: u32,
    frames: u32,
    max_size: u32,
    /// (offset from `movi`'s fourcc, size) of each frame.
    index: Vec<(u32, u32)>,
    movi_start: u64,
    movi_pos: u32,
}

fn u32le(v: u32) -> [u8; 4] {
    v.to_le_bytes()
}

/// The largest AVI written (RIFF's 32-bit sizes; a new file after that).
pub const MAX_BYTES: u64 = 0xF000_0000;

impl<W: Write + Seek> MjpegWriter<W> {
    /// Starts a file for pictures of `width` x `height` at about `fps`.
    pub fn new(mut out: W, width: u32, height: u32, fps: u32) -> io::Result<Self> {
        let fps = fps.clamp(1, 120);
        // the headers, sizes filled in by finish()
        let mut h = Vec::new();
        h.extend_from_slice(b"RIFF");
        h.extend_from_slice(&u32le(0));
        h.extend_from_slice(b"AVI LIST");
        h.extend_from_slice(&u32le(4 + 8 + 56 + 8 + 4 + 8 + 56 + 8 + 40));
        h.extend_from_slice(b"hdrlavih");
        h.extend_from_slice(&u32le(56));
        h.extend_from_slice(&u32le(1_000_000 / fps)); // µs per frame
        h.extend_from_slice(&u32le(0)); // max bytes per second
        h.extend_from_slice(&u32le(0)); // padding
        h.extend_from_slice(&u32le(0x10)); // AVIF_HASINDEX
        h.extend_from_slice(&u32le(0)); // total frames (later)
        h.extend_from_slice(&u32le(0)); // initial frames
        h.extend_from_slice(&u32le(1)); // streams
        h.extend_from_slice(&u32le(0)); // suggested buffer size
        h.extend_from_slice(&u32le(width));
        h.extend_from_slice(&u32le(height));
        h.extend_from_slice(&[0u8; 16]);
        h.extend_from_slice(b"LIST");
        h.extend_from_slice(&u32le(4 + 8 + 56 + 8 + 40));
        h.extend_from_slice(b"strlstrh");
        h.extend_from_slice(&u32le(56));
        h.extend_from_slice(b"vidsMJPG");
        h.extend_from_slice(&u32le(0)); // flags
        h.extend_from_slice(&u32le(0)); // priority, language
        h.extend_from_slice(&u32le(0)); // initial frames
        h.extend_from_slice(&u32le(1)); // scale
        h.extend_from_slice(&u32le(fps)); // rate
        h.extend_from_slice(&u32le(0)); // start
        h.extend_from_slice(&u32le(0)); // length (later)
        h.extend_from_slice(&u32le(0)); // suggested buffer size
        h.extend_from_slice(&u32le(u32::MAX)); // quality
        h.extend_from_slice(&u32le(0)); // sample size
        h.extend_from_slice(&[0u8; 8]); // frame rectangle
        h.extend_from_slice(b"strf");
        h.extend_from_slice(&u32le(40));
        h.extend_from_slice(&u32le(40)); // BITMAPINFOHEADER
        h.extend_from_slice(&u32le(width));
        h.extend_from_slice(&u32le(height));
        h.extend_from_slice(&1u16.to_le_bytes());
        h.extend_from_slice(&24u16.to_le_bytes());
        h.extend_from_slice(b"MJPG");
        h.extend_from_slice(&u32le(width * height * 3));
        h.extend_from_slice(&[0u8; 16]);
        h.extend_from_slice(b"LIST");
        h.extend_from_slice(&u32le(0)); // movi size (later)
        h.extend_from_slice(b"movi");
        out.write_all(&h)?;
        let movi_start = (h.len() - 4) as u64;
        Ok(MjpegWriter {
            out,
            width,
            height,
            fps,
            frames: 0,
            max_size: 0,
            index: Vec::new(),
            movi_start,
            movi_pos: 4,
        })
    }

    pub fn frames(&self) -> u32 {
        self.frames
    }

    /// Whether another frame of `len` bytes still fits the file.
    pub fn fits(&self, len: usize) -> bool {
        self.movi_start + self.movi_pos as u64 + len as u64 + 16 * (self.frames as u64 + 2)
            < MAX_BYTES
    }

    /// One JPEG picture.
    pub fn add(&mut self, jpeg: &[u8]) -> io::Result<()> {
        if !self.fits(jpeg.len()) {
            return Err(io::Error::other("the recording is full (4 GB)"));
        }
        let len = jpeg.len() as u32;
        self.out.write_all(b"00dc")?;
        self.out.write_all(&u32le(len))?;
        self.out.write_all(jpeg)?;
        if len % 2 == 1 {
            self.out.write_all(&[0])?;
        }
        self.index.push((self.movi_pos, len));
        self.movi_pos += 8 + len + len % 2;
        self.frames += 1;
        self.max_size = self.max_size.max(len);
        Ok(())
    }

    /// Writes the index and the sizes; the writer back.
    pub fn finish(mut self) -> io::Result<W> {
        self.out.write_all(b"idx1")?;
        self.out.write_all(&u32le(16 * self.index.len() as u32))?;
        for (off, len) in &self.index {
            self.out.write_all(b"00dc")?;
            self.out.write_all(&u32le(0x10))?; // AVIIF_KEYFRAME
            self.out.write_all(&u32le(*off))?;
            self.out.write_all(&u32le(*len))?;
        }
        let end = self.out.stream_position()?;
        let fix = |out: &mut W, at: u64, v: u32| -> io::Result<()> {
            out.seek(SeekFrom::Start(at))?;
            out.write_all(&u32le(v))
        };
        fix(&mut self.out, 4, (end - 8) as u32)?;
        fix(&mut self.out, 48, self.frames)?; // avih total frames
        fix(&mut self.out, 60, self.max_size)?; // avih buffer size
        fix(&mut self.out, 140, self.frames)?; // strh length
        fix(&mut self.out, 144, self.max_size)?; // strh buffer size
        fix(&mut self.out, self.movi_start - 4, self.movi_pos)?;
        self.out.seek(SeekFrom::Start(end))?;
        self.out.flush()?;
        let _ = (self.width, self.height, self.fps);
        Ok(self.out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn le(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
    }

    #[test]
    fn a_valid_riff() {
        let mut w = MjpegWriter::new(Cursor::new(Vec::new()), 320, 640, 20).unwrap();
        w.add(&[0xff, 0xd8, 1, 2, 3, 0xff, 0xd9]).unwrap();
        w.add(&[0xff, 0xd8, 0xff, 0xd9]).unwrap();
        let b = w.finish().unwrap().into_inner();
        assert_eq!(&b[0..4], b"RIFF");
        assert_eq!(le(&b, 4) as usize, b.len() - 8);
        assert_eq!(&b[8..12], b"AVI ");
        assert_eq!(&b[12..16], b"LIST");
        assert_eq!(&b[20..28], b"hdrlavih");
        assert_eq!(le(&b, 48), 2, "total frames");
        assert_eq!(le(&b, 64), 320);
        assert_eq!(le(&b, 68), 640);
        assert_eq!(&b[108..116], b"vidsMJPG");
        assert_eq!(le(&b, 140), 2, "stream length");
        // the hdrl list's size covers exactly up to movi's LIST
        let hdrl_end = 20 + le(&b, 16) as usize;
        assert_eq!(&b[hdrl_end..hdrl_end + 4], b"LIST");
        assert_eq!(&b[hdrl_end + 8..hdrl_end + 12], b"movi");
        let movi_size = le(&b, hdrl_end + 4) as usize;
        let idx = hdrl_end + 8 + movi_size;
        assert_eq!(&b[idx..idx + 4], b"idx1");
        assert_eq!(le(&b, idx + 4), 32);
        // the first index entry points at the first 00dc
        let off = le(&b, idx + 16) as usize;
        assert_eq!(&b[hdrl_end + 8 + off..hdrl_end + 8 + off + 4], b"00dc");
        assert_eq!(le(&b, idx + 20), 7);
    }
}
