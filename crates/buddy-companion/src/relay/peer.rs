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
//!   refused. The listener is an AF_INET socket on 127.0.0.1; a client that
//!   connects to `::ffff:127.0.0.1` from an AF_INET6 socket (a dual-stack
//!   program) shows up in `/proc/net/tcp6` with v4-mapped addresses, and is
//!   looked up there when `/proc/net/tcp` has no row. (`::1` never reaches
//!   the listener.) The process is named by `/proc/<pid>/fd`: with a pid
//!   demanded, only that process's descriptors are read, and it passes when
//!   it is **one of** the holders of the socket (a forked child may hold it
//!   too). If `/proc/net/tcp` cannot be read at all (a restricted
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

/// The program behind a refused connection, as far as the OS tells it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Intruder {
    pub uid: u32,
    /// Only of this user's own processes.
    pub pid: Option<u32>,
    pub name: Option<String>,
}

impl std::fmt::Display for Intruder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (&self.name, self.pid) {
            (Some(n), Some(p)) => write!(f, "{n}, pid {p}"),
            (None, Some(p)) => write!(f, "pid {p}"),
            _ => write!(f, "user id {}", self.uid),
        }
    }
}

/// Who holds the connecting socket (for the diagnostic of a refusal; ask
/// before the connection is closed). It reads `/proc`: not for every one.
pub fn who(local: SocketAddr, peer: SocketAddr) -> Option<Intruder> {
    imp::who(local, peer)
}

/// `local` is the listener's address, `peer` the connecting socket's.
pub fn check(policy: PeerPolicy, local: SocketAddr, peer: SocketAddr) -> Verdict {
    check_all(policy, local, &[peer])
        .pop()
        .unwrap_or_else(|| Verdict::Denied("not checked".into()))
}

/// [`check`] for many connections at once, with **one** reading of the
/// system's table: under a flood of strangers the accept queue is emptied
/// long before a real connection's connect runs out of time.
pub fn check_all(policy: PeerPolicy, local: SocketAddr, peers: &[SocketAddr]) -> Vec<Verdict> {
    if policy == PeerPolicy::Any {
        return vec![Verdict::Allowed(Checked::Unchecked("not asked")); peers.len()];
    }
    imp::check_all(policy, local, peers)
}

/// The pid of the process that listens on 127.0.0.1:`port` (the adb server
/// on its port), where the OS can say. `None` when it cannot be told apart:
/// no listener, or several processes hold the socket (use
/// [`listening_pids`] and decide; never guess the first).
pub fn listening_pid(port: u16) -> Option<u32> {
    match listening_pids(port).as_slice() {
        [only] => Some(*only),
        _ => None,
    }
}

/// Every process (of this user) that holds the listening socket on
/// 127.0.0.1:`port`, in pid order.
pub fn listening_pids(port: u16) -> Vec<u32> {
    imp::listening_pids(port)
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

    /// The same address as `/proc/net/tcp6` writes a v4-mapped one
    /// (`::ffff:a.b.c.d`).
    fn hex6_mapped(a: Ipv4Addr, port: u16) -> String {
        let o = a.octets();
        format!(
            "0000000000000000FFFF0000{:02X}{:02X}{:02X}{:02X}:{:04X}",
            o[3], o[2], o[1], o[0], port
        )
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

    fn pids() -> Vec<u32> {
        let mut v: Vec<u32> = std::fs::read_dir("/proc")
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().to_str().and_then(|n| n.parse().ok()))
            .collect();
        v.sort_unstable();
        v
    }

    /// Whether process `pid` has the socket `inode` open (only its own
    /// descriptors are read).
    pub(super) fn holds(pid: u32, inode: u64) -> bool {
        let want = format!("socket:[{inode}]");
        let Ok(fds) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
            return false;
        };
        fds.flatten().any(|fd| {
            std::fs::read_link(fd.path())
                .ok()
                .is_some_and(|l| l.as_os_str() == want.as_str())
        })
    }

    /// Every process (of this user: the others' descriptors are unreadable)
    /// that has the socket `inode` open.
    pub(super) fn holders(inode: u64) -> Vec<u32> {
        pids().into_iter().filter(|p| holds(*p, inode)).collect()
    }

    pub fn check_all(policy: PeerPolicy, local: SocketAddr, peers: &[SocketAddr]) -> Vec<Verdict> {
        let all = |why| vec![Verdict::Allowed(Checked::Unchecked(why)); peers.len()];
        let Ok(table) = std::fs::read_to_string("/proc/net/tcp") else {
            return all("/proc/net/tcp is not readable");
        };
        // (absent where IPv6 is off: then there is no v4-mapped client either)
        let table6 = std::fs::read_to_string("/proc/net/tcp6").ok();
        let Some(me) = own_uid() else {
            return all("this process's uid is not readable");
        };
        // (only the rows of connections to the listener: the table of a busy
        // computer is long, and is looked through for every peer)
        let (table, table6) = match v4(local) {
            Some((ip, port)) => (
                rows_to(&table, &hex(ip, port)),
                table6.map(|t| rows_to(&t, &hex6_mapped(ip, port))),
            ),
            None => (table, table6),
        };
        peers
            .iter()
            .map(|&peer| judge(&table, table6.as_deref(), policy, local, peer, me, &holds))
            .collect()
    }

    /// The table's header and the rows whose remote end is `remote`.
    fn rows_to(table: &str, remote: &str) -> String {
        table
            .lines()
            .enumerate()
            .filter(|(i, l)| *i == 0 || l.split_whitespace().nth(2) == Some(remote))
            .flat_map(|(_, l)| [l, "\n"])
            .collect()
    }

    /// The connecting end's row (its local address is the peer's).
    fn connecting(
        table: &str,
        table6: Option<&str>,
        (lip, lport): (Ipv4Addr, u16),
        (pip, pport): (Ipv4Addr, u16),
    ) -> Option<Row> {
        find_row(table, &hex(pip, pport), &hex(lip, lport)).or_else(|| {
            // (a dual-stack client's socket is an AF_INET6 one: its rows are
            // v4-mapped, in the other table)
            find_row(table6?, &hex6_mapped(pip, pport), &hex6_mapped(lip, lport))
        })
    }

    pub fn who(local: SocketAddr, peer: SocketAddr) -> Option<Intruder> {
        let table = std::fs::read_to_string("/proc/net/tcp").ok()?;
        let table6 = std::fs::read_to_string("/proc/net/tcp6").ok();
        let row = connecting(&table, table6.as_deref(), v4(local)?, v4(peer)?)?;
        if row.inode == 0 {
            return None;
        }
        let pid = (Some(row.uid) == own_uid())
            .then(|| holders(row.inode).first().copied())
            .flatten();
        let name = pid.and_then(|p| {
            let n = std::fs::read_to_string(format!("/proc/{p}/comm")).ok()?;
            Some(n.trim().chars().filter(|c| !c.is_control()).collect())
        });
        Some(Intruder {
            uid: row.uid,
            pid,
            name,
        })
    }

    /// The decision, from the tables' text (`/proc/net/tcp`, and
    /// `/proc/net/tcp6` where there is one), this process's uid and a lookup
    /// of whether a process has a socket inode open.
    pub(super) fn judge(
        table: &str,
        table6: Option<&str>,
        policy: PeerPolicy,
        local: SocketAddr,
        peer: SocketAddr,
        me: u32,
        holds: &dyn Fn(u32, u64) -> bool,
    ) -> Verdict {
        let (Some((lip, lport)), Some((pip, pport))) = (v4(local), v4(peer)) else {
            return Verdict::Allowed(Checked::Unchecked("not an IPv4 connection"));
        };
        let Some(row) = connecting(table, table6, (lip, lport), (pip, pport)) else {
            return Verdict::Denied("the connecting socket is not in the system's table".into());
        };
        // (an orphaned or finished connection: no owner is told, uid reads 0)
        if row.inode == 0 {
            return Verdict::Denied("the connecting socket is gone".into());
        }
        if row.uid != me {
            return Verdict::Denied(format!(
                "the connecting socket belongs to another user (uid {})",
                row.uid
            ));
        }
        let pid = match policy {
            // (any holder being the adb server is fine: a forked child may
            // share the descriptor, and which of them is "first" means nothing)
            PeerPolicy::SameUserAndProcess(want) if holds(want, row.inode) => Some(want),
            PeerPolicy::SameUserAndProcess(want) => {
                return Verdict::Denied(format!(
                    "the connecting socket is not held by the adb server ({want})"
                ));
            }
            _ => None,
        };
        Verdict::Allowed(Checked::Owner { uid: row.uid, pid })
    }

    pub fn listening_pids(port: u16) -> Vec<u32> {
        let Ok(table) = std::fs::read_to_string("/proc/net/tcp") else {
            return vec![];
        };
        let local = hex(Ipv4Addr::LOCALHOST, port);
        let any = hex(Ipv4Addr::UNSPECIFIED, port);
        let mut out = vec![];
        for line in table.lines().skip(1) {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() >= 10
                && (f[1] == local || f[1] == any)
                && f[3] == "0A"
                && let Ok(inode) = f[9].parse()
            {
                out.extend(holders(inode));
            }
        }
        out.sort_unstable();
        out.dedup();
        out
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
            let nobody = |_: u32, _: u64| false;
            let v = judge(
                TABLE,
                None,
                PeerPolicy::SameUser,
                local,
                peer,
                1000,
                &nobody,
            );
            assert!(
                matches!(&v, Verdict::Denied(m) if m.contains("another user")),
                "{v:?}"
            );
            // the same user: allowed, and with a process demanded it must hold the inode
            let v = judge(
                TABLE,
                None,
                PeerPolicy::SameUser,
                local,
                peer,
                1001,
                &nobody,
            );
            assert_eq!(
                v,
                Verdict::Allowed(Checked::Owner {
                    uid: 1001,
                    pid: None
                })
            );
            let holds = |p: u32, i: u64| i == 222 && p == 4242;
            let v = judge(
                TABLE,
                None,
                PeerPolicy::SameUserAndProcess(4242),
                local,
                peer,
                1001,
                &holds,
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
                None,
                PeerPolicy::SameUserAndProcess(7),
                local,
                peer,
                1001,
                &holds,
            );
            assert!(
                matches!(&v, Verdict::Denied(m) if m.contains("not held by the adb server")),
                "{v:?}"
            );
            let v = judge(
                TABLE,
                None,
                PeerPolicy::SameUserAndProcess(4242),
                local,
                peer,
                1001,
                &nobody,
            );
            assert!(matches!(v, Verdict::Denied(_)));
            // a connection the table does not show is refused
            let v = judge(
                TABLE,
                None,
                PeerPolicy::SameUser,
                local,
                sa("127.0.0.1:50001"),
                1001,
                &nobody,
            );
            assert!(matches!(v, Verdict::Denied(_)));
        }

        #[test]
        fn a_socket_held_by_several_processes_passes_when_any_is_the_adb_server() {
            let local = sa("127.0.0.1:15001");
            let peer = sa("127.0.0.1:50000");
            // (inode 222 is held by 100 (a shell that forked), 4242 (the adb
            // server) and 9000: the lowest pid is not the one wanted)
            let holders = [100u32, 4242, 9000];
            let holds = |p: u32, i: u64| i == 222 && holders.contains(&p);
            for want in holders {
                let v = judge(
                    TABLE,
                    None,
                    PeerPolicy::SameUserAndProcess(want),
                    local,
                    peer,
                    1001,
                    &holds,
                );
                assert_eq!(
                    v,
                    Verdict::Allowed(Checked::Owner {
                        uid: 1001,
                        pid: Some(want)
                    }),
                    "holder {want}"
                );
            }
            let v = judge(
                TABLE,
                None,
                PeerPolicy::SameUserAndProcess(4243),
                local,
                peer,
                1001,
                &holds,
            );
            assert!(matches!(v, Verdict::Denied(_)), "a non-holder is denied");
        }

        #[test]
        fn a_row_without_an_inode_is_denied_even_for_root() {
            let table = "h\n   1: 0100007F:C350 0100007F:3A99 06 00000000:00000000 00:00000000 00000000     0        0 0 1 0\n";
            let v = judge(
                table,
                None,
                PeerPolicy::SameUser,
                sa("127.0.0.1:15001"),
                sa("127.0.0.1:50000"),
                0,
                &|_, _| true,
            );
            assert!(
                matches!(&v, Verdict::Denied(m) if m.contains("gone")),
                "{v:?}"
            );
        }

        const TABLE6: &str = "  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n   0: 0000000000000000FFFF00000100007F:C351 0000000000000000FFFF00000100007F:3A99 01 00000000:00000000 00:00000000 00000000  1001        0 333 1 0000000000000000 20 4 30 10 -1\n";

        #[test]
        fn a_dual_stack_client_is_found_in_the_v6_table() {
            let local = sa("127.0.0.1:15001");
            let peer = sa("127.0.0.1:50001");
            let holds = |p: u32, i: u64| i == 333 && p == 4242;
            // (the v4 table has no row for port 50001: the v6 one does)
            let v = judge(
                TABLE,
                Some(TABLE6),
                PeerPolicy::SameUser,
                local,
                peer,
                1001,
                &holds,
            );
            assert_eq!(
                v,
                Verdict::Allowed(Checked::Owner {
                    uid: 1001,
                    pid: None
                })
            );
            let v = judge(
                TABLE,
                Some(TABLE6),
                PeerPolicy::SameUserAndProcess(4242),
                local,
                peer,
                1001,
                &holds,
            );
            assert!(matches!(v, Verdict::Allowed(_)), "{v:?}");
            // another user's v6 row is denied like a v4 one
            let v = judge(
                TABLE,
                Some(TABLE6),
                PeerPolicy::SameUser,
                local,
                peer,
                1000,
                &holds,
            );
            assert!(
                matches!(&v, Verdict::Denied(m) if m.contains("another user")),
                "{v:?}"
            );
            // no v6 table: not found, denied
            let v = judge(TABLE, None, PeerPolicy::SameUser, local, peer, 1001, &holds);
            assert!(matches!(v, Verdict::Denied(_)));
            assert_eq!(
                hex6_mapped(Ipv4Addr::LOCALHOST, 0x3a99),
                "0000000000000000FFFF00000100007F:3A99"
            );
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    use super::*;

    pub fn check_all(
        _policy: PeerPolicy,
        _local: SocketAddr,
        peers: &[SocketAddr],
    ) -> Vec<Verdict> {
        vec![
            Verdict::Allowed(Checked::Unchecked(
                "this OS offers no peer owner without a platform call (not built yet)",
            ));
            peers.len()
        ]
    }

    pub fn listening_pids(_port: u16) -> Vec<u32> {
        vec![]
    }

    pub fn who(_local: SocketAddr, _peer: SocketAddr) -> Option<Intruder> {
        None
    }
}
