//! Temperatures: `dumpsys thermalservice` (Android 10 and later: the
//! HAL's current temperatures, else its cached list) or, before, the
//! thermal zones' sysfs files where they are readable.

use buddy_adb::text::clean_line;

#[derive(Clone, Debug, PartialEq)]
pub struct Temp {
    pub name: String,
    /// The HAL's type (CPU, GPU, battery, skin, ...) or "zone".
    pub kind: &'static str,
    pub celsius: f32,
    /// The HAL's throttling status for this sensor (0 none .. 6 shutdown).
    pub status: Option<u8>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Thermal {
    /// The phone's thermal status (0 none, 1 light, 2 moderate, 3 severe,
    /// 4 critical, 5 emergency, 6 shutdown).
    pub status: Option<u8>,
    pub temps: Vec<Temp>,
    /// Where they came from.
    pub source: &'static str,
}

/// The HAL's temperature types (android.os.Temperature.TYPE_*).
pub fn kind(t: i64) -> &'static str {
    match t {
        0 => "CPU",
        1 => "GPU",
        2 => "battery",
        3 => "skin",
        4 => "USB port",
        5 => "power amplifier",
        6..=8 => "battery limit",
        9 => "NPU",
        10 => "TPU",
        11 => "display",
        12 => "modem",
        13 => "SoC",
        14 => "Wi-Fi",
        15 => "camera",
        16 => "flashlight",
        17 => "speaker",
        18 => "ambient",
        19 => "pogo",
        _ => "other",
    }
}

pub fn status_label(s: u8) -> &'static str {
    match s {
        0 => "none",
        1 => "light",
        2 => "moderate",
        3 => "severe",
        4 => "critical",
        5 => "emergency",
        6 => "shutdown",
        _ => "unknown",
    }
}

/// A decimal with a point or (a localised build) a comma.
fn decimal(s: &str) -> Option<f32> {
    let v: f32 = s.trim().replace(',', ".").parse().ok()?;
    v.is_finite().then_some(v)
}

/// `Temperature{mValue=36.5, mType=0, mName=cpu0, mStatus=0}`.
fn parse_temp(line: &str) -> Option<Temp> {
    let inner = line.split_once("Temperature{")?.1;
    let inner = inner.rsplit_once('}').map_or(inner, |(a, _)| a);
    let mut value = None;
    let mut ty = None;
    let mut name = None;
    let mut status = None;
    // (", " separates the fields: a decimal comma has no space after it)
    for kv in inner.split(", ") {
        let Some((k, v)) = kv.split_once('=') else {
            continue;
        };
        match k.trim() {
            "mValue" => value = decimal(v),
            "mType" => ty = v.trim().parse::<i64>().ok(),
            "mName" => name = Some(clean_line(v.trim(), 40)),
            "mStatus" => status = v.trim().parse::<u8>().ok(),
            _ => {}
        }
    }
    let c = value.filter(|c| (-60.0..=200.0).contains(c))?;
    Some(Temp {
        name: name.filter(|n| !n.is_empty()).unwrap_or_else(|| "?".into()),
        kind: kind(ty.unwrap_or(-1)),
        celsius: c,
        status,
    })
}

/// `dumpsys thermalservice`. None when the service is missing (Android 9
/// and older: "Can't find service") or lists nothing.
pub fn parse_service(text: &str) -> Option<Thermal> {
    let status = text.lines().find_map(|l| {
        l.trim()
            .strip_prefix("Thermal Status:")
            .and_then(|v| v.trim().parse::<u8>().ok())
    });
    let section = |head: &str| -> Vec<Temp> {
        let mut out = Vec::new();
        let mut inside = false;
        for l in text.lines() {
            if l.trim_end() == head {
                inside = true;
                continue;
            }
            if !inside {
                continue;
            }
            if !(l.starts_with('\t') || l.starts_with(' ')) {
                break;
            }
            if let Some(t) = parse_temp(l)
                && out.len() < 200
            {
                out.push(t);
            }
        }
        out
    };
    let (temps, source) = match section("Current temperatures from HAL:") {
        v if !v.is_empty() => (v, "thermal service (HAL)"),
        _ => (section("Cached temperatures:"), "thermal service (cached)"),
    };
    (!temps.is_empty() || status.is_some()).then_some(Thermal {
        status,
        temps,
        source,
    })
}

/// The thermal zones read: (zone, type, temp). A temp in m°C (most) or
/// °C (some old kernels) - told apart by its size.
pub fn from_zones(zones: &[(u16, &str, &str)]) -> Option<Thermal> {
    let temps: Vec<Temp> = zones
        .iter()
        .filter_map(|(z, ty, v)| {
            let raw: f32 = decimal(v.trim())?;
            let c = if raw.abs() >= 1000.0 {
                raw / 1000.0
            } else {
                raw
            };
            if !(-60.0..=200.0).contains(&c) {
                return None;
            }
            let name = clean_line(ty.trim(), 40);
            Some(Temp {
                name: if name.is_empty() {
                    format!("zone {z}")
                } else {
                    name
                },
                kind: "zone",
                celsius: c,
                status: None,
            })
        })
        .collect();
    (!temps.is_empty()).then_some(Thermal {
        status: None,
        temps,
        source: "thermal zones (sysfs)",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hal_list_first() {
        let t = parse_service("Thermal Status: 1\nCached temperatures:\n\tTemperature{mValue=30.0, mType=2, mName=battery, mStatus=0}\nHAL Ready: true\nCurrent temperatures from HAL:\n\tTemperature{mValue=41.5, mType=0, mName=cpu0, mStatus=1}\n\tTemperature{mValue=NaN, mType=4, mName=usb_port, mStatus=0}\n\tTemperature{mValue=31.2, mType=2, mName=battery, mStatus=0}\nCurrent cooling devices from HAL:\n\tCoolingDevice{mValue=0, mType=2, mName=cpu0}\n").unwrap();
        assert_eq!(t.status, Some(1));
        assert_eq!(t.temps.len(), 2, "{t:?}");
        assert_eq!(t.temps[0].kind, "CPU");
        assert_eq!(t.temps[0].celsius, 41.5);
        assert_eq!(t.temps[0].status, Some(1));
        assert_eq!(t.source, "thermal service (HAL)");
    }

    #[test]
    fn cached_only_with_a_decimal_comma() {
        let t = parse_service("Thermal Status: 0\nCached temperatures:\n\tTemperature{mValue=36,5, mType=0, mName=AP, mStatus=0}\n\tTemperature{mValue=33,4, mType=2, mName=BAT, mStatus=0}\nHAL Ready: true\n").unwrap();
        assert_eq!(t.temps.len(), 2);
        assert_eq!(t.temps[0].celsius, 36.5);
        assert_eq!(t.temps[1].kind, "battery");
        assert_eq!(t.source, "thermal service (cached)");
    }

    #[test]
    fn missing_service_and_zones() {
        assert!(parse_service("Can't find service: thermalservice\n").is_none());
        assert!(parse_service("").is_none());
        let t = from_zones(&[
            (0, "tsens_tz_sensor0\n", "37\n"),
            (1, "battery", "28700"),
            (2, "", "45000"),
            (3, "broken", "x"),
            (4, "hot", "999999"),
        ])
        .unwrap();
        assert_eq!(t.temps.len(), 3);
        assert_eq!(t.temps[0].celsius, 37.0);
        assert_eq!(t.temps[1].celsius, 28.7);
        assert_eq!(t.temps[2].name, "zone 2");
        assert!(from_zones(&[]).is_none());
    }
}
