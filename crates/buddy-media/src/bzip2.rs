//! A bzip2 decompressor (Cisco ships its OpenH264 binaries as `.bz2`):
//! written here rather than taken from a crate, as no bzip2 crate is in the
//! reviewed baseline. The input is checked against its pinned SHA-256
//! before it gets here; this still treats it as hostile - every length and
//! index is bounded, the output is capped, and each block's CRC and the
//! stream's are checked.
//!
//! The format, as bzip2 1.0 writes it: "BZh" and a level ('1'..'9', the
//! block size in 100 kB), blocks (magic 0x314159265359, the block's CRC,
//! the randomised bit, the BWT origin, the symbol map, Huffman tables and
//! their selectors, the MTF/RLE2 symbols), the end (magic 0x177245385090
//! and the combined CRC). Streams may follow one another.

const BLOCK_MAGIC: u64 = 0x3141_5926_5359;
const END_MAGIC: u64 = 0x1772_4538_5090;
const MAX_GROUPS: usize = 6;
const MAX_ALPHA: usize = 258;
const MAX_CODE_LEN: usize = 20;
/// bzip2 1.0.8 reads at most this many selectors (more are skipped).
const MAX_SELECTORS: usize = 18_002;
const GROUP_SIZE: usize = 50;

struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
    buf: u64,
    have: u32,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8]) -> Self {
        Bits {
            data,
            pos: 0,
            buf: 0,
            have: 0,
        }
    }

    fn get(&mut self, n: u32) -> Result<u32, String> {
        debug_assert!(n <= 32);
        while self.have < n {
            let b = *self
                .data
                .get(self.pos)
                .ok_or("bzip2: the data ends early")?;
            self.pos += 1;
            self.buf = (self.buf << 8) | b as u64;
            self.have += 8;
        }
        self.have -= n;
        Ok(((self.buf >> self.have) & ((1u64 << n) - 1)) as u32)
    }

    fn bit(&mut self) -> Result<bool, String> {
        Ok(self.get(1)? == 1)
    }

    fn get48(&mut self) -> Result<u64, String> {
        Ok(((self.get(24)? as u64) << 24) | self.get(24)? as u64)
    }

    /// To the next whole byte.
    fn align(&mut self) {
        self.have -= self.have % 8;
    }

    fn at_end(&self) -> bool {
        self.have < 8 && self.pos >= self.data.len()
    }
}

/// A canonical Huffman table as bzip2 builds it.
struct Table {
    limit: [i32; MAX_CODE_LEN + 2],
    base: [i32; MAX_CODE_LEN + 2],
    perm: [u16; MAX_ALPHA],
    min_len: u32,
}

impl Table {
    fn new(lengths: &[u8]) -> Result<Table, String> {
        let min = *lengths.iter().min().ok_or("bzip2: an empty table")? as usize;
        let max = *lengths.iter().max().unwrap() as usize;
        let mut t = Table {
            limit: [0; MAX_CODE_LEN + 2],
            base: [0; MAX_CODE_LEN + 2],
            perm: [0; MAX_ALPHA],
            min_len: min as u32,
        };
        let mut pp = 0;
        for len in min..=max {
            for (sym, &l) in lengths.iter().enumerate() {
                if l as usize == len {
                    t.perm[pp] = sym as u16;
                    pp += 1;
                }
            }
        }
        let mut base = [0i32; MAX_CODE_LEN + 2];
        for &l in lengths {
            base[l as usize + 1] += 1;
        }
        for i in 1..base.len() {
            base[i] += base[i - 1];
        }
        let mut vec = 0i32;
        for i in min..=max {
            vec += base[i + 1] - base[i];
            t.limit[i] = vec - 1;
            vec <<= 1;
        }
        // (longer than the longest: no code - the decode runs out)
        for i in max + 1..t.limit.len() {
            t.limit[i] = -1;
        }
        for i in min + 1..=max {
            t.base[i] = ((t.limit[i - 1] + 1) << 1) - base[i];
        }
        t.base[min] = base[min];
        Ok(t)
    }

    fn decode(&self, bits: &mut Bits<'_>, alpha: usize) -> Result<usize, String> {
        let mut n = self.min_len as usize;
        let mut v = bits.get(self.min_len)? as i32;
        while v > self.limit[n] {
            n += 1;
            if n > MAX_CODE_LEN {
                return Err("bzip2: a bad Huffman code".into());
            }
            v = (v << 1) | bits.get(1)? as i32;
        }
        let i = v - self.base[n];
        if i < 0 || i as usize >= alpha {
            return Err("bzip2: a bad Huffman code".into());
        }
        Ok(self.perm[i as usize] as usize)
    }
}

/// bzip2's CRC-32 (MSB first, polynomial 0x04c11db7).
fn crc_table() -> [u32; 256] {
    let mut t = [0u32; 256];
    for (i, e) in t.iter_mut().enumerate() {
        let mut c = (i as u32) << 24;
        for _ in 0..8 {
            c = if c & 0x8000_0000 != 0 {
                (c << 1) ^ 0x04c1_1db7
            } else {
                c << 1
            };
        }
        *e = c;
    }
    t
}

/// The whole of `data` (one or more streams), at most `max_out` bytes.
pub fn decompress(data: &[u8], max_out: usize) -> Result<Vec<u8>, String> {
    let crc = crc_table();
    let mut bits = Bits::new(data);
    let mut out = Vec::new();
    let mut streams = 0;
    loop {
        if streams > 0 {
            bits.align();
            if bits.at_end() {
                break;
            }
        }
        if bits.get(24)? != 0x42_5a_68 {
            return Err("bzip2: not a bzip2 stream".into());
        }
        let level = bits.get(8)?;
        if !(b'1' as u32..=b'9' as u32).contains(&level) {
            return Err("bzip2: a bad block size".into());
        }
        let block_max = (level - b'0' as u32) as usize * 100_000;
        let mut combined = 0u32;
        loop {
            let magic = bits.get48()?;
            if magic == END_MAGIC {
                let want = bits.get(32)?;
                if want != combined {
                    return Err("bzip2: the stream's CRC does not match".into());
                }
                break;
            }
            if magic != BLOCK_MAGIC {
                return Err("bzip2: a bad block header".into());
            }
            let want = bits.get(32)?;
            let start = out.len();
            block(&mut bits, block_max, &mut out, max_out)?;
            let mut c = 0xffff_ffffu32;
            for &b in &out[start..] {
                c = (c << 8) ^ crc[((c >> 24) as u8 ^ b) as usize];
            }
            let c = !c;
            if c != want {
                return Err("bzip2: a block's CRC does not match".into());
            }
            combined = combined.rotate_left(1) ^ c;
        }
        streams += 1;
    }
    Ok(out)
}

fn block(
    bits: &mut Bits<'_>,
    block_max: usize,
    out: &mut Vec<u8>,
    max_out: usize,
) -> Result<(), String> {
    if bits.bit()? {
        return Err("bzip2: randomised blocks are not supported".into());
    }
    let orig = bits.get(24)? as usize;
    // the symbols in use
    let used16 = bits.get(16)?;
    let mut seq: Vec<u8> = Vec::with_capacity(256);
    for i in 0..16 {
        if used16 & (0x8000 >> i) != 0 {
            let w = bits.get(16)?;
            for j in 0..16 {
                if w & (0x8000 >> j) != 0 {
                    seq.push((i * 16 + j) as u8);
                }
            }
        }
    }
    if seq.is_empty() {
        return Err("bzip2: a block without symbols".into());
    }
    let alpha = seq.len() + 2;
    let groups = bits.get(3)? as usize;
    if !(2..=MAX_GROUPS).contains(&groups) {
        return Err("bzip2: a bad number of tables".into());
    }
    let n_sel = bits.get(15)? as usize;
    if n_sel == 0 {
        return Err("bzip2: no selectors".into());
    }
    let mut mtf_groups: Vec<u8> = (0..groups as u8).collect();
    let mut selectors = Vec::with_capacity(n_sel.min(MAX_SELECTORS));
    for i in 0..n_sel {
        let mut j = 0usize;
        while bits.bit()? {
            j += 1;
            if j >= groups {
                return Err("bzip2: a bad selector".into());
            }
        }
        let g = mtf_groups.remove(j);
        mtf_groups.insert(0, g);
        if i < MAX_SELECTORS {
            selectors.push(g);
        }
    }
    // the tables' code lengths
    let mut tables = Vec::with_capacity(groups);
    for _ in 0..groups {
        let mut len = bits.get(5)? as i32;
        let mut lengths = vec![0u8; alpha];
        for l in lengths.iter_mut() {
            loop {
                if !(1..=MAX_CODE_LEN as i32).contains(&len) {
                    return Err("bzip2: a bad code length".into());
                }
                if !bits.bit()? {
                    break;
                }
                len += if bits.bit()? { -1 } else { 1 };
            }
            *l = len as u8;
        }
        tables.push(Table::new(&lengths)?);
    }
    // the symbols: MTF indexes with runs (RUNA, RUNB) of the front one
    let mut mtf: Vec<u8> = (0..seq.len()).map(|i| i as u8).collect();
    let mut counts = [0u32; 256];
    let mut tt: Vec<u32> = Vec::with_capacity(block_max.min(1 << 20));
    let eob = alpha - 1;
    let (mut group, mut left, mut table) = (0usize, 0usize, 0usize);
    let (mut run, mut run_w) = (0usize, 1usize);
    loop {
        if left == 0 {
            table = *selectors.get(group).ok_or("bzip2: too few selectors")? as usize;
            group += 1;
            left = GROUP_SIZE;
        }
        left -= 1;
        let sym = tables[table].decode(bits, alpha)?;
        if sym <= 1 {
            // RUNA adds 1 * weight, RUNB 2 * weight
            if run_w > block_max {
                return Err("bzip2: a run too long".into());
            }
            run += run_w << sym;
            run_w <<= 1;
            continue;
        }
        if run > 0 {
            if tt.len() + run > block_max {
                return Err("bzip2: a block larger than its size".into());
            }
            let b = seq[mtf[0] as usize];
            counts[b as usize] += run as u32;
            tt.extend(std::iter::repeat_n(b as u32, run));
            run = 0;
            run_w = 1;
        }
        if sym == eob {
            break;
        }
        let i = sym - 1;
        if i >= mtf.len() {
            return Err("bzip2: a bad symbol".into());
        }
        let v = mtf.remove(i);
        mtf.insert(0, v);
        if tt.len() >= block_max {
            return Err("bzip2: a block larger than its size".into());
        }
        let b = seq[v as usize];
        counts[b as usize] += 1;
        tt.push(b as u32);
    }
    let n = tt.len();
    if n == 0 {
        return Ok(());
    }
    if orig >= n {
        return Err("bzip2: a bad block origin".into());
    }
    // the inverse BWT: each entry's next index in its upper 24 bits
    let mut start = [0u32; 256];
    let mut sum = 0u32;
    for (s, c) in start.iter_mut().zip(counts) {
        *s = sum;
        sum += c;
    }
    for i in 0..n {
        let b = (tt[i] & 0xff) as usize;
        let at = start[b] as usize;
        tt[at] |= (i as u32) << 8;
        start[b] += 1;
    }
    // the output, with the first run-length step undone (four equal bytes,
    // then a count of more)
    let mut pos = tt[orig] >> 8;
    let (mut last, mut same) = (-1i32, 0u32);
    for _ in 0..n {
        let e = tt[pos as usize];
        let b = (e & 0xff) as u8;
        pos = e >> 8;
        if same == 4 {
            let extra = b as usize;
            if out.len() + extra > max_out {
                return Err("bzip2: the output is larger than allowed".into());
            }
            out.extend(std::iter::repeat_n(last as u8, extra));
            same = 0;
            last = -1;
            continue;
        }
        if out.len() >= max_out {
            return Err("bzip2: the output is larger than allowed".into());
        }
        out.push(b);
        if b as i32 == last {
            same += 1;
        } else {
            last = b as i32;
            same = 1;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Made with Python's bz2 module (bzip2 1.0.8): bz2.compress(b"") and
    // bz2.compress(b"hello hello hello\n").
    const EMPTY: &[u8] = &[
        0x42, 0x5a, 0x68, 0x39, 0x17, 0x72, 0x45, 0x38, 0x50, 0x90, 0x00, 0x00, 0x00, 0x00,
    ];

    #[test]
    fn empty_stream() {
        assert_eq!(decompress(EMPTY, 10).unwrap(), Vec::<u8>::new());
    }

    #[test]
    fn garbage_is_refused() {
        assert!(decompress(b"BZh9garbage-garbage", 1000).is_err());
        assert!(decompress(b"not bzip2", 1000).is_err());
        assert!(decompress(&EMPTY[..8], 1000).is_err());
    }
}
