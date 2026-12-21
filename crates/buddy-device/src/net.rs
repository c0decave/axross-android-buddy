//! The phone's network, read through ADB only (SPEC 4.5 A): the sockets of
//! `/proc/net/{tcp,tcp6,udp,udp6}` (readable by the shell user), each
//! mapped to its uid's apps; the active network and Private DNS from
//! `dumpsys connectivity` and the global settings. Nothing is looked up
//! (no reverse DNS from this computer: decision D6) and nothing is changed.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::Duration;

use buddy_adb::text::clean_line;
use buddy_adb::{AdbError, Ctl, Result};

use crate::{Cmd, Device, SHORT};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Socket {
    pub proto: &'static str,
    pub local: (IpAddr, u16),
    pub remote: (IpAddr, u16),
    pub state: &'static str,
    pub uid: u32,
}

impl Socket {
    pub fn listening(&self) -> bool {
        self.state == "LISTEN" || (self.proto.starts_with("udp") && self.remote.1 == 0)
    }
}

fn tcp_state(code: u8) -> &'static str {
    match code {
        0x01 => "ESTABLISHED",
        0x02 => "SYN_SENT",
        0x03 => "SYN_RECV",
        0x04 => "FIN_WAIT1",
        0x05 => "FIN_WAIT2",
        0x06 => "TIME_WAIT",
        0x07 => "CLOSE",
        0x08 => "CLOSE_WAIT",
        0x09 => "LAST_ACK",
        0x0A => "LISTEN",
        0x0B => "CLOSING",
        _ => "?",
    }
}

/// `0100007F:13AD` (IPv4) or 32 hex digits (IPv6, four little-endian words).
fn addr(s: &str) -> Option<(IpAddr, u16)> {
    let (ip, port) = s.split_once(':')?;
    let port = u16::from_str_radix(port, 16).ok()?;
    let word = |h: &str| u32::from_str_radix(h, 16).ok().map(u32::swap_bytes);
    let ip = match ip.len() {
        8 => IpAddr::V4(Ipv4Addr::from(word(ip)?)),
        32 => {
            let mut b = [0u8; 16];
            for i in 0..4 {
                b[i * 4..i * 4 + 4].copy_from_slice(&word(&ip[i * 8..i * 8 + 8])?.to_be_bytes());
            }
            let v6 = Ipv6Addr::from(b);
            // (an IPv4 address in IPv6 clothes is shown as IPv4)
            match v6.to_ipv4_mapped() {
                Some(v4) => IpAddr::V4(v4),
                None => IpAddr::V6(v6),
            }
        }
        _ => return None,
    };
    Some((ip, port))
}

/// One `/proc/net/<proto>` file.
pub fn parse_proc_net(text: &str, proto: &'static str) -> Vec<Socket> {
    let udp = proto.starts_with("udp");
    text.lines()
        .skip(1)
        .take(20_000)
        .filter_map(|l| {
            let w: Vec<&str> = l.split_whitespace().collect();
            if w.len() < 8 {
                return None;
            }
            let st = u8::from_str_radix(w[3], 16).ok()?;
            Some(Socket {
                proto,
                local: addr(w[1])?,
                remote: addr(w[2])?,
                state: if udp {
                    if st == 0x01 { "CONNECTED" } else { "" }
                } else {
                    tcp_state(st)
                },
                uid: w[7].parse().ok()?,
            })
        })
        .collect()
}

/// The sockets of all four files (one command, random separators).
pub fn sockets(dev: &Device) -> Result<Vec<Socket>> {
    let mark = format!("BUDDY{}", buddy_adb::shell::marker());
    let files = ["tcp", "tcp6", "udp", "udp6"];
    let mut c: Option<Cmd> = None;
    for f in files {
        let one = Cmd::new("cat")
            .arg(&format!("/proc/net/{f}"))?
            .then(Cmd::new("echo").arg(&mark)?);
        c = Some(match c {
            None => one,
            Some(c) => c.then(one),
        });
    }
    let out = dev.run(&c.unwrap(), &Ctl::timeout(Duration::from_secs(15)))?;
    let text = out.stdout_text();
    let parts: Vec<&str> = text.split(&format!("{mark}\n")).collect();
    if parts.len() != files.len() + 1 {
        return Err(AdbError::Protocol(
            "the socket lists did not come back in order".into(),
        ));
    }
    let mut all = Vec::new();
    for (f, t) in [
        ("tcp", parts[0]),
        ("tcp6", parts[1]),
        ("udp", parts[2]),
        ("udp6", parts[3]),
    ] {
        all.extend(parse_proc_net(t, f));
    }
    if all.is_empty() && !out.stderr.is_empty() {
        return Err(AdbError::Fail(clean_line(
            &String::from_utf8_lossy(&out.stderr),
            200,
        )));
    }
    Ok(all)
}

/// Names for the uids that are not apps.
pub fn system_uid(uid: u32) -> Option<&'static str> {
    Some(match uid {
        0 => "root",
        1000 => "system",
        1001 => "radio",
        1002 => "bluetooth",
        1013 => "media",
        1021 => "gps",
        1041 => "audioserver",
        1047 => "cameraserver",
        1051 => "netd / dns",
        1052 => "network stack",
        2000 => "shell (adb)",
        9999 => "nobody",
        _ => return None,
    })
}

/// uid -> the apps that run as it (from the package list).
pub fn uid_names(pkgs: &[crate::packages::Package]) -> HashMap<u32, Vec<String>> {
    let mut m: HashMap<u32, Vec<String>> = HashMap::new();
    for p in pkgs {
        if let Some(u) = p.uid {
            m.entry(u).or_default().push(p.name.clone());
        }
    }
    m
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Overview {
    /// (label, value), cleaned.
    pub facts: Vec<(String, String)>,
}

/// The active network, its transports, VPN, Private DNS.
pub fn overview(dev: &Device) -> Result<Overview> {
    let mut facts = Vec::new();
    let setting = |k: &str| -> String {
        Cmd::new("settings")
            .lit("get")
            .lit("global")
            .arg(k)
            .ok()
            .and_then(|c| dev.run_ok(&c, &Ctl::timeout(SHORT)).ok())
            .map(|o| clean_line(o.stdout_text().trim(), 120))
            .unwrap_or_default()
    };
    // (three Java tools on the phone - `dumpsys`, `settings` twice - asked
    // together: the pane waits for the slowest, not the sum)
    let (d, mode, host) = std::thread::scope(|s| {
        let mode = s.spawn(|| setting("private_dns_mode"));
        let host = s.spawn(|| setting("private_dns_specifier"));
        let d = dev.run_ok(
            &Cmd::new("dumpsys").lit("connectivity"),
            &Ctl::timeout(Duration::from_secs(20)),
        );
        let join = |h: std::thread::ScopedJoinHandle<'_, String>| {
            h.join().unwrap_or_else(|e| std::panic::resume_unwind(e))
        };
        (d, join(mode), join(host))
    });
    let d = d?.stdout_text();
    for l in d.lines().take(20_000) {
        let t = l.trim();
        if let Some(v) = t.strip_prefix("Active default network:") {
            facts.push(("Active network".into(), clean_line(v.trim(), 80)));
        } else if t.starts_with("NetworkAgentInfo")
            && facts.iter().filter(|(k, _)| k == "Network").count() < 6
        {
            let transports = t
                .split("Transports: ")
                .nth(1)
                .and_then(|r| r.split_whitespace().next())
                .unwrap_or("?");
            let vpn = transports.contains("VPN");
            facts.push((
                "Network".into(),
                format!(
                    "{}{}",
                    clean_line(transports, 60),
                    if vpn { " (a VPN)" } else { "" }
                ),
            ));
        }
    }
    facts.push((
        "Private DNS".into(),
        match mode.as_str() {
            "hostname" => format!("strict: {host}"),
            "off" => "off".into(),
            "opportunistic" | "" | "null" => "automatic".into(),
            m => m.to_owned(),
        },
    ));
    Ok(Overview { facts })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proc_net_lines() {
        let tcp = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
   0: 0100007F:13AD 00000000:0000 0A 00000000:00000000 00:00000000 00000000  2000        0 1 1\n\
   1: 0F02000A:C350 4A7D2B8E:01BB 01 00000000:00000000 00:00000000 00000000 10123        0 2 1\n\
   bad line\n";
        let s = parse_proc_net(tcp, "tcp");
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].local, ("127.0.0.1".parse().unwrap(), 5037));
        assert!(s[0].listening());
        assert_eq!(s[1].remote, ("142.43.125.74".parse().unwrap(), 443));
        assert_eq!(s[1].state, "ESTABLISHED");
        assert_eq!(s[1].uid, 10123);
        let tcp6 = "header\n   0: 0000000000000000FFFF00000F02000A:C351 0000000000000000FFFF00004A7D2B8E:01BB 01 0:0 0:0 0 10123 0 3 1\n\
   1: B80D0120000000000000000001000000:0050 00000000000000000000000000000000:0000 0A 0:0 0:0 0 1000 0 4 1\n";
        let s6 = parse_proc_net(tcp6, "tcp6");
        assert_eq!(s6[0].local.0, "10.0.2.15".parse::<IpAddr>().unwrap());
        assert_eq!(s6[1].local.0, "2001:db8::1".parse::<IpAddr>().unwrap());
        assert_eq!(system_uid(1000), Some("system"));
    }
}
