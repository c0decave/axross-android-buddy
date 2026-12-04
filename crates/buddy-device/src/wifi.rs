//! The phone's Wi-Fi as wireless debugging needs it: its IPv4 address (for
//! the classic `adb tcpip`) and, where it says it, the signal (RSSI). Only
//! read - nothing is changed, and nothing about the network (its name, the
//! access point) is kept.

use std::net::{IpAddr, Ipv4Addr};

use buddy_adb::{Ctl, Result};

use crate::{Cmd, Device, SHORT};

/// The first global IPv4 address in `ip -f inet addr show <if>`
/// (`    inet 192.168.1.20/24 brd … scope global wlan0`).
pub fn parse_ip_addr(text: &str) -> Option<Ipv4Addr> {
    text.lines().find_map(|l| {
        let mut w = l.split_whitespace();
        while let Some(x) = w.next() {
            if x == "inet" {
                let a = w.next()?.split('/').next()?;
                return a.parse().ok().filter(usable);
            }
        }
        None
    })
}

/// The `src` of a route on the Wi-Fi interface in `ip route`
/// (`192.168.1.0/24 dev wlan0 proto kernel scope link src 192.168.1.20`):
/// wlan0 first, else any interface named like Wi-Fi (`wlan*`, `wifi*`).
pub fn parse_ip_route(text: &str) -> Option<Ipv4Addr> {
    let routes: Vec<(String, Ipv4Addr)> = text
        .lines()
        .filter_map(|l| {
            let w: Vec<&str> = l.split_whitespace().collect();
            let dev = w.windows(2).find(|p| p[0] == "dev").map(|p| p[1])?;
            let src = w.windows(2).find(|p| p[0] == "src").map(|p| p[1])?;
            Some((dev.to_owned(), src.parse().ok().filter(usable)?))
        })
        .collect();
    routes
        .iter()
        .find(|(d, _)| d == "wlan0")
        .or_else(|| {
            routes
                .iter()
                .find(|(d, _)| d.starts_with("wlan") || d.starts_with("wifi"))
        })
        .map(|(_, a)| *a)
}

fn usable(a: &Ipv4Addr) -> bool {
    !a.is_loopback() && !a.is_unspecified() && !a.is_multicast() && !a.is_broadcast()
}

/// The phone's Wi-Fi IPv4 address: `ip -f inet addr show wlan0`, else
/// `ip route`, else the old `dhcp.wlan0.ipaddress` property. None when it
/// has none (Wi-Fi off, not connected).
pub fn ip(dev: &Device, ctl: &Ctl) -> Result<Option<IpAddr>> {
    let tries = [
        Cmd::new("ip")
            .lit("-f")
            .lit("inet")
            .lit("addr")
            .lit("show")
            .lit("wlan0"),
        Cmd::new("ip").lit("route"),
    ];
    for (i, c) in tries.iter().enumerate() {
        let out = match dev.run(c, ctl) {
            Ok(o) => o.stdout_text(),
            Err(e) if e.is_connection() || e == buddy_adb::AdbError::Timeout => return Err(e),
            Err(_) => continue,
        };
        let found = if i == 0 {
            parse_ip_addr(&out)
        } else {
            parse_ip_route(&out)
        };
        if let Some(a) = found {
            return Ok(Some(IpAddr::V4(a)));
        }
    }
    let p = dev
        .run(&Cmd::new("getprop").lit("dhcp.wlan0.ipaddress"), ctl)?
        .stdout_text();
    Ok(p.trim()
        .parse::<Ipv4Addr>()
        .ok()
        .filter(usable)
        .map(IpAddr::V4))
}

/// The first `RSSI: -55` in a text (`cmd wifi status`, `dumpsys wifi`'s
/// `mWifiInfo` line); -127 (none) and values out of range are not one.
pub fn parse_rssi(text: &str) -> Option<i32> {
    let at = text.find("RSSI:")?;
    let rest = text[at + 5..].trim_start();
    let end = rest
        .char_indices()
        .find(|&(i, c)| !(c.is_ascii_digit() || (i == 0 && c == '-')))
        .map_or(rest.len(), |(i, _)| i);
    let v: i32 = rest[..end].parse().ok()?;
    (-120..=0).contains(&v).then_some(v)
}

/// The most of `dumpsys wifi` read for the signal (it can be large).
pub const DUMPSYS_MAX: usize = 4 * 1024 * 1024;

/// The Wi-Fi signal in dBm: `cmd wifi status` (Android 11+), else the head
/// of `dumpsys wifi`. None when it says none.
pub fn rssi(dev: &Device) -> Result<Option<i32>> {
    let ctl = Ctl::timeout(SHORT);
    if let Ok(o) = dev.run(&Cmd::new("cmd").lit("wifi").lit("status"), &ctl)
        && let Some(v) = parse_rssi(&o.stdout_text())
    {
        return Ok(Some(v));
    }
    let out = dev.exec(&Cmd::new("dumpsys").lit("wifi"), &ctl, DUMPSYS_MAX)?;
    let text = String::from_utf8_lossy(&out);
    // (the current connection's line first; any other RSSI is a scan's)
    Ok(text
        .lines()
        .find(|l| l.contains("mWifiInfo"))
        .and_then(parse_rssi))
}

/// Bars (0-4) for a signal, as Android draws them.
pub fn bars(rssi: i32) -> u8 {
    match rssi {
        r if r >= -55 => 4,
        r if r >= -66 => 3,
        r if r >= -77 => 2,
        r if r >= -88 => 1,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        let a = "30: wlan0: <BROADCAST,MULTICAST,UP,LOWER_UP> mtu 1500 qdisc mq state UP group default qlen 3000\n    inet 192.168.1.20/24 brd 192.168.1.255 scope global wlan0\n       valid_lft forever preferred_lft forever\n";
        assert_eq!(parse_ip_addr(a), Some(Ipv4Addr::new(192, 168, 1, 20)));
        assert_eq!(parse_ip_addr("Device \"wlan0\" does not exist.\n"), None);
        assert_eq!(parse_ip_addr("    inet 127.0.0.1/8 scope host lo\n"), None);
        let r = "10.0.0.0/8 dev rmnet_data0 proto kernel scope link src 10.1.2.3\n192.168.1.0/24 dev wlan0 proto kernel scope link src 192.168.1.20\n";
        assert_eq!(parse_ip_route(r), Some(Ipv4Addr::new(192, 168, 1, 20)));
        // (mobile data only: no Wi-Fi address)
        assert_eq!(
            parse_ip_route("10.0.0.0/8 dev rmnet_data0 scope link src 10.1.2.3\n"),
            None
        );
        assert_eq!(
            parse_ip_route("192.168.7.0/24 dev wlan1 scope link src 192.168.7.9\n"),
            Some(Ipv4Addr::new(192, 168, 7, 9))
        );
    }

    #[test]
    fn signals() {
        assert_eq!(
            parse_rssi(
                "Wifi is connected to \"x\"\nWifiInfo: SSID: \"x\", BSSID: y, RSSI: -61, Link speed: 433Mbps"
            ),
            Some(-61)
        );
        assert_eq!(parse_rssi("RSSI: -127, Link"), None);
        assert_eq!(parse_rssi("RSSI: 5"), None);
        assert_eq!(parse_rssi("nothing"), None);
        assert_eq!(bars(-50), 4);
        assert_eq!(bars(-70), 2);
        assert_eq!(bars(-95), 0);
    }
}
