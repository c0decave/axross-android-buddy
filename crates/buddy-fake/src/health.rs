//! Device health on the fake phone (0.2.0): what `/proc/stat`, the CPU
//! frequencies, `ps`, `top`, `du`, `find` and the health `dumpsys`
//! services print - by default a modern phone's text, changing from read
//! to read (the CPU times grow, so a load can be computed) - and phones
//! made after real Android versions' output ([`android5`], [`android7`],
//! [`android10`], [`android14`]): missing fields, older formats, vendor
//! lines, a decimal comma and grouping dots where a localised build
//! prints them.
//!
//! Every value here is made up: no real phone's numbers, names or
//! identifiers.

use crate::phone::{Node, Phone};

/// `/proc/stat` after `n` reads: every core busier than at the last one.
pub fn proc_stat(cpus: u16, n: u64) -> String {
    let mut out = String::new();
    let mut all = [0u64; 7];
    let mut lines = Vec::new();
    for c in 0..cpus as u64 {
        // (core c: busy (c+1)*10 % of the time - 1000 jiffies a read)
        let busy = 100 * (c % 9 + 1) * (n + 1);
        let idle = 1000 * (n + 1) - busy;
        let v = [
            busy * 6 / 10,
            busy / 10,
            busy * 3 / 10,
            idle,
            5 * (n + 1),
            0,
            1,
        ];
        for (a, b) in all.iter_mut().zip(v) {
            *a += b;
        }
        lines.push(format!(
            "cpu{c} {} {} {} {} {} {} {} 0 0 0\n",
            v[0], v[1], v[2], v[3], v[4], v[5], v[6]
        ));
    }
    out.push_str(&format!(
        "cpu  {} {} {} {} {} {} {} 0 0 0\n",
        all[0], all[1], all[2], all[3], all[4], all[5], all[6]
    ));
    for l in lines {
        out.push_str(&l);
    }
    out.push_str("intr 123456 0 0 0\nctxt 987654\nbtime 1764000000\nprocesses 4321\nprocs_running 2\nprocs_blocked 0\n");
    out
}

/// A sysfs file of the CPUs, or None.
pub fn cpu_sysfs(cpus: u16, n: u64, path: &[u8]) -> Option<String> {
    let p = std::str::from_utf8(path).ok()?;
    if p == "/sys/devices/system/cpu/possible" || p == "/sys/devices/system/cpu/online" {
        return Some(format!("0-{}\n", cpus.saturating_sub(1)));
    }
    let rest = p.strip_prefix("/sys/devices/system/cpu/cpu")?;
    let (num, file) = rest.split_once("/cpufreq/")?;
    let c: u64 = num.parse().ok()?;
    if c >= cpus as u64 {
        return None;
    }
    match file {
        "scaling_cur_freq" => Some(format!(
            "{}\n",
            300_000 + (c * 100_000 + n * 50_000) % 2_000_000
        )),
        "cpuinfo_max_freq" => Some(format!("{}\n", if c < 4 { 1_800_000 } else { 2_850_000 })),
        _ => None,
    }
}

/// The processes `ps` and `top` show: (pid, user, rss KiB, CPU ticks
/// per read, name).
const PROCS: &[(u32, &str, u64, u64, &str)] = &[
    (1, "root", 9_876, 1, "init"),
    (612, "system", 412_345, 40, "system_server"),
    (1301, "u0_a123", 198_765, 25, "com.android.systemui"),
    (2210, "u0_a200", 301_234, 90, "org.example.notes"),
    (2211, "u0_a200", 45_678, 5, "org.example.notes:sync"),
    (3002, "shell", 3_456, 0, "ps"),
    (77, "root", 0, 2, "[kworker/u16:3]"),
];

/// toybox `ps -A -o PID,USER,RSS,TIME+,NAME` (Android 8 and later).
pub fn ps(n: u64) -> String {
    let mut out = String::from("  PID USER            RSS     TIME+ NAME\n");
    for (pid, user, rss, per, name) in PROCS {
        // hundredths of a second: `per` per read
        let cs = 12_345 + per * 100 * n;
        let (m, s, h) = (cs / 6000, cs / 100 % 60, cs % 100);
        out.push_str(&format!(
            "{pid:>5} {user:<12} {rss:>7} {m:>3}:{s:02}.{h:02} {name}\n"
        ));
    }
    out
}

/// toolbox `top -n 1` (Android 7 and older).
pub fn top_old() -> String {
    let mut out = String::from(
        "\n\nUser 12%, System 5%, IOW 0%, IRQ 0%\nUser 60 + Nice 0 + Sys 25 + Idle 415 + IOW 0 + IRQ 0 + SIRQ 0 = 500\n\n  PID PR CPU% S  #THR     VSS     RSS PCY UID      Name\n",
    );
    for (i, (pid, user, rss, per, name)) in PROCS.iter().enumerate() {
        out.push_str(&format!(
            "{pid:>5} {:>2} {:>3}% S {:>5} {:>7}K {:>7}K  fg {user:<8} {name}\n",
            i % 4,
            per / 2,
            10 + i,
            rss * 3,
            rss
        ));
    }
    out
}

/// The default `dumpsys thermalservice` (Android 11 and later).
pub const THERMAL_MODERN: &str = "IsStatusOverride: false
ThermalEventListeners:
\tcallbacks: 2
\tkilled: false
\tbroadcasts count: -1
ThermalStatusListeners:
\tcallbacks: 1
\tkilled: false
\tbroadcasts count: -1
Thermal Status: 1
Cached temperatures:
\tTemperature{mValue=30.0, mType=2, mName=battery, mStatus=0}
HAL Ready: true
HAL connection:
\tThermalHAL AIDL 1  connected: yes
Current temperatures from HAL:
\tTemperature{mValue=41.5, mType=0, mName=cpu0, mStatus=1}
\tTemperature{mValue=44.25, mType=0, mName=cpu4, mStatus=1}
\tTemperature{mValue=38.0, mType=1, mName=gpu, mStatus=0}
\tTemperature{mValue=31.2, mType=2, mName=battery, mStatus=0}
\tTemperature{mValue=33.9, mType=3, mName=skin, mStatus=0}
\tTemperature{mValue=NaN, mType=4, mName=usb_port, mStatus=0}
Current cooling devices from HAL:
\tCoolingDevice{mValue=0, mType=2, mName=cpu0}
Temperature static thresholds from HAL:
\tTemperatureThreshold{mType=0, mName=cpu0, mHotThrottlingThresholds=[NaN, 75.0, 80.0, 85.0, 90.0, 95.0, 100.0], mColdThrottlingThresholds=[NaN, NaN, NaN, NaN, NaN, NaN, NaN]}
";

/// The default `dumpsys diskstats` (Android 8 and later).
pub const DISKSTATS_MODERN: &str = "Latency: 2ms [512B Data Write]
Recent Disk Write Speed (kB/s) = 51234
Data-Free: 53916980K / 115282340K total = 46% free
Cache-Free: 53916980K / 115282340K total = 46% free
System-Free: 0K / 5683028K total = 0% free
File-based Encryption: true
App Size: 9876543210
App Data Size: 3456789012
App Cache Size: 1234567890
Photos Size: 14123456789
Videos Size: 8123456789
Audio Size: 523456789
Downloads Size: 1023456789
System Size: 12345678901
Other Size: 2345678901
Package Names: [\"com.android.settings\",\"org.example.notes\",\"com.example.video\"]
App Sizes: [123456789,45678901,987654321]
App Data Sizes: [2345678,345678901,123456789]
Cache Sizes: [1234567,234567890,876543210]
";

/// The default `dumpsys meminfo` (its summary at the end).
pub const MEMINFO_MODERN: &str = "Applications Memory Usage (in Kilobytes):
Uptime: 12345678 Realtime: 23456789

Total PSS by process:
    412,345K: system (pid 612)
    301,234K: org.example.notes (pid 2210 / activities)
    198,765K: com.android.systemui (pid 1301)
     45,678K: org.example.notes:sync (pid 2211)

Total PSS by OOM adjustment:
    412,345K: System
        412,345K: system (pid 612)

Total RAM: 7,864,320K (status normal)
 Free RAM: 3,145,728K (  456,789K cached pss + 2,234,567K cached kernel +   454,372K free)
      ION:   123,456K (   98,765K mapped +    24,691K unmapped +         0K pools)
 Used RAM: 4,012,345K (3,512,345K used pss +   500,000K kernel)
 Lost RAM:   706,247K
     ZRAM:   456,789K physical used for 1,234,567K in swap (4,194,300K total swap)
   Tuning: 256 (large 512), oom   322,560K, restore limit   107,520K (high-end-gfx)
";

/// The default `dumpsys telephony.registry` (Android 10 and later; two
/// slots, the second without a SIM). The call, service and cell lines are
/// there as a real phone has them - the parser must never take them.
pub const RADIO_MODERN: &str = "last known state:
  Phone Id=0
  mCallState=0
  mRingingCallState=0
  mForegroundCallState=0
  mBackgroundCallState=0
  mPreciseCallState=Ringing call state: 0, Foreground call state: 0, Background call state: 0, Disconnect cause: -1, Precise disconnect cause: -1
  mCallDisconnectCause=-1
  mCallPreciseDisconnectCause=-1
  mCallIncomingNumber=+15550100
  mServiceState={mVoiceRegState=0(IN_SERVICE), mDataRegState=0(IN_SERVICE), mOperatorAlphaLong=Example Mobile, mOperatorNumeric=00101}
  mVoiceActivationState=0
  mDataActivationState=0
  mUserMobileDataState=false
  mSignalStrength=SignalStrength:{mCdma=Invalid,mGsm=Invalid,mWcdma=Invalid,mTdscdma=Invalid,mLte=CellSignalStrengthLte: rssi=-61 rsrp=-89 rsrq=-9 rssnr=12 cqi=2147483647 ta=2147483647 level=3 parametersUseForLevel=0,mNr=CellSignalStrengthNr:{ csiRsrp = 2147483647 csiRsrq = 2147483647 csiCqiTableIndex = 2147483647 csiCqiReport = [] ssRsrp = -97 ssRsrq = -11 ssSinr = 8 level = 2 parametersUseForLevel = 0 },primary=CellSignalStrengthLte,voice RAT=13,data RAT=13,isNrConnected = false}
  mMessageWaiting=false
  mCellIdentity=CellIdentityLte:{ mCi=12345678 mPci=123 mTac=4321 mEarfcn=1300 mBands=[3] mBandwidth=2147483647 mMcc=001 mMnc=01 mAlphaLong=Example Mobile mAlphaShort=EXM mAdditionalPlmns={} mCsgInfo=null}
  Phone Id=1
  mCallState=0
  mCallIncomingNumber=
  mServiceState={mVoiceRegState=1(OUT_OF_SERVICE), mDataRegState=1(OUT_OF_SERVICE)}
  mSignalStrength=SignalStrength:{mCdma=Invalid,mGsm=Invalid,mWcdma=Invalid,mTdscdma=Invalid,mLte=Invalid,mNr=Invalid,primary=CellSignalStrengthLte,voice RAT=0,data RAT=0,isNrConnected = false}
  mMessageWaiting=false
local logs:
  2026-12-01T10:00:00.000 - notifyCallState: state=0 incomingNumber=+15550100
";

/// The default `dumpsys batterystats` (its capacities and a short
/// history; the wake locks and app names a real one lists are left out
/// here but are there on a phone - the parser keeps numbers only).
pub const BATTERYSTATS_MODERN: &str = "Battery History (1% used, 47KB used of 4096KB, 12 strings using 1388):
                    0 (15) RESET:TIME: 2026-12-01-08-00-00
                    0 (2) 100 status=full health=good plug=usb temp=280 volt=4350 charge=4120 modemRailChargemAh=0 wifiRailChargemAh=0 +running +wake_lock +plugged +screen
           +1s021ms (2) 100 -plugged status=discharging plug=none wake_reason=0:\"Abort:Some devices failed to suspend\"
       +12m03s004ms (2) 095 temp=301 volt=4210 charge=3910
     +1h00m00s000ms (2) 088 temp=312 volt=4105 charge=3620 +wake_lock=u0a200:\"sync\"
  +2h30m10s500ms (3) 070 temp=320 volt=3990 charge=2880
  +3h00m00s000ms (2) 066 +plugged status=charging plug=usb charge=2720

Per-PID Stats:
  PID 612 wake time: +1m2s3ms

Statistics since last charge:
  System starts: 0, currently on battery: false
  Estimated battery capacity: 4614 mAh
  Last learned battery capacity: 4123 mAh
  Min learned battery capacity: 4050 mAh
  Max learned battery capacity: 4210 mAh
  Time on battery: 3h 0m 0s 0ms (99.0%) realtime, 1h 2m 3s 0ms (34.1%) uptime
";

/// `dumpsys android.hardware.health.IHealth/default` (healthd's
/// BatteryMonitor::dumpState).
pub const HEALTH_HAL: &str =
    "ac: 0 usb: 1 wireless: 0 dock: 0 current_max: 3000000 voltage_max: 5000000
status: 2 health: 2 present: 1
level: 78 voltage: 4012 temp: 312
current now: 1234567
current avg: 1100000
charge counter: 3412000
cycle count: 412
Full charge: 4123000
";

fn file(p: &mut Phone, path: &str, text: &str) {
    p.files
        .insert(path.as_bytes().to_vec(), Node::file(text.as_bytes()));
}

fn sdk(p: &mut Phone, release: &str, sdk: &str) {
    p.props
        .insert("ro.build.version.release".into(), release.into());
    p.props.insert("ro.build.version.sdk".into(), sdk.into());
}

/// A Pixel-like phone on Android 14: Charging state/policy in `dumpsys
/// battery`, the power supply's sysfs readable (cycle count, full and
/// design capacity), the health HAL's dump, batterystats.
pub fn android14(model: &str) -> Phone {
    let mut p = Phone::new(model);
    sdk(&mut p, "14", "34");
    p.dumpsys.insert(
        "battery".into(),
        "Current Battery Service state:
  AC powered: false
  USB powered: true
  Wireless powered: false
  Dock powered: false
  Max charging current: 3000000
  Max charging voltage: 5000000
  Charge counter: 3412000
  status: 2
  health: 2
  present: true
  level: 78
  scale: 100
  voltage: 4012
  temperature: 312
  technology: Li-ion
  Charging state: 1
  Charging policy: 1
  Capacity level: 3
"
        .into(),
    );
    for (f, v) in [
        ("cycle_count", "412"),
        ("charge_full", "4123000"),
        ("charge_full_design", "4614000"),
        ("current_now", "1234567"),
        ("current_avg", "1100000"),
        ("voltage_now", "4012000"),
        ("temp", "312"),
        ("charge_counter", "3412000"),
        ("status", "Charging"),
        ("charge_type", "Fast"),
        ("health", "Good"),
    ] {
        file(
            &mut p,
            &format!("/sys/class/power_supply/battery/{f}"),
            &format!("{v}\n"),
        );
    }
    p.dumpsys.insert(
        "android.hardware.health.IHealth/default".into(),
        HEALTH_HAL.into(),
    );
    p.dumpsys
        .insert("batterystats".into(), BATTERYSTATS_MODERN.into());
    p
}

/// A Samsung-like phone on Android 10: vendor lines in `dumpsys battery`
/// (`current now` in mA), the cycle count only as Samsung's
/// `battery_cycle`, the rest of the power supply unreadable; the thermal
/// service's cached list only, with a decimal comma; `dumpsys meminfo`
/// grouping with dots (a German build).
pub fn android10(model: &str) -> Phone {
    let mut p = Phone::new(model);
    sdk(&mut p, "10", "29");
    p.props
        .insert("ro.product.manufacturer".into(), "samsung".into());
    p.dumpsys.insert(
        "battery".into(),
        "Current Battery Service state:
  AC powered: true
  USB powered: false
  Wireless powered: false
  Max charging current: 1500000
  Max charging voltage: 9000000
  Charge counter: 2989000
  status: 2
  health: 2
  present: true
  level: 64
  scale: 100
  voltage: 3987
  temperature: 334
  technology: Li-ion
  mSecPlugTypeSummary: 1
  LED Charging: true
  LED Low Battery: true
  current now: 1450
  charge counter: 2989000
  Adaptive Fast Charging Settings: true
  Super Fast Charging Settings: false
"
        .into(),
    );
    file(
        &mut p,
        "/sys/class/power_supply/battery/battery_cycle",
        "287\n",
    );
    p.dumpsys.insert(
        "thermalservice".into(),
        "IsStatusOverride: false
ThermalEventListeners:
\tcallbacks: 1
Thermal Status: 0
Cached temperatures:
\tTemperature{mValue=36,5, mType=0, mName=AP, mStatus=0}
\tTemperature{mValue=33,4, mType=2, mName=BAT, mStatus=0}
\tTemperature{mValue=31,0, mType=3, mName=SKIN, mStatus=0}
HAL Ready: true
HAL connection:
\tThermalHAL 2.0 connected: yes
"
        .into(),
    );
    p.dumpsys.insert(
        "meminfo".into(),
        "Applications Memory Usage (in Kilobytes):
Uptime: 1234567 Realtime: 2345678

Total PSS by process:
    356.789K: system (pid 1100)
    210.987K: com.android.systemui (pid 1500)

Total RAM: 5.765.432K (status normal)
 Free RAM: 2.345.678K (  345.678K cached pss + 1.500.000K cached kernel +   500.000K free)
 Used RAM: 2.987.654K (2.500.000K used pss +   487.654K kernel)
 Lost RAM:   432.100K
     ZRAM:   234.567K physical used for   789.012K in swap (2.097.148K total swap)
   Tuning: 256 (large 512), oom   322.560K, restore limit   107.520K (high-end-gfx)
"
        .into(),
    );
    p
}

/// Android 7: no thermal service (the thermal zones' sysfs instead, one
/// in °C and one in m°C), toolbox `top` for the processes, `dumpsys
/// diskstats` without the categories and app sizes, the telephony
/// registry's old positional signal strength.
pub fn android7(model: &str) -> Phone {
    let mut p = Phone::new(model);
    sdk(&mut p, "7.0", "24");
    p.cpus = 4;
    p.dumpsys.insert(
        "battery".into(),
        "Current Battery Service state:
  AC powered: false
  USB powered: true
  Wireless powered: false
  Max charging current: 500000
  Max charging voltage: 5000000
  Charge counter: 1876000
  status: 5
  health: 2
  present: true
  level: 100
  scale: 100
  voltage: 4350
  temperature: 287
  technology: Li-ion
"
        .into(),
    );
    p.dumpsys.insert(
        "thermalservice".into(),
        "Can't find service: thermalservice\n".into(),
    );
    file(
        &mut p,
        "/sys/class/thermal/thermal_zone0/type",
        "tsens_tz_sensor0\n",
    );
    file(&mut p, "/sys/class/thermal/thermal_zone0/temp", "37\n");
    file(&mut p, "/sys/class/thermal/thermal_zone1/type", "battery\n");
    file(&mut p, "/sys/class/thermal/thermal_zone1/temp", "28700\n");
    p.dumpsys.insert(
        "diskstats".into(),
        "Latency: 4ms [512B Data Write]
Recent Disk Write Speed (kB/s) = 21000
Data-Free: 9123456K / 25000000K total = 36% free
Cache-Free: 400000K / 409600K total = 97% free
System-Free: 123456K / 3000000K total = 4% free
"
        .into(),
    );
    p.dumpsys.insert(
        "telephony.registry".into(),
        "last known state:
  mCallState=0
  mCallIncomingNumber=
  mServiceState=0 0 voice home data home Example Mobile EXM 00101  Example Mobile EXM 00101  LTE LTE CSS not supported -1 -1 RoamInd=-1 DefRoamInd=-1 EmergOnly=false IsDataRoamingFromRegistration=false
  mSignalStrength=SignalStrength: 99 0 -120 -160 -120 -1 -1 21 -95 -11 126 2147483647 2147483647 gsm|lte use_rsrp_and_rssnr_for_lte_level  [-128, -118, -108, -98] [-115, -105, -95, -85]
  mMessageWaiting=false
"
        .into(),
    );
    p
}

/// Android 5: no shell_v2 (errors come mixed into the output), toolbox
/// `df` (sizes like `12.5G`, the mount point first), no `stat -c`, no
/// MemAvailable, the shortest `dumpsys battery`, nothing of the thermal
/// service, the zones or the power supply readable.
pub fn android5(model: &str) -> Phone {
    let mut p = Phone::new(model);
    sdk(&mut p, "5.1.1", "22");
    p.shell_v2 = false;
    p.features = "cmd".into();
    p.no_stat = true;
    p.cpus = 4;
    p.dumpsys.insert(
        "battery".into(),
        "Current Battery Service state:
  AC powered: false
  USB powered: true
  Wireless powered: false
  status: 3
  health: 2
  present: true
  level: 55
  scale: 100
  voltage: 3900
  temperature: 300
  technology: Li-ion
"
        .into(),
    );
    p.dumpsys.insert(
        "thermalservice".into(),
        "Can't find service: thermalservice\n".into(),
    );
    p.dumpsys.insert(
        "diskstats".into(),
        "Latency: 6ms [512B Data Write]\nData-Free: 9123456K / 12500000K total = 72% free\n".into(),
    );
    file(
        &mut p,
        "/proc/meminfo",
        "MemTotal:        1923456 kB\nMemFree:          123456 kB\nBuffers:           34567 kB\nCached:           456789 kB\nSwapCached:            0 kB\n",
    );
    p.df = Some(
        "Filesystem               Size     Used     Free   Blksize
/dev                   925.6M    64.0K   925.5M   4096
/system                  1.5G     1.2G   289.8M   4096
/data                   12.5G     3.2G     9.3G   4096
/cache                 400.0M     9.6M   390.4M   4096
/mnt/media_rw/sdcard1    29.7G    10.1G    19.6G   32768
"
        .into(),
    );
    p
}

/// A folder tree to scan: sizes that make a clear order (the files get
/// their bytes; `big` > 1 MiB each).
pub fn storage_tree(p: &mut Phone) {
    let mut add = |path: &str, n: usize| {
        let mut b = path.as_bytes().to_vec();
        let mut at = 1;
        while let Some(i) = b[at..].iter().position(|&c| c == b'/') {
            p.files
                .entry(b[..at + i].to_vec())
                .or_insert_with(Node::dir);
            at += i + 1;
        }
        p.files
            .insert(std::mem::take(&mut b), Node::file(&vec![7u8; n]));
    };
    add("/sdcard/DCIM/Camera/VID_0001.mp4", 3 * 1024 * 1024);
    add("/sdcard/DCIM/Camera/IMG_0002.jpg", 600 * 1024);
    add("/sdcard/Movies/clip.mkv", 2 * 1024 * 1024);
    add("/sdcard/Music/song.ogg", 300 * 1024);
    add("/sdcard/Download/archive.zip", 1536 * 1024);
    add("/sdcard/Download/sub dir/note.txt", 10);
}

/// `du -k [-d N] [-x] -- <root>` over the fake's files: every folder down
/// to depth N (each with all its content), children before parents.
pub fn du(p: &Phone, root: &[u8], depth: Option<usize>) -> Option<String> {
    let root = crate::phone::normalize(root);
    if !matches!(p.files.get(&root), Some(Node::Dir { .. })) {
        return None;
    }
    let mut sizes: std::collections::BTreeMap<Vec<u8>, u64> = Default::default();
    sizes.insert(root.clone(), 4);
    for (path, node) in &p.files {
        if !path.starts_with(&root) || path.len() == root.len() {
            continue;
        }
        if path[root.len()] != b'/' {
            continue;
        }
        let kib = match node {
            Node::File { data, .. } => (data.len() as u64).div_ceil(1024).max(4),
            Node::Dir { .. } => 4,
            Node::Symlink { .. } => 0,
        };
        // add to every folder above it, root included
        let mut at = root.len();
        *sizes.get_mut(&root).unwrap() += kib;
        while let Some(i) = path[at + 1..].iter().position(|&c| c == b'/') {
            let dir = path[..at + 1 + i].to_vec();
            *sizes.entry(dir).or_insert(4) += kib;
            at += 1 + i;
        }
        if matches!(node, Node::Dir { .. }) {
            sizes.entry(path.clone()).or_insert(4);
        }
    }
    let depth_of = |p: &[u8]| p[root.len()..].iter().filter(|&&c| c == b'/').count();
    let mut rows: Vec<(&Vec<u8>, &u64)> = sizes
        .iter()
        .filter(|(k, _)| depth.is_none_or(|d| depth_of(k) <= d))
        .collect();
    // children first, as du walks
    rows.sort_by(|a, b| depth_of(b.0).cmp(&depth_of(a.0)).then(a.0.cmp(b.0)));
    let mut out = String::new();
    for (k, v) in rows {
        out.push_str(&format!("{v}\t{}\n", String::from_utf8_lossy(k)));
    }
    Some(out)
}

/// `find <root> -xdev -type f -size +<min>k -exec stat -c '%s %n' {} +`.
pub fn find_big(p: &Phone, root: &[u8], min_kib: u64) -> Option<String> {
    let root = crate::phone::normalize(root);
    if !matches!(p.files.get(&root), Some(Node::Dir { .. })) {
        return None;
    }
    let mut out = String::new();
    for (path, node) in &p.files {
        if let Node::File { data, .. } = node
            && path.starts_with(&root)
            && path.get(root.len()) == Some(&b'/')
            && data.len() as u64 > min_kib * 1024
        {
            out.push_str(&format!(
                "{} {}\n",
                data.len(),
                String::from_utf8_lossy(path)
            ));
        }
    }
    Some(out)
}

/// `pm help`'s `clear` lines: Android 14 has `--cache-only`.
pub fn pm_help(sdk: u32) -> String {
    let clear = if sdk >= 34 {
        "  clear [--user USER_ID] [--cache-only] PACKAGE\n    Deletes data associated with a package. Options are:\n    --user: specifies the user for which we need to clear data\n    --cache-only: a flag which tells if we only need to clear cache data\n"
    } else {
        "  clear [--user USER_ID] PACKAGE\n    Deletes all data associated with a package.\n"
    };
    format!(
        "Package manager (package) commands:\n  help\n    Print this help text.\n\n  path [--user USER_ID] PACKAGE\n    Print the path to the .apk of the given PACKAGE.\n\n{clear}\n  trim-caches DESIRED_FREE_SPACE [internal|UUID]\n    Trim cache files to reach the given free space.\n"
    )
}
