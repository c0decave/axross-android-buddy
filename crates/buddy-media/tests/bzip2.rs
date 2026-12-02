//! The bzip2 decompressor against streams Python's bz2 module (bzip2 1.0.8)
//! wrote: tests/data/hello.bz2 (`bz2.compress(b"hello hello hello\n")`) and
//! tests/data/multiblock-l1.bz2 (`bz2.compress(gen(), 1)`, `gen` as `generate` below: three 100 kB
//! blocks, runs longer than 255, every byte value; `gen` as below).

use buddy_media::bzip2::decompress;

/// The data of multiblock-l1.bz2, made as the Python script made it.
fn generate() -> Vec<u8> {
    let words: [&[u8]; 4] = [b"phone ", b"screen ", b"frame ", b"buddy "];
    let mut out = Vec::new();
    let mut x: u64 = 12345;
    let mut i = 0u64;
    while out.len() < 230_000 {
        out.extend_from_slice(format!("line {i}: ").as_bytes());
        for _ in 0..(i % 7 + 1) {
            x = (x * 1_103_515_245 + 12345) & 0x7fff_ffff;
            out.extend_from_slice(words[(x >> 29) as usize]);
        }
        if i.is_multiple_of(500) {
            out.extend(std::iter::repeat_n(b'a', 1000));
            out.extend(0..=255u8);
        }
        out.push(b'\n');
        i += 1;
    }
    out
}

#[test]
fn hello() {
    let d = include_bytes!("data/hello.bz2");
    assert_eq!(decompress(d, 1 << 20).unwrap(), b"hello hello hello\n");
}

#[test]
fn several_blocks_runs_and_every_byte() {
    let d = include_bytes!("data/multiblock-l1.bz2");
    let want = generate();
    assert_eq!(want.len(), 230_010);
    let got = decompress(d, 1 << 20).unwrap();
    assert!(got == want, "the output differs");
    // two streams one after the other
    let mut two = d.to_vec();
    two.extend_from_slice(include_bytes!("data/hello.bz2"));
    let got = decompress(&two, 1 << 20).unwrap();
    assert_eq!(got.len(), want.len() + 18);
}

#[test]
fn caps_and_damage() {
    let d = include_bytes!("data/multiblock-l1.bz2");
    assert!(decompress(d, 100_000).is_err(), "the cap holds");
    // a flipped bit anywhere: an error (CRC or structure), never a panic
    for at in (4..d.len()).step_by(97) {
        let mut bad = d.to_vec();
        bad[at] ^= 0x10;
        assert!(decompress(&bad, 1 << 20).is_err(), "byte {at}");
    }
    // cut anywhere: an error
    for n in [5, 10, 100, d.len() / 2, d.len() - 1] {
        assert!(decompress(&d[..n], 1 << 20).is_err(), "cut at {n}");
    }
}
