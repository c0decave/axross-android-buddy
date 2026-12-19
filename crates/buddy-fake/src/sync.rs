//! The fake `sync:` service: STAT, STA2, LST2, LIST, LIS2, RECV, SEND, QUIT,
//! byte for byte as adbd answers them.

use std::io;

use crate::phone::{Node, Phone, normalize};
use crate::{Peer, Slot};

const S_IFDIR: u32 = 0o040000;
const S_IFREG: u32 = 0o100000;
const S_IFLNK: u32 = 0o120000;

fn le32(v: u32) -> [u8; 4] {
    v.to_le_bytes()
}

fn stat_of(n: &Node) -> (u32, u64, u32) {
    match n {
        Node::Dir { mode, mtime } => (S_IFDIR | mode, 4096, *mtime),
        Node::File { data, mode, mtime } => (S_IFREG | mode, data.len() as u64, *mtime),
        Node::Symlink { target } => (S_IFLNK | 0o777, target.len() as u64, 1_700_000_000),
    }
}

/// error, dev, ino, mode, nlink, uid, gid, size, atime, mtime, ctime
fn stat2(error: u32, n: Option<&Node>) -> Vec<u8> {
    let (mode, size, mtime) = n.map(stat_of).unwrap_or((0, 0, 0));
    let mut b = Vec::with_capacity(68);
    b.extend_from_slice(&le32(error));
    b.extend_from_slice(&1u64.to_le_bytes());
    b.extend_from_slice(&2u64.to_le_bytes());
    b.extend_from_slice(&le32(mode));
    b.extend_from_slice(&le32(1));
    b.extend_from_slice(&le32(1023));
    b.extend_from_slice(&le32(1023));
    b.extend_from_slice(&size.to_le_bytes());
    for _ in 0..3 {
        b.extend_from_slice(&(mtime as i64).to_le_bytes());
    }
    b
}

fn lookup<'a>(p: &'a Phone, path: &[u8], follow: bool) -> Option<&'a Node> {
    if follow {
        p.resolve(path).map(|(_, n)| n)
    } else {
        p.entry(path)
    }
}

pub(crate) fn serve(peer: &mut Peer, slot: &Slot) -> io::Result<()> {
    {
        let mut p = slot.phone.lock().unwrap();
        p.sync_open += 1;
        p.sync_peak = p.sync_peak.max(p.sync_open);
    }
    let r = serve_open(peer, slot);
    slot.phone.lock().unwrap().sync_open -= 1;
    r
}

fn serve_open(peer: &mut Peer, slot: &Slot) -> io::Result<()> {
    loop {
        let mut head = [0u8; 8];
        if peer.read_exact(&mut head).is_err() {
            return Ok(());
        }
        let id: [u8; 4] = head[..4].try_into().unwrap();
        let len = u32::from_le_bytes(head[4..8].try_into().unwrap()) as usize;
        if len > 64 * 1024 + 1024 {
            return Ok(());
        }
        let mut data = vec![0u8; len];
        peer.read_exact(&mut data)?;
        let delay = slot.phone.lock().unwrap().sync_delay_us;
        if delay > 0 {
            std::thread::sleep(std::time::Duration::from_micros(delay));
        }
        match &id {
            b"QUIT" => return Ok(()),
            b"STAT" => {
                let p = slot.phone.lock().unwrap();
                // (an lstat - but a path that ends in `/` is followed by the
                // kernel, to a folder only)
                let (mode, size, mtime) = if p.root_dirs_blind && p.root_only(&data) {
                    (0, 0, 0)
                } else if data.ends_with(b"/") && data.len() > 1 {
                    match lookup(&p, &data, true) {
                        Some(n @ Node::Dir { .. }) => stat_of(n),
                        _ => (0, 0, 0),
                    }
                } else {
                    lookup(&p, &data, false).map(stat_of).unwrap_or((0, 0, 0))
                };
                drop(p);
                let mut r = b"STAT".to_vec();
                r.extend_from_slice(&le32(mode));
                r.extend_from_slice(&le32(size as u32));
                r.extend_from_slice(&le32(mtime));
                peer.send(&r)?;
            }
            b"STA2" | b"LST2" => {
                let p = slot.phone.lock().unwrap();
                let blind = p.root_dirs_blind && p.root_only(&data);
                let n = lookup(&p, &data, &id == b"STA2")
                    .cloned()
                    .filter(|_| !blind);
                drop(p);
                let mut r = id.to_vec();
                let error = match (&n, blind) {
                    (_, true) => 13,
                    (Some(_), _) => 0,
                    (None, _) => 2,
                };
                r.extend_from_slice(&stat2(error, n.as_ref()));
                peer.send(&r)?;
            }
            b"LIST" | b"LIS2" => {
                let v2 = &id == b"LIS2";
                let entries: Vec<(Vec<u8>, Node)> = {
                    let p = slot.phone.lock().unwrap();
                    match p.resolve(&data) {
                        Some((dir, Node::Dir { .. })) => p
                            .children(&dir)
                            .into_iter()
                            .map(|(k, n)| (k, n.clone()))
                            .collect(),
                        _ => Vec::new(),
                    }
                };
                let mut r = Vec::new();
                for (name, n) in &entries {
                    if v2 {
                        r.extend_from_slice(b"DNT2");
                        r.extend_from_slice(&stat2(0, Some(n)));
                    } else {
                        let (mode, size, mtime) = stat_of(n);
                        r.extend_from_slice(b"DENT");
                        r.extend_from_slice(&le32(mode));
                        r.extend_from_slice(&le32(size as u32));
                        r.extend_from_slice(&le32(mtime));
                    }
                    r.extend_from_slice(&le32(name.len() as u32));
                    r.extend_from_slice(name);
                }
                r.extend_from_slice(b"DONE");
                r.extend_from_slice(&vec![0u8; if v2 { 72 } else { 16 }]);
                peer.send(&r)?;
            }
            b"RECV" => {
                let content = {
                    let p = slot.phone.lock().unwrap();
                    match p.resolve(&data) {
                        Some(_) if p.recv_fails.contains(&data) => Err("Permission denied"),
                        Some((_, Node::File { data, .. })) => Ok(data.clone()),
                        Some(_) => Err("not a file"),
                        None => Err("No such file or directory"),
                    }
                };
                match content {
                    Ok(c) => {
                        let mut sent = 0usize;
                        for chunk in c.chunks(64 * 1024) {
                            let mut r = b"DATA".to_vec();
                            r.extend_from_slice(&le32(chunk.len() as u32));
                            r.extend_from_slice(chunk);
                            peer.send(&r)?;
                            sent += chunk.len();
                            let stall = {
                                let mut p = slot.phone.lock().unwrap();
                                match p.stall_recv_at {
                                    Some((n, ms)) if sent >= n => {
                                        p.stall_recv_at = None;
                                        Some(ms)
                                    }
                                    _ => None,
                                }
                            };
                            if let Some(ms) = stall {
                                std::thread::sleep(std::time::Duration::from_millis(ms));
                            }
                        }
                        let mut r = b"DONE".to_vec();
                        r.extend_from_slice(&le32(0));
                        peer.send(&r)?;
                    }
                    Err(m) => {
                        send_fail(peer, m)?;
                        return Ok(());
                    }
                }
            }
            b"SEND" => {
                let comma = data.iter().rposition(|&c| c == b',');
                let (path, mode) = match comma {
                    Some(i) => (
                        data[..i].to_vec(),
                        std::str::from_utf8(&data[i + 1..])
                            .ok()
                            .and_then(|m| m.parse::<u32>().ok())
                            .unwrap_or(0o100644),
                    ),
                    None => (data.clone(), 0o100644),
                };
                let mut content = Vec::new();
                let mtime;
                loop {
                    let mut h = [0u8; 8];
                    peer.read_exact(&mut h)?;
                    let n = u32::from_le_bytes(h[4..8].try_into().unwrap());
                    match &h[..4] {
                        b"DATA" => {
                            let mut b = vec![0u8; n as usize];
                            peer.read_exact(&mut b)?;
                            content.extend_from_slice(&b);
                            // (the tests' hiccup and stall in a file's middle)
                            let (cut, stall) = {
                                let mut p = slot.phone.lock().unwrap();
                                let cut = p.break_send_at.is_some_and(|k| content.len() >= k);
                                if cut {
                                    p.break_send_at = None;
                                }
                                let stall = match p.stall_send_at {
                                    Some((k, ms)) if content.len() >= k => {
                                        p.stall_send_at = None;
                                        Some(ms)
                                    }
                                    _ => None,
                                };
                                (cut, stall)
                            };
                            if cut {
                                return Ok(());
                            }
                            if let Some(ms) = stall {
                                std::thread::sleep(std::time::Duration::from_millis(ms));
                            }
                        }
                        b"DONE" => {
                            mtime = n;
                            break;
                        }
                        _ => return Ok(()),
                    }
                }
                let path = normalize(&path);
                let parent = path[..path.iter().rposition(|&c| c == b'/').unwrap().max(1)].to_vec();
                let mut p = slot.phone.lock().unwrap();
                let parent_ok = matches!(p.files.get(&parent), Some(Node::Dir { .. }));
                let target_dir = matches!(p.files.get(&path), Some(Node::Dir { .. }));
                // (adbd runs as the shell user: a folder only root writes in
                // refuses it)
                if !parent_ok || target_dir || p.root_only(&path) {
                    drop(p);
                    send_fail(peer, "Permission denied")?;
                    return Ok(());
                }
                let content = p.written(content);
                p.files.insert(
                    path,
                    Node::File {
                        data: content,
                        mode: mode & 0o7777,
                        mtime,
                    },
                );
                drop(p);
                let mut r = b"OKAY".to_vec();
                r.extend_from_slice(&le32(0));
                peer.send(&r)?;
            }
            _ => {
                send_fail(peer, "unknown sync request")?;
                return Ok(());
            }
        }
    }
}

fn send_fail(peer: &mut Peer, m: &str) -> io::Result<()> {
    let mut r = b"FAIL".to_vec();
    r.extend_from_slice(&le32(m.len() as u32));
    r.extend_from_slice(m.as_bytes());
    peer.send(&r)
}
