//! Who connected to the relay's listener.
//!
//! The listener is on 127.0.0.1 and any program of any user on this
//! computer can connect to it. adb has no place for a per-user token (its
//! CNXN is fixed), so the lock is adb's own key authentication at the phone;
//! what this module adds is the **owner of the connecting socket**, where
//! the OS can say:
//!
//! - **Linux**: `/proc/net/tcp` lists every TCP socket with the uid of its
//!   owner. The connecting end of the connection (local address = the peer's,
//!   remote address = ours) is found there; its uid must be this program's,
//!   and, when the adb server's pid is known, the socket's inode must be one
//!   of that process's descriptors. (`SO_PEERCRED` is the Unix-socket
//!   equivalent; the kernel does not give it for TCP.) A connection the
//!   table does not show - it was gone already, or the other owner's - is
//!   refused. If `/proc/net/tcp` cannot be read at all (a restricted
//!   container) the owner is unchecked, and that is said ([`Checked::Unchecked`]).
//! - **macOS and Windows**: no owner check yet. A call
//!   (`proc_pidfdinfo`, `GetExtendedTcpTable`) is the next step; until then
//!   the protection is the rest of the listener's rules (loopback only, the
//!   10 s window, one live connection) and adb's key. The result says
//!   `Unchecked`; nothing may claim "only your adb can reach this".

use std::net::SocketAddr;

/// What the listener demands of the connecting process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerPolicy {
    /// No owner check, whatever the OS offers (tests, and an OS that offers none).
    Any,
    /// The connecting socket belongs to this program's user.
    SameUser,
    /// The same, and to this process (the adb server's pid).
    SameUserAndProcess(u32),
}

/// What was learned about the peer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Checked {
    Owner {
        uid: u32,
        pid: Option<u32>,
    },
    /// The OS could not say; why.
    Unchecked(&'static str),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Allowed(Checked),
    Denied(String),
}

/// `local` is the listener's address, `peer` the connecting socket's.
pub fn check(policy: PeerPolicy, local: SocketAddr, peer: SocketAddr) -> Verdict {
    if policy == PeerPolicy::Any {
        return Verdict::Allowed(Checked::Unchecked("not asked"));
    }
    imp::check(policy, local, peer)
}

/// The pid of the process that listens on 127.0.0.1:`port` (the adb server
/// on its port), where the OS can say.
pub fn listening_pid(port: u16) -> Option<u32> {
    imp::listening_pid(port)
}

#[cfg(target_os = "linux")]
mod imp {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr};
    use std::os::unix::fs::MetadataExt;

    fn hex(a: Ipv4Addr, port: u16) -> String {
        let o = a.octets();
        format!(
            "{:02X}{:02X}{:02X}{:02X}:{:04X}",
            o[3], o[2], o[1], o[0], port
        )
    }

    /// One row of /proc/net/tcp.
    pub(super) struct Row {
        pub uid: u32,
        pub inode: u64,
    }

    /// The row whose local address is `local` and remote address `remote`
    /// (as /proc/net/tcp writes them), the table's text given.
    pub(super) fn find_row(table: &str, local: &str, remote: &str) -> Option<Row> {
        for line in table.lines().skip(1) {
            let f: Vec<&str> = line.split_whitespace().collect();
            // sl local rem st tx:rx tr:tm retrnsmt uid timeout inode
            if f.len() < 10 || f[1] != local || f[2] != remote {
                continue;
            }
            return Some(Row {
                uid: f[7].parse().ok()?,
                inode: f[9].parse().ok()?,
            });
        }
        None
    }

    fn v4(a: SocketAddr) -> Option<(Ipv4Addr, u16)> {
        match a.ip() {
            IpAddr::V4(v) => Some((v, a.port())),
            _ => None,
        }
    }

    pub fn own_uid() -> Option<u32> {
        std::fs::metadata("/proc/self").ok().map(|m| m.uid())
    }

    /// The process (of this user) that has the socket `inode` open.
    pub(super) fn pid_of_inode(inode: u64) -> Option<u32> {
        let want = format!("socket:[{inode}]");
        for e in std::fs::read_dir("/proc").ok()?.flatten() {
            let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else {
                continue;
            };
            let Ok(fds) = std::fs::read_dir(e.path().join("fd")) else {
                continue;
            };
            for fd in fds.flatten() {
                if std::fs::read_link(fd.path())
                    .ok()
                    .is_some_and(|l| l.as_os_str() == want.as_str())
                {
                    return Some(pid);
                }
            }
        }
        None
    }

    pub fn check(policy: PeerPolicy, local: SocketAddr, peer: SocketAddr) -> Verdict {
        let Ok(table) = std::fs::read_to_string("/proc/net/tcp") else {
            return Verdict::Allowed(Checked::Unchecked("/proc/net/tcp is not readable"));
        };
        let Some(me) = own_uid() else {
            return Verdict::Allowed(Checked::Unchecked("this process's uid is not readable"));
        };
        judge(&table, policy, local, peer, me, &pid_of_inode)
    }

    /// The decision, from the table's text, this process's uid and a lookup
    /// of the process that has a socket inode open.
    pub(super) fn judge(
        table: &str,
        policy: PeerPolicy,
        local: SocketAddr,
        peer: SocketAddr,
        me: u32,
        pid_of: &dyn Fn(u64) -> Option<u32>,
    ) -> Verdict {
        let (Some((lip, lport)), Some((pip, pport))) = (v4(local), v4(peer)) else {
            return Verdict::Allowed(Checked::Unchecked("not an IPv4 connection"));
        };
        // (the connecting end: its local address is the peer's)
        let Some(row) = find_row(table, &hex(pip, pport), &hex(lip, lport)) else {
            return Verdict::Denied("the connecting socket is not in the system's table".into());
        };
        if row.uid != me {
            return Verdict::Denied(format!(
                "the connecting socket belongs to another user (uid {})",
                row.uid
            ));
        }
        let pid = match policy {
            PeerPolicy::SameUserAndProcess(want) => match pid_of(row.inode) {
                Some(p) if p == want => Some(p),
                Some(p) => {
                    return Verdict::Denied(format!(
                        "the connecting process is {p}, not the adb server ({want})"
                    ));
                }
                None => {
                    return Verdict::Denied("the connecting process is not known".into());
                }
            },
            _ => None,
        };
        Verdict::Allowed(Checked::Owner { uid: row.uid, pid })
    }

    pub fn listening_pid(port: u16) -> Option<u32> {
        let table = std::fs::read_to_string("/proc/net/tcp").ok()?;
        let local = hex(Ipv4Addr::LOCALHOST, port);
        let any = hex(Ipv4Addr::UNSPECIFIED, port);
        for line in table.lines().skip(1) {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() >= 10 && (f[1] == local || f[1] == any) && f[3] == "0A" {
                return pid_of_inode(f[9].parse().ok()?);
            }
        }
        None
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        const TABLE: &str = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n   0: 0100007F:3A99 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 111 1 0000000000000000 100 0 0 10 0\n   1: 0100007F:C350 0100007F:3A99 01 00000000:00000000 00:00000000 00000000  1001        0 222 1 0000000000000000 20 4 30 10 -1\n";

        #[test]
        fn the_connecting_end_is_found_by_its_addresses() {
            let r = find_row(TABLE, "0100007F:C350", "0100007F:3A99").unwrap();
            assert_eq!((r.uid, r.inode), (1001, 222));
            assert!(find_row(TABLE, "0100007F:C351", "0100007F:3A99").is_none());
            assert_eq!(hex(Ipv4Addr::LOCALHOST, 0x3a99), "0100007F:3A99");
        }

        fn sa(s: &str) -> SocketAddr {
            s.parse().unwrap()
        }

        #[test]
        fn another_users_socket_is_denied_and_the_adb_servers_process_is_named() {
            let local = sa("127.0.0.1:15001");
            let peer = sa("127.0.0.1:50000");
            // (uid 1001 owns the connecting socket, inode 222)
            let none = |_: u64| None;
            let v = judge(TABLE, PeerPolicy::SameUser, local, peer, 1000, &none);
            assert!(
                matches!(&v, Verdict::Denied(m) if m.contains("another user")),
                "{v:?}"
            );
            // the same user: allowed, and with a process demanded the inode's owner must match
            let v = judge(TABLE, PeerPolicy::SameUser, local, peer, 1001, &none);
            assert_eq!(
                v,
                Verdict::Allowed(Checked::Owner {
                    uid: 1001,
                    pid: None
                })
            );
            let pid = |i: u64| (i == 222).then_some(4242);
            let v = judge(
                TABLE,
                PeerPolicy::SameUserAndProcess(4242),
                local,
                peer,
                1001,
                &pid,
            );
            assert_eq!(
                v,
                Verdict::Allowed(Checked::Owner {
                    uid: 1001,
                    pid: Some(4242)
                })
            );
            let v = judge(
                TABLE,
                PeerPolicy::SameUserAndProcess(7),
                local,
                peer,
                1001,
                &pid,
            );
            assert!(
                matches!(&v, Verdict::Denied(m) if m.contains("not the adb server")),
                "{v:?}"
            );
            let v = judge(
                TABLE,
                PeerPolicy::SameUserAndProcess(4242),
                local,
                peer,
                1001,
                &none,
            );
            assert!(matches!(v, Verdict::Denied(_)));
            // a connection the table does not show is refused
            let v = judge(
                TABLE,
                PeerPolicy::SameUser,
                local,
                sa("127.0.0.1:50001"),
                1001,
                &none,
            );
            assert!(matches!(v, Verdict::Denied(_)));
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    use super::*;

    pub fn check(_policy: PeerPolicy, _local: SocketAddr, _peer: SocketAddr) -> Verdict {
        Verdict::Allowed(Checked::Unchecked(
            "this OS offers no peer owner without a platform call (not built yet)",
        ))
    }

    pub fn listening_pid(_port: u16) -> Option<u32> {
        None
    }
}
