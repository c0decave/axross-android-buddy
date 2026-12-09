//! Review 0.2.2 final, N-8: an APK's signature is verified as the file is
//! read - however large, only the end record, the signing block and one
//! 1 MiB chunk are held. A 1.1 GiB APK (made up as it is read: zeros, then
//! a real v2 signing block over them, then the end record) verifies with
//! its heap's peak in the low MiBs, and one changed byte is found.

use std::alloc::{GlobalAlloc, Layout, System};
use std::io::{Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicUsize, Ordering};

use buddy_fake::zipw::TestSigner;

/// The heap's bytes now and at most (this binary's one test).
struct Counting;
static NOW: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call goes to the system allocator as is; only counts kept
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(l) };
        if !p.is_null() {
            let n = NOW.fetch_add(l.size(), Ordering::SeqCst) + l.size();
            PEAK.fetch_max(n, Ordering::SeqCst);
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) };
        NOW.fetch_sub(l.size(), Ordering::SeqCst);
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        let q = unsafe { System.realloc(p, l, new) };
        if !q.is_null() {
            NOW.fetch_sub(l.size(), Ordering::SeqCst);
            let n = NOW.fetch_add(new, Ordering::SeqCst) + new;
            PEAK.fetch_max(n, Ordering::SeqCst);
        }
        q
    }
}

#[global_allocator]
static A: Counting = Counting;

const MIB: u64 = 1 << 20;
/// The made-up APK's entries: past 1 GiB (the old in-memory limit).
const BODY: u64 = 1100 * MIB + 12_345;

/// An APK made up as it is read: `BODY` zeros (one changed at `flip`),
/// then `tail` (the signing block and the end record).
struct Virtual {
    pos: u64,
    tail: Vec<u8>,
    flip: Option<u64>,
}

impl Virtual {
    fn len(&self) -> u64 {
        BODY + self.tail.len() as u64
    }
}

impl Read for Virtual {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.pos >= self.len() {
            return Ok(0);
        }
        let n = if self.pos < BODY {
            let n = buf.len().min((BODY - self.pos) as usize);
            buf[..n].fill(0);
            if let Some(f) = self.flip
                && (self.pos..self.pos + n as u64).contains(&f)
            {
                buf[(f - self.pos) as usize] = 1;
            }
            n
        } else {
            let at = (self.pos - BODY) as usize;
            let n = buf.len().min(self.tail.len() - at);
            buf[..n].copy_from_slice(&self.tail[at..at + n]);
            n
        };
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for Virtual {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.pos = match to {
            SeekFrom::Start(p) => p,
            SeekFrom::End(d) => (self.len() as i64 + d) as u64,
            SeekFrom::Current(d) => (self.pos as i64 + d) as u64,
        };
        Ok(self.pos)
    }
}

/// One chunk's digest as v2 has it.
fn chunk(data: &[u8]) -> Vec<u8> {
    let mut x = vec![0xa5];
    x.extend_from_slice(&(data.len() as u32).to_le_bytes());
    x.extend_from_slice(data);
    ring::digest::digest(&ring::digest::SHA256, &x)
        .as_ref()
        .to_vec()
}

#[test]
fn a_large_apk_is_verified_as_it_is_read() {
    let signer = TestSigner::new("big");
    // the end record: no central directory, which starts right after the
    // signing block (as the digest has it: at the block's start)
    let eocd = |cd: u32| {
        let mut e = vec![0x50, 0x4b, 0x05, 0x06];
        e.extend_from_slice(&[0u8; 8]);
        e.extend_from_slice(&0u32.to_le_bytes());
        e.extend_from_slice(&cd.to_le_bytes());
        e.extend_from_slice(&0u16.to_le_bytes());
        e
    };
    // the content digest of BODY zeros and the end record
    let zero = chunk(&vec![0u8; MIB as usize]);
    let last = chunk(&vec![0u8; (BODY % MIB) as usize]);
    let full = BODY / MIB;
    let mut digests = Vec::new();
    for _ in 0..full {
        digests.extend_from_slice(&zero);
    }
    digests.extend_from_slice(&last);
    digests.extend_from_slice(&chunk(&eocd(BODY as u32)));
    let mut top = vec![0x5a];
    top.extend_from_slice(&((full + 2) as u32).to_le_bytes());
    top.extend_from_slice(&digests);
    let digest = ring::digest::digest(&ring::digest::SHA256, &top);
    let block = signer.sign_digest(digest.as_ref());
    let mut tail = block.clone();
    tail.extend_from_slice(&eocd((BODY + block.len() as u64) as u32));
    drop((digests, top, zero, last));

    let before = NOW.load(Ordering::SeqCst);
    PEAK.store(before, Ordering::SeqCst);
    let apk = Virtual {
        pos: 0,
        tail: tail.clone(),
        flip: None,
    };
    let s = buddy_cert::apk::verify_file(apk).expect("verifies");
    let held = PEAK.load(Ordering::SeqCst) - before;
    assert_eq!(
        s.cert_sha256
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>(),
        signer.cert_sha256()
    );
    // (a 1 MiB chunk, the digests - 32 bytes a MiB - and the block)
    assert!(
        held < 8 << 20,
        "{} MiB held to verify a {} MiB APK",
        held >> 20,
        BODY >> 20
    );
    // one byte changed, deep in: found
    let apk = Virtual {
        pos: 0,
        tail,
        flip: Some(BODY - 3 * MIB),
    };
    let e = buddy_cert::apk::verify_file(apk).unwrap_err();
    assert!(e.contains("does not match its signature"), "{e}");
}
