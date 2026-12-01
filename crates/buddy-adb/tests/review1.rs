//! Buddy review 1 (repro/wire): a FAIL answer to STA2, an errno in it, a
//! flood of empty DATA blocks, and a listing far too large for memory.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

use buddy_adb::sync::Sync;
use buddy_adb::{Adb, AdbError, Ctl, Features, Server, Transport};

fn t() -> Transport {
    Transport {
        serial: "S1".into(),
        transport_id: Some(1),
    }
}

fn read_req(c: &mut TcpStream) -> Vec<u8> {
    let mut h = [0u8; 4];
    c.read_exact(&mut h).unwrap();
    let n = usize::from_str_radix(std::str::from_utf8(&h).unwrap(), 16).unwrap();
    let mut b = vec![0u8; n];
    c.read_exact(&mut b).unwrap();
    b
}

/// A raw server: OKAY to the transport switch and to `sync:`, then `then`.
fn raw_sync_server(then: impl Fn(&mut TcpStream) + Send + 'static) -> std::net::SocketAddr {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let a = l.local_addr().unwrap();
    std::thread::spawn(move || {
        for c in l.incoming() {
            let mut c = c.unwrap();
            let _ = read_req(&mut c);
            c.write_all(b"OKAY").unwrap();
            let _ = read_req(&mut c);
            c.write_all(b"OKAY").unwrap();
            then(&mut c);
        }
    });
    a
}

fn read_sync_req(c: &mut TcpStream) -> Option<[u8; 4]> {
    let mut req = [0u8; 8];
    c.read_exact(&mut req).ok()?;
    let n = u32::from_le_bytes(req[4..8].try_into().unwrap()) as usize;
    let mut p = vec![0u8; n];
    c.read_exact(&mut p).ok()?;
    Some(req[..4].try_into().unwrap())
}

fn v2() -> Features {
    Features {
        stat_v2: true,
        ls_v2: true,
        ..Default::default()
    }
}

/// L2: adbd's FAIL to STA2 is read as FAIL, with its text.
#[test]
fn a_fail_answer_to_sta2_keeps_its_text() {
    let a = raw_sync_server(|c| {
        read_sync_req(c);
        let msg = b"stat failed: Permission denied";
        c.write_all(b"FAIL").unwrap();
        c.write_all(&(msg.len() as u32).to_le_bytes()).unwrap();
        c.write_all(msg).unwrap();
    });
    let adb = Adb::new(Server::new(a).unwrap());
    let mut s = Sync::open(&adb, &t(), &v2(), &Ctl::timeout(Duration::from_secs(5))).unwrap();
    let t0 = Instant::now();
    let e = s.stat(b"/data/x").unwrap_err();
    assert!(
        matches!(&e, AdbError::Fail(m) if m.contains("Permission denied")),
        "{e:?}"
    );
    assert!(t0.elapsed() < Duration::from_secs(2));
    assert!(!s.usable(), "adbd ends the service after FAIL");
}

/// L2: an errno in the STA2 answer is said ("permission denied"), not
/// "not found"; the connection stays usable.
#[test]
fn an_errno_is_not_not_found() {
    let a = raw_sync_server(|c| {
        for errno in [13u32, 2] {
            read_sync_req(c);
            let mut st = vec![0u8; 68];
            st[..4].copy_from_slice(&errno.to_le_bytes());
            c.write_all(b"STA2").unwrap();
            c.write_all(&st).unwrap();
        }
    });
    let adb = Adb::new(Server::new(a).unwrap());
    let mut s = Sync::open(&adb, &t(), &v2(), &Ctl::timeout(Duration::from_secs(5))).unwrap();
    let e = s.list(b"/data/data", 100).unwrap_err();
    assert!(e.to_string().contains("permission denied"), "{e}");
    assert!(s.usable());
    assert_eq!(s.stat(b"/nope").unwrap(), None);
}

/// L1: empty DATA blocks are not progress: refused at once.
#[test]
fn empty_data_blocks_are_not_progress() {
    let a = raw_sync_server(|c| {
        read_sync_req(c);
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(8) {
            if c.write_all(b"DATA\0\0\0\0").is_err() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    });
    let adb = Adb::new(Server::new(a).unwrap());
    let mut s = Sync::open(
        &adb,
        &t(),
        &Features::default(),
        &Ctl::stall(Duration::from_secs(2)),
    )
    .unwrap();
    let t0 = Instant::now();
    let mut sink = Vec::new();
    let e = s.recv(b"/sdcard/x", &mut sink, &mut |_| {}).unwrap_err();
    assert!(matches!(e, AdbError::Protocol(_)), "{e:?}");
    assert!(t0.elapsed() < Duration::from_secs(2), "{:?}", t0.elapsed());
}

/// L3: a listing is bounded in bytes, not only in entries.
#[test]
fn a_huge_listing_is_refused_by_its_size() {
    let a = raw_sync_server(|c| {
        for _ in 0..2 {
            let Some(id) = read_sync_req(c) else { return };
            let mut st = vec![0u8; 68];
            st[20..24].copy_from_slice(&0o040755u32.to_le_bytes());
            if &id == b"STA2" {
                c.write_all(b"STA2").unwrap();
                c.write_all(&st).unwrap();
                continue;
            }
            let mut buf = Vec::with_capacity(1 << 20);
            for i in 0..199_999u32 {
                buf.extend_from_slice(b"DNT2");
                let mut s2 = vec![0u8; 68];
                s2[20..24].copy_from_slice(&0o100644u32.to_le_bytes());
                buf.extend_from_slice(&s2);
                buf.extend_from_slice(&1024u32.to_le_bytes());
                let mut name = vec![b'a'; 1024];
                name[..4].copy_from_slice(&i.to_le_bytes().map(|b| b'A' + (b % 26)));
                buf.extend_from_slice(&name);
                if buf.len() > (1 << 20) {
                    if c.write_all(&buf).is_err() {
                        return;
                    }
                    buf.clear();
                }
            }
            buf.extend_from_slice(b"DONE");
            buf.extend_from_slice(&[0u8; 72]);
            let _ = c.write_all(&buf);
        }
    });
    let adb = Adb::new(Server::new(a).unwrap());
    let mut s = Sync::open(&adb, &t(), &v2(), &Ctl::timeout(Duration::from_secs(60))).unwrap();
    let e = s.list(b"/sdcard", 200_000).unwrap_err();
    assert_eq!(e, AdbError::TooLarge("the folder's listing"));
}
