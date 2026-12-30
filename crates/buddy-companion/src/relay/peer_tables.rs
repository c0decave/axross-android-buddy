//! The part of the owner check of macOS and Windows that needs no system
//! call: reading what the system hands over, and judging it. Compiled and
//! tested everywhere; only the calls themselves are per platform.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use super::peer::{Checked, PeerPolicy, Verdict};

/// One TCP socket and a process that holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Row {
    pub local: SocketAddr,
    pub remote: SocketAddr,
    pub pid: u32,
}

/// A v4-mapped v6 address as the v4 one it is.
fn v4(a: Ipv6Addr) -> IpAddr {
    a.to_ipv4_mapped().map_or(IpAddr::V6(a), IpAddr::V4)
}

fn bytes<const N: usize>(b: &[u8], at: usize) -> Option<[u8; N]> {
    b.get(at..at + N)?.try_into().ok()
}

/// A port as Windows gives it: the first two bytes of the field, in network
/// order.
fn net_port(b: &[u8], at: usize) -> Option<u16> {
    bytes::<2>(b, at).map(u16::from_be_bytes)
}

/// `MIB_TCPTABLE_OWNER_PID`: a count, then rows of six 32-bit words (state,
/// local address, local port, remote address, remote port, owning process).
pub(crate) fn windows_v4(table: &[u8]) -> Vec<Row> {
    let Some(n) = bytes::<4>(table, 0).map(u32::from_ne_bytes) else {
        return Vec::new();
    };
    let row = |i: usize| {
        let at = 4 + i * 24;
        let addr = |at| bytes::<4>(table, at).map(|b| IpAddr::V4(Ipv4Addr::from(b)));
        Some(Row {
            local: SocketAddr::new(addr(at + 4)?, net_port(table, at + 8)?),
            remote: SocketAddr::new(addr(at + 12)?, net_port(table, at + 16)?),
            pid: u32::from_ne_bytes(bytes(table, at + 20)?),
        })
    };
    (0..n as usize).map_while(row).collect()
}

/// `MIB_TCP6TABLE_OWNER_PID`: a count, then rows of 56 bytes (local address,
/// scope, port, remote address, scope, port, state, owning process).
pub(crate) fn windows_v6(table: &[u8]) -> Vec<Row> {
    let Some(n) = bytes::<4>(table, 0).map(u32::from_ne_bytes) else {
        return Vec::new();
    };
    let row = |i: usize| {
        let at = 4 + i * 56;
        let addr = |at| bytes::<16>(table, at).map(|b| v4(Ipv6Addr::from(b)));
        Some(Row {
            local: SocketAddr::new(addr(at)?, net_port(table, at + 20)?),
            remote: SocketAddr::new(addr(at + 24)?, net_port(table, at + 44)?),
            pid: u32::from_ne_bytes(bytes(table, at + 52)?),
        })
    };
    (0..n as usize).map_while(row).collect()
}

/// Offsets into macOS's `struct socket_fdinfo` (`sys/proc_info.h`, 64-bit):
/// `soi_family`, `soi_kind`, and in the TCP member the two ports, the
/// version flag and the two addresses. They are checked at run time against
/// a connection of this program's own before any verdict rests on them.
const FAMILY: usize = 184;
const KIND: usize = 256;
const INI: usize = 264;
const SOCKINFO_TCP: i32 = 2;

/// (local, remote) of a TCP socket's `socket_fdinfo`; `None` for anything
/// else. `pid` is not in it.
pub(crate) fn macos_socket(info: &[u8]) -> Option<(SocketAddr, SocketAddr)> {
    let int = |at| bytes::<4>(info, at).map(i32::from_ne_bytes);
    if int(KIND)? != SOCKINFO_TCP || !matches!(int(FAMILY)?, 2 | 30) {
        return None;
    }
    let vflag = *info.get(INI + 24)?;
    let addr = |at: usize| -> Option<IpAddr> {
        if vflag & 1 != 0 {
            bytes::<4>(info, at + 12).map(|b| IpAddr::V4(Ipv4Addr::from(b)))
        } else {
            bytes::<16>(info, at).map(|b| v4(Ipv6Addr::from(b)))
        }
    };
    Some((
        SocketAddr::new(addr(INI + 48)?, net_port(info, INI + 4)?),
        SocketAddr::new(addr(INI + 32)?, net_port(info, INI)?),
    ))
}

/// Judges the connection from `peer` to `local`. `rows`: the system's
/// sockets; `mine`: whether a process is this user's (`None`: cannot be
/// told, which is no). A connection the rows do not show is refused.
pub(crate) fn judge(
    rows: &[Row],
    policy: PeerPolicy,
    local: SocketAddr,
    peer: SocketAddr,
    mine: &dyn Fn(u32) -> Option<bool>,
) -> Verdict {
    let held: Vec<u32> = rows
        .iter()
        .filter(|r| r.local == peer && r.remote == local)
        .map(|r| r.pid)
        .collect();
    if held.is_empty() {
        return Verdict::Denied(
            "the connecting socket is not one of this user's (or it is gone)".into(),
        );
    }
    let Some(own) = held.iter().copied().find(|&p| mine(p) == Some(true)) else {
        return Verdict::Denied("the connecting socket belongs to another user".into());
    };
    let pid = match policy {
        PeerPolicy::SameUserAndProcess(want) if held.contains(&want) => want,
        PeerPolicy::SameUserAndProcess(want) => {
            return Verdict::Denied(format!(
                "the connecting socket is not held by the adb server ({want})"
            ));
        }
        _ => own,
    };
    // (the user's id has no meaning on Windows; 0 stands for "this user")
    Verdict::Allowed(Checked::Owner {
        uid: 0,
        pid: Some(pid),
    })
}

/// The processes listening on 127.0.0.1:`port` (or on every address).
pub(crate) fn listeners(rows: &[Row], port: u16) -> Vec<u32> {
    let mut out: Vec<u32> = rows
        .iter()
        .filter(|r| {
            r.local.port() == port
                && r.remote.port() == 0
                && matches!(r.local.ip(), IpAddr::V4(a) if a.is_loopback() || a.is_unspecified())
        })
        .map(|r| r.pid)
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sa(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    fn row4(local: &str, remote: &str, pid: u32) -> Vec<u8> {
        let mut b = 2u32.to_ne_bytes().to_vec();
        for a in [sa(local), sa(remote)] {
            let IpAddr::V4(ip) = a.ip() else {
                unreachable!()
            };
            b.extend(ip.octets());
            b.extend(a.port().to_be_bytes());
            b.extend([0, 0]);
        }
        b.extend(pid.to_ne_bytes());
        b
    }

    #[test]
    fn the_windows_tables_are_read() {
        let mut t = 2u32.to_ne_bytes().to_vec();
        t.extend(row4("127.0.0.1:50000", "127.0.0.1:15001", 42));
        t.extend(row4("0.0.0.0:5037", "0.0.0.0:0", 7));
        let rows = windows_v4(&t);
        assert_eq!(rows.len(), 2);
        assert_eq!(
            rows[0],
            Row {
                local: sa("127.0.0.1:50000"),
                remote: sa("127.0.0.1:15001"),
                pid: 42
            }
        );
        assert_eq!(listeners(&rows, 5037), [7]);
        // (a count that promises more than there is reads what is there)
        t[0] = 9;
        assert_eq!(windows_v4(&t).len(), 2);
        assert!(windows_v4(&[1]).is_empty());

        let mut t = 1u32.to_ne_bytes().to_vec();
        let mapped = Ipv4Addr::LOCALHOST.to_ipv6_mapped().octets();
        for port in [50001u16, 15001] {
            t.extend(mapped);
            t.extend([0; 4]);
            t.extend(port.to_be_bytes());
            t.extend([0, 0]);
        }
        t.extend(5u32.to_ne_bytes());
        t.extend(43u32.to_ne_bytes());
        assert_eq!(
            windows_v6(&t),
            [Row {
                local: sa("127.0.0.1:50001"),
                remote: sa("127.0.0.1:15001"),
                pid: 43
            }]
        );
    }

    #[test]
    fn a_macos_socket_info_is_read() {
        let mut b = vec![0u8; 792];
        b[FAMILY..FAMILY + 4].copy_from_slice(&2i32.to_ne_bytes());
        b[KIND..KIND + 4].copy_from_slice(&SOCKINFO_TCP.to_ne_bytes());
        b[INI..INI + 2].copy_from_slice(&15001u16.to_be_bytes());
        b[INI + 4..INI + 6].copy_from_slice(&50000u16.to_be_bytes());
        b[INI + 24] = 1;
        b[INI + 44..INI + 48].copy_from_slice(&[127, 0, 0, 1]);
        b[INI + 60..INI + 64].copy_from_slice(&[127, 0, 0, 1]);
        assert_eq!(
            macos_socket(&b),
            Some((sa("127.0.0.1:50000"), sa("127.0.0.1:15001")))
        );
        b[KIND] = 1;
        assert_eq!(macos_socket(&b), None);
        assert_eq!(macos_socket(&b[..100]), None);
    }

    #[test]
    fn the_judgement() {
        let (local, peer) = (sa("127.0.0.1:15001"), sa("127.0.0.1:50000"));
        let rows = [
            Row {
                local: peer,
                remote: local,
                pid: 10,
            },
            Row {
                local: peer,
                remote: local,
                pid: 11,
            },
        ];
        let mine = |_: u32| Some(true);
        let allowed = |v: Verdict| matches!(v, Verdict::Allowed(_));
        assert!(allowed(judge(
            &rows,
            PeerPolicy::SameUser,
            local,
            peer,
            &mine
        )));
        assert!(allowed(judge(
            &rows,
            PeerPolicy::SameUserAndProcess(11),
            local,
            peer,
            &mine
        )));
        assert!(!allowed(judge(
            &rows,
            PeerPolicy::SameUserAndProcess(12),
            local,
            peer,
            &mine
        )));
        assert!(!allowed(judge(
            &rows,
            PeerPolicy::SameUser,
            local,
            peer,
            &|_| { Some(false) }
        )));
        assert!(!allowed(judge(
            &rows,
            PeerPolicy::SameUser,
            local,
            peer,
            &|_| None
        )));
        assert!(!allowed(judge(
            &rows,
            PeerPolicy::SameUser,
            local,
            sa("127.0.0.1:50009"),
            &mine
        )));
    }
}
