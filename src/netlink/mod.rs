//! The phone's own network (0.5.0): ADB over the phone's Bluetooth
//! tethering (PAN) or its Wi-Fi hotspot, for when there is no cable and no
//! shared Wi-Fi.
//!
//! - [`detect`]: is this computer on such a network (read-only, from the
//!   OS's own tables - [`crate::hostnet`]); candidates are offered, never
//!   acted on;
//! - connecting reuses the wireless-debugging code ([`crate::wifi`]: the
//!   same pairing, the same checks that what answers is the phone), at the
//!   phone's address on that network;
//! - [`Quality`] and the slow-link policy: the round trip and throughput
//!   measured through ADB itself once connected (nothing of buddy's own on
//!   the network), what a slow link changes (the live view, big transfers,
//!   time allowed).
//!
//! Buddy changes nothing about the phone's or the computer's network: it
//! does not switch tethering on, does not join a network, does not touch a
//! route. The user does those (the window says how).

pub mod detect;

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use buddy_adb::{Adb, Cancel, Ctl, Transport};
use buddy_device::info::human_bytes;
use buddy_device::{Cmd, Device};

pub use detect::{Candidate, Confidence, Detection, LinkKind, analyze, preflight};

use crate::jobs::{DeviceKey, Event, Jobs};
use crate::link::LinkOptions;
use crate::wifi::Reached;

/// Below this (kbit/s, a shell stream's) a link counts as slow: the
/// picture's own default (4 Mbit/s) would not fit with room to spare.
pub const SLOW_KBIT_S: u32 = 8_000;
/// Above this round trip (ms, a shell command's) a link counts as slow.
pub const SLOW_RTT_MS: u32 = 150;
/// A transfer of at least this many bytes is asked about on a slow link.
pub const LARGE_TRANSFER: u64 = 20 << 20;
/// What the throughput probe reads from the phone: enough that a fast link
/// still takes longer than its own jitter (a shell's start-up is tens of
/// milliseconds; 48 KB at 8 Mbit/s was 48 ms of signal - review net-1 N7).
pub const PROBE_BYTES: usize = 256 * 1024;
/// How many times the probe runs (the best is the link's: a slow start or a
/// busy moment only ever lowers a sample). A first sample far above the slow
/// mark ends the measuring early.
pub const PROBE_SAMPLES: usize = 3;
/// A sample this fast settles it (kbit/s): no second look.
pub const CLEARLY_FAST_KBIT_S: u32 = 4 * SLOW_KBIT_S;
/// A verdict is provisional until it was seen twice: looked at again after
/// this long.
pub const REMEASURE_PROVISIONAL: Duration = Duration::from_secs(20);
/// A settled verdict is looked at again this often while the phone is used.
pub const REMEASURE_EVERY: Duration = Duration::from_secs(300);
/// A failed measurement is tried again after this long (doubling, to the
/// settled interval).
pub const REMEASURE_AFTER_FAILURE: Duration = Duration::from_secs(30);
/// A sample older than this no longer counts.
pub const SAMPLE_LIFETIME: Duration = Duration::from_secs(900);
/// What a Bluetooth link is taken to manage until it was measured (B/s).
pub const BT_GUESS_BYTES_S: u64 = 150_000;
/// Time allowed is multiplied by this on a slow link.
pub const SLOW_TIME_FACTOR: u32 = 3;

/// What a measurement found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Quality {
    /// The round trip of a small shell command, in ms (median of five).
    pub rtt_ms: u32,
    /// The throughput of a shell stream in kbit/s (None: the probe did not
    /// run on this phone).
    pub kbit_s: Option<u32>,
    /// What several samples came to, with a hysteresis (a link turns slow
    /// or fast only when two looks in a row say so): None for one raw
    /// sample.
    pub verdict: Option<bool>,
}

impl Quality {
    /// A raw sample.
    pub fn sample(rtt_ms: u32, kbit_s: Option<u32>) -> Quality {
        Quality {
            rtt_ms,
            kbit_s,
            verdict: None,
        }
    }

    /// What this one sample's numbers say.
    pub fn slow_by_numbers(&self) -> bool {
        self.rtt_ms > SLOW_RTT_MS || self.kbit_s.is_some_and(|k| k < SLOW_KBIT_S)
    }

    /// The verdict where there is one, else the numbers'.
    pub fn slow(&self) -> bool {
        self.verdict.unwrap_or_else(|| self.slow_by_numbers())
    }

    /// "about 1.4 Mbit/s, 120 ms".
    pub fn describe(&self) -> String {
        match self.kbit_s {
            Some(k) if k >= 1000 => {
                format!("about {:.1} Mbit/s, {} ms", k as f64 / 1000.0, self.rtt_ms)
            }
            Some(k) => format!("about {k} kbit/s, {} ms", self.rtt_ms),
            None => format!("{} ms", self.rtt_ms),
        }
    }
}

/// What the panes know of a phone's link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkNote {
    pub kind: LinkKind,
    pub quality: Option<Quality>,
}

impl LinkNote {
    /// A Bluetooth network is slow by its nature, before and after a
    /// measurement; any other link is slow when it measured so.
    pub fn slow(&self) -> bool {
        self.kind == LinkKind::BluetoothNet || self.quality.is_some_and(|q| q.slow())
    }

    /// "Bluetooth network - slow link (about 1.4 Mbit/s, 120 ms)".
    pub fn text(&self) -> String {
        let mut t = self.kind.label().to_owned();
        if self.slow() {
            t.push_str(" - slow link");
        }
        if let Some(q) = &self.quality {
            t.push_str(&format!(" ({})", q.describe()));
        }
        t
    }

    /// Bytes per second to plan with.
    pub fn bytes_per_s(&self) -> u64 {
        match self.quality.and_then(|q| q.kbit_s) {
            Some(k) if k > 0 => k as u64 * 125,
            _ if self.kind == LinkKind::BluetoothNet => BT_GUESS_BYTES_S,
            _ => 1_000_000,
        }
    }
}

/// The live view's settings on a slow link: a small picture, a few frames
/// a second, a low bit rate; the screenshot mirror's pictures far apart.
/// What the user can still choose (the "full quality" switch) does not go
/// through here.
pub fn slow_options(mut o: LinkOptions) -> LinkOptions {
    let p = &mut o.params;
    p.max_size = if p.max_size == 0 {
        720
    } else {
        p.max_size.min(720)
    };
    p.max_fps = p.max_fps.clamp(1, 10);
    p.bit_rate = p.bit_rate.min(600_000);
    p.quality = p.quality.min(40);
    o.mirror_every = o.mirror_every.max(Duration::from_millis(1500));
    o
}

/// The words for something only a cable can do (the bootloader, fastboot,
/// recovery, sideload, the USB device node): None for a phone on a cable.
/// A phone on the network would leave it when it restarts into such a mode
/// - those modes have no network - and no command could bring it back.
pub fn usb_only(serial: &str, what: &str) -> Option<String> {
    crate::wifi::is_wireless(serial).then(|| {
        format!(
            "Needs a USB cable: this phone is connected over the network, and {what} works only over USB (the bootloader, fastboot and recovery have no network, so the phone would be gone from here). Connect it by cable first."
        )
    })
}

/// A time allowed, lengthened on a slow link.
pub fn scale(d: Duration, slow: bool) -> Duration {
    if slow { d * SLOW_TIME_FACTOR } else { d }
}

/// The factor a phone's calls' times are stretched by (review net-1 N5):
/// 1 on a good link, 3 on a slow one, more where the measured pace is far
/// below what a Bluetooth link manages. Per phone: only its own calls.
pub fn time_factor_of(note: Option<&LinkNote>) -> u32 {
    let Some(n) = note.filter(|n| n.slow()) else {
        return 1;
    };
    match n.quality.and_then(|q| q.kbit_s) {
        Some(k) if k < 400 => 6,
        Some(k) if k < 1_000 => 4,
        _ => SLOW_TIME_FACTOR,
    }
}

/// "about 3 min" for `bytes` at the link's pace.
pub fn estimate(bytes: u64, note: &LinkNote) -> String {
    let secs = bytes / note.bytes_per_s().max(1);
    if secs < 90 {
        format!("about {} s", secs.max(1))
    } else if secs < 90 * 60 {
        format!("about {} min", (secs + 30) / 60)
    } else {
        format!("about {:.1} h", secs as f64 / 3600.0)
    }
}

/// The question before a large transfer on a slow link (None: nothing to
/// ask).
pub fn transfer_warning(bytes: u64, folders: bool, note: &LinkNote) -> Option<String> {
    if !note.slow() || (bytes < LARGE_TRANSFER && !folders) {
        return None;
    }
    let size = human_bytes(bytes);
    Some(if bytes >= LARGE_TRANSFER {
        format!(
            "This phone is on a slow link ({}). About {size} will take {} - and the link is busy meanwhile. Start it anyway?",
            note.text(),
            estimate(bytes, note)
        )
    } else {
        format!(
            "This phone is on a slow link ({}). The folders chosen may hold a lot (their size is not known yet): it can take long, and the link is busy meanwhile. Start it anyway?",
            note.text()
        )
    })
}

/// A connect error in words for the user, with what to check on this kind
/// of link. The text of an error that says what is wrong already (not
/// paired, another phone) is kept as it is.
pub fn explain(error: &str, link: LinkKind) -> String {
    let l = error.to_lowercase();
    let wired_to = match link {
        LinkKind::BluetoothNet => "over Bluetooth",
        LinkKind::Hotspot => "through the hotspot",
        _ => "on this network",
    };
    if l.contains("refused") {
        return format!(
            "The phone's network is reached, but nothing listens at that port ({error}). Wireless debugging is off - or the port is not the one it shows now (Settings → Developer options → Wireless debugging: it names the port, and it changes each time it is switched on). For an older phone, `adb tcpip` was not done, or the phone restarted since."
        );
    }
    if l.contains("no route") || l.contains("network is unreachable") || l.contains("has no route")
    {
        return format!(
            "No route to the phone ({error}): this computer is not on the phone's network. Join it first (the steps above), then Detect again."
        );
    }
    if l.contains("did not answer")
        || l.contains("timed out")
        || l.contains("timeout")
        || l.contains("unable to connect")
    {
        let extra = match link {
            LinkKind::BluetoothNet => {
                " A Bluetooth link is slow and may have dropped: check that the network is still joined, then try again."
            }
            LinkKind::Hotspot => {
                " Some hotspots keep the devices joined to them apart (client isolation), and some phones' Wireless debugging does not run while the hotspot is on: then use `adb tcpip` once over the cable (Older phones), or the phone's normal Wi-Fi."
            }
            _ => "",
        };
        return format!(
            "Nothing answered {wired_to} ({error}). Check that the phone's address is right (Detect again), that Wireless debugging is on, and that nothing on the phone or the network blocks the connection.{extra}"
        );
    }
    error.to_owned()
}

// --- events -------------------------------------------------------------------------------------

#[derive(Debug)]
pub enum NetEvent {
    Detected {
        seq: u64,
        result: Result<Detection, String>,
    },
    Measured {
        key: DeviceKey,
        result: Result<Quality, String>,
    },
    Connected {
        seq: u64,
        link: LinkKind,
        result: Result<Reached, String>,
    },
    Tcpip {
        seq: u64,
        link: LinkKind,
        result: Result<Reached, String>,
    },
}

fn send(jobs: &Jobs, ev: NetEvent) {
    jobs.send(Event::Net(ev), None);
}

/// Reads this computer's network and names the phone networks in it.
pub fn detect(jobs: &Jobs, seq: u64) {
    jobs.spawn_or(
        "net-detect",
        move |jobs| {
            let result = crate::hostnet::collect().map(|s| analyze(&s));
            match &result {
                Ok(d) => log::info!(
                    "netlink: {} phone network candidate(s), {} note(s)",
                    d.candidates.len(),
                    d.problems.len()
                ),
                Err(e) => log::info!("netlink: the network could not be read: {e}"),
            }
            send(jobs, NetEvent::Detected { seq, result });
        },
        move |jobs| {
            jobs.post(Event::Net(NetEvent::Detected {
                seq,
                result: Err("the detection ended by an internal error".into()),
            }));
        },
    );
}

// --- measuring ----------------------------------------------------------------------------------

/// The round trip and throughput through the phone's own shell: five small
/// commands (the median), then up to [`PROBE_SAMPLES`] streams of
/// [`PROBE_BYTES`] zeros (the best). About 256-768 KB, nothing of buddy's
/// own on the network. One sample is never a verdict: the window keeps
/// several ([`Stats`]).
// gui-worker: called from the net-measure job only
pub fn measure_now(dev: &Device, cancel: &Cancel) -> Result<Quality, String> {
    let mut rtts = Vec::new();
    for _ in 0..5 {
        if cancel.is_cancelled() {
            return Err("cancelled".into());
        }
        let ctl = Ctl::timeout(Duration::from_secs(20)).with_cancel(cancel);
        let t = Instant::now();
        dev.run(&Cmd::new("true"), &ctl)
            .map_err(|e| e.to_string())?;
        rtts.push(t.elapsed());
    }
    rtts.sort();
    let rtt = rtts[rtts.len() / 2];
    let probe = Cmd::new("head")
        .lit("-c")
        .arg(&PROBE_BYTES.to_string())
        .map_err(|e| e.to_string())?
        .lit("/dev/zero");
    let mut best: Option<u32> = None;
    for _ in 0..PROBE_SAMPLES {
        if cancel.is_cancelled() {
            return Err("cancelled".into());
        }
        let ctl = Ctl::timeout(Duration::from_secs(90)).with_cancel(cancel);
        let t = Instant::now();
        let got = dev.exec(&probe, &ctl, PROBE_BYTES + 4096);
        let took = t.elapsed();
        match got {
            Ok(b) if b.len() == PROBE_BYTES => {
                // (what the stream cost beyond one round trip)
                let secs = took.saturating_sub(rtt).as_secs_f64().max(0.001);
                let k = ((PROBE_BYTES as f64 * 8.0 / 1000.0) / secs)
                    .round()
                    .min(u32::MAX as f64) as u32;
                best = Some(best.map_or(k, |b| b.max(k)));
                if best.is_some_and(|b| b >= CLEARLY_FAST_KBIT_S) {
                    break;
                }
            }
            // (a probe that did not run on this phone: no more tries)
            _ => break,
        }
    }
    Ok(Quality::sample(
        rtt.as_millis().min(u32::MAX as u128) as u32,
        best,
    ))
}

/// What the window keeps of one phone's measuring (review net-1 N7): the
/// recent samples, the verdict they came to and when to look again. A
/// single sample sets a verdict only provisionally, and nothing is
/// permanent: a slow phone is looked at again, a failed measuring is tried
/// again, old samples are let go.
#[derive(Clone, Debug)]
pub struct Stats {
    /// (when, the sample), oldest first, at most [`Stats::KEEP`].
    pub samples: std::collections::VecDeque<(Instant, Quality)>,
    /// The verdict: slow or not, and whether a second look agreed.
    pub verdict: Option<(bool, bool)>,
    pub next_at: Instant,
    pub failures: u32,
}

impl Stats {
    pub const KEEP: usize = 5;

    pub fn new(now: Instant) -> Stats {
        Stats {
            samples: std::collections::VecDeque::new(),
            verdict: None,
            next_at: now,
            failures: 0,
        }
    }

    /// A sample came. Returns what the panes are to be told.
    pub fn add(&mut self, now: Instant, q: Quality) -> Quality {
        self.failures = 0;
        // (old samples decay)
        self.samples
            .retain(|(t, _)| now.saturating_duration_since(*t) < SAMPLE_LIFETIME);
        let slow_now = q.slow_by_numbers();
        let previous = self.samples.back().map(|(_, p)| p.slow_by_numbers());
        self.samples.push_back((now, q));
        while self.samples.len() > Stats::KEEP {
            self.samples.pop_front();
        }
        self.verdict = Some(match (self.verdict, previous) {
            // the first look: provisional
            (None, _) => (slow_now, false),
            // a second look that agrees settles it
            (Some((v, _)), _) if v == slow_now => (v, true),
            // a verdict that was one look's is overturned by the next
            (Some((_, false)), _) if self.samples.len() <= 2 => (slow_now, false),
            // a change of verdict needs two looks in a row
            (Some(_), Some(p)) if p == slow_now => (slow_now, true),
            // one look that disagrees: the verdict stands, unsettled
            (Some((v, _)), _) => (v, false),
        });
        self.next_at = now
            + if self.verdict.is_some_and(|(_, settled)| settled) {
                REMEASURE_EVERY
            } else {
                REMEASURE_PROVISIONAL
            };
        self.quality().expect("a sample was just added")
    }

    /// A measuring failed: not a verdict of any kind; tried again, later
    /// each time.
    pub fn failed(&mut self, now: Instant) {
        self.failures = self.failures.saturating_add(1);
        let wait = REMEASURE_AFTER_FAILURE * 2u32.saturating_pow(self.failures.min(4) - 1);
        self.next_at = now + wait.min(REMEASURE_EVERY);
    }

    /// Look again now (the user's "Measure again", a changed link).
    pub fn again(&mut self, now: Instant) {
        self.samples.clear();
        self.verdict = None;
        self.failures = 0;
        self.next_at = now;
    }

    pub fn due(&self, now: Instant) -> bool {
        now >= self.next_at
    }

    /// The numbers and verdict as the panes use them: the median round trip
    /// and the best throughput of the samples kept.
    pub fn quality(&self) -> Option<Quality> {
        if self.samples.is_empty() {
            return None;
        }
        let mut rtts: Vec<u32> = self.samples.iter().map(|(_, q)| q.rtt_ms).collect();
        rtts.sort_unstable();
        let kbit = self.samples.iter().filter_map(|(_, q)| q.kbit_s).max();
        Some(Quality {
            rtt_ms: rtts[rtts.len() / 2],
            kbit_s: kbit,
            verdict: self.verdict.map(|(v, _)| v),
        })
    }
}

/// Measures an opened network phone once.
pub fn measure(jobs: &Jobs, key: DeviceKey, dev: Device) {
    let abort_key = key.clone();
    jobs.spawn_or(
        "net-measure",
        move |jobs| {
            let result = measure_now(&dev, &Cancel::new());
            if let Ok(q) = &result {
                log::info!("netlink: link measured: {}", q.describe());
            }
            send(jobs, NetEvent::Measured { key, result });
        },
        move |jobs| {
            jobs.post(Event::Net(NetEvent::Measured {
                key: abort_key,
                result: Err("the measurement ended by an internal error".into()),
            }));
        },
    );
}

// --- connecting ---------------------------------------------------------------------------------

/// A connect over the phone's network.
#[derive(Clone, Debug)]
pub struct ConnectPlan {
    pub link: LinkKind,
    pub addr: SocketAddr,
    /// The phone's own serial / GUID / proof where it is a known one (the
    /// checks of every wireless connect: [`crate::wifi::connect_checked`]).
    pub expect: Option<String>,
    pub guid: Option<String>,
    pub proof: Option<String>,
    /// The Bluetooth address remembered for the known phone.
    pub bt_addr: Option<String>,
    /// The interface the address is to be reached through (the candidate's).
    pub want_iface: Option<String>,
    pub slow: bool,
    /// A check on this link found no Wireless debugging (TLS) listener: what
    /// lets plaintext be offered on a phone's own network ([`crate::tlsplan`]).
    pub tls_absent: bool,
    /// The user opted this phone in to adb tcpip, with the warning.
    pub opted_in: bool,
    /// The Android API level the user confirmed where it could not be read.
    pub sdk_claim: Option<u32>,
    /// What is remembered of the known phone ([`crate::wifi::effective_sdk`]).
    pub stored_sdk: Option<u32>,
    pub tls_seen: bool,
}

/// Connects at the phone's address on its own network: the route is
/// checked first (no route is said as such), the connect is tried twice on
/// a slow link, the phone is checked as any wireless phone is.
pub fn connect(jobs: &Jobs, adb: Adb, seq: u64, plan: ConnectPlan, cancel: Cancel) {
    let link = plan.link;
    jobs.spawn_or(
        "net-connect",
        move |jobs| {
            let result = connect_now(&adb, &plan, &cancel);
            if let Err(e) = &result {
                log::info!("netlink: not connected: {e}");
            }
            send(jobs, NetEvent::Connected { seq, link, result });
        },
        move |jobs| {
            jobs.post(Event::Net(NetEvent::Connected {
                seq,
                link,
                result: Err("the connect ended by an internal error".into()),
            }));
        },
    );
}

// gui-worker: called from the net-connect job only
fn connect_now(adb: &Adb, plan: &ConnectPlan, cancel: &Cancel) -> Result<Reached, String> {
    if let std::net::IpAddr::V4(ip) = plan.addr.ip() {
        // (read now: a detection's reading may be older than the network the
        // user left - review net-1 N11)
        let snap = crate::hostnet::collect()
            .map_err(|e| format!("this computer's network could not be read ({e})"))?;
        // (its text says what is wrong already)
        preflight(&snap, ip, plan.want_iface.as_deref())?;
    }
    let addr = plan.addr.to_string();
    log::info!(
        "netlink: connecting through the {} to {}",
        plan.link.label(),
        crate::logfile::serial(&addr)
    );
    // (this phone's calls get the link's longer times from the first one:
    // the connect, the check; nobody else's do)
    buddy_adb::ctl::set_link_factor(&addr, if plan.slow { SLOW_TIME_FACTOR } else { 1 });
    let tries = if plan.slow { 2 } else { 1 };
    let mut last = String::new();
    for n in 0..tries {
        match crate::wifi::connect_checked(
            adb,
            &addr,
            &crate::wifi::Expect {
                serial: plan.expect.clone(),
                guid: plan.guid.clone(),
                proof: plan.proof.clone(),
                bt_addr: plan.bt_addr.clone(),
                nets: Vec::new(),
                grant: Some(crate::tlsplan::Grant {
                    opted_in: plan.opted_in,
                    absent_links: if plan.tls_absent {
                        vec![plan.link]
                    } else {
                        Vec::new()
                    },
                }),
                sdk_claim: plan.sdk_claim,
                stored_sdk: plan.stored_sdk,
                tls_seen: plan.tls_seen,
            },
            cancel,
        ) {
            Ok(r) => return Ok(r),
            Err(e) => {
                let retry = n + 1 < tries
                    && !cancel.is_cancelled()
                    && (e.contains("did not answer") || e.contains("timed out"));
                last = e;
                if !retry {
                    break;
                }
            }
        }
    }
    Err(explain(&last, plan.link))
}

/// `adb tcpip` for a phone on USB, then connected at the phone's address
/// on its own network (`addr`): for phones without Wireless debugging, and
/// for those whose Wireless debugging does not run on a tethered network.
/// The phone then accepts ADB on the port from that whole network until it
/// restarts - the window says so.
pub fn tcpip(jobs: &Jobs, adb: Adb, seq: u64, key: DeviceKey, plan: ConnectPlan, cancel: Cancel) {
    let link = plan.link;
    jobs.spawn_or(
        "net-tcpip",
        move |jobs| {
            let result = tcpip_now(&adb, &key, &plan, &cancel);
            if let Err(e) = &result {
                log::info!("netlink: adb tcpip not done: {e}");
            }
            send(jobs, NetEvent::Tcpip { seq, link, result });
        },
        move |jobs| {
            jobs.post(Event::Net(NetEvent::Tcpip {
                seq,
                link,
                result: Err("the switch ended by an internal error".into()),
            }));
        },
    );
}

// gui-worker: called from the net-tcpip job only
fn tcpip_now(
    adb: &Adb,
    key: &DeviceKey,
    plan: &ConnectPlan,
    cancel: &Cancel,
) -> Result<Reached, String> {
    let t = Transport {
        serial: key.serial.clone(),
        transport_id: key.transport_id,
    };
    let ctl = Ctl::timeout(Duration::from_secs(10)).with_cancel(cancel);
    let dev = Device::open(adb, &t, &ctl).map_err(|e| e.to_string())?;
    let hw = buddy_device::info::props(&dev, &["ro.serialno"])
        .map_err(|e| e.to_string())?
        .remove(0)
        .1;
    let hw = hw.trim().to_owned();
    // (TLS first, in the worker too - review net-2 Part B)
    let mut sdk = None;
    for n in 0..3 {
        sdk = buddy_device::info::props(&dev, &["ro.build.version.sdk"])
            .ok()
            .and_then(|mut v| v.pop())
            .and_then(|(_, v)| v.trim().parse::<u32>().ok());
        if sdk.is_some() || n == 2 {
            break;
        }
        std::thread::sleep(Duration::from_millis(400));
    }
    let sdk = sdk.or(plan.sdk_claim);
    if sdk.is_none() && !(plan.opted_in && plan.tls_absent) {
        return Err(format!(
            "{}the phone did not say which Android it has. Next: unplug and plug the cable again and allow USB debugging on the phone, then try again - or, if you know it is Android 10 or older, say so in the card above the button.",
            crate::tlsplan::SDK_UNKNOWN
        ));
    }
    if let Some(why) = crate::tlsplan::refusal(
        &crate::tlsplan::plan(sdk, plan.link, plan.tls_absent),
        plan.opted_in,
    ) {
        return Err(why);
    }
    let proof = dev.android_id.as_deref().and_then(crate::wifi::proof_of);
    if hw.is_empty() && proof.is_none() {
        return Err(
            "this phone reports neither a serial number nor an Android ID: it could not be told apart from another device on the network afterwards"
                .into(),
        );
    }
    if let std::net::IpAddr::V4(ip) = plan.addr.ip() {
        // (read now: a detection's reading may be older than the network the
        // user left - review net-1 N11)
        let snap = crate::hostnet::collect()
            .map_err(|e| format!("this computer's network could not be read ({e})"))?;
        preflight(&snap, ip, plan.want_iface.as_deref())?;
    }
    buddy_adb::ctl::set_link_factor(
        &plan.addr.to_string(),
        if plan.slow { SLOW_TIME_FACTOR } else { 1 },
    );
    adb.tcpip(&t, plan.addr.port(), &ctl)
        .map_err(|e| e.to_string())?;
    // (adbd restarts: the port answers after a moment - longer on a slow
    // link; each try gets what is left of the time, no more)
    let within = scale(crate::wifi::TCPIP_WITHIN, plan.slow);
    let started = Instant::now();
    let addr = plan.addr.to_string();
    loop {
        if cancel.is_cancelled() {
            return Err("cancelled".into());
        }
        let left = within.saturating_sub(started.elapsed());
        match crate::wifi::within_scope(cancel, started + within, || {
            crate::wifi::connect_checked_within(
                adb,
                &addr,
                &crate::wifi::Expect {
                    serial: (!hw.is_empty()).then(|| hw.clone()),
                    proof: proof.clone(),
                    // (the refusal above let it through: TLS shown absent on
                    // this link for this phone, or an old Android, and the
                    // opt-in)
                    grant: Some(crate::tlsplan::Grant {
                        opted_in: plan.opted_in,
                        absent_links: vec![plan.link],
                    }),
                    sdk_claim: sdk,
                    ..Default::default()
                },
                cancel,
                left.clamp(Duration::from_secs(2), crate::wifi::CONNECT_DEADLINE),
            )
        }) {
            Ok(r) => return Ok(r),
            Err(e) if started.elapsed() >= within => {
                return Err(explain(
                    &format!("switched to TCP, but {addr} did not answer: {e}"),
                    plan.link,
                ));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(500)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(rtt: u32, kbit: u32) -> Quality {
        Quality::sample(rtt, Some(kbit))
    }

    /// N7: one unlucky sample on a good link is a provisional verdict that
    /// the next look overturns - and one lucky sample never settles a slow
    /// one.
    #[test]
    fn one_sample_is_never_a_permanent_mark() {
        let t0 = Instant::now();
        let mut s = Stats::new(t0);
        // the first look is slow (a jittery shell start-up on a fast link)
        let first = s.add(t0, q(40, 5_000));
        assert!(first.slow(), "provisional, but what the panes use");
        assert_eq!(s.verdict, Some((true, false)));
        assert!(!s.due(t0 + Duration::from_secs(19)));
        assert!(s.due(t0 + REMEASURE_PROVISIONAL), "looked at again soon");
        // the second look is fast: the verdict stays slow until two looks in a row say fast
        let t1 = t0 + Duration::from_secs(20);
        let second = s.add(t1, q(10, 90_000));
        assert!(
            !second.slow(),
            "the second look overturns a provisional one: {second:?}"
        );
        // (the best throughput and the median round trip of what was seen)
        assert_eq!(second.kbit_s, Some(90_000));
        // a settled fast verdict does not turn slow on one bad look...
        let t2 = t1 + Duration::from_secs(20);
        let third = s.add(t2, q(12, 80_000));
        assert!(!third.slow());
        assert_eq!(s.verdict, Some((false, true)));
        assert!(s.due(t2 + REMEASURE_EVERY));
        let bad = s.add(t2 + REMEASURE_EVERY, q(400, 700));
        assert!(!bad.slow(), "one bad look: the verdict stands");
        assert_eq!(s.verdict, Some((false, false)), "but it is unsettled");
        assert!(
            s.due(t2 + REMEASURE_EVERY + REMEASURE_PROVISIONAL),
            "and looked at again soon"
        );
        // ... two in a row do
        let again = s.add(t2 + REMEASURE_EVERY + REMEASURE_PROVISIONAL, q(390, 800));
        assert!(again.slow());
        assert_eq!(s.verdict, Some((true, true)));
    }

    #[test]
    fn a_failed_measuring_is_tried_again_and_says_nothing() {
        let t0 = Instant::now();
        let mut s = Stats::new(t0);
        s.failed(t0);
        assert!(s.verdict.is_none() && s.quality().is_none());
        assert!(s.due(t0 + REMEASURE_AFTER_FAILURE));
        assert!(!s.due(t0 + REMEASURE_AFTER_FAILURE / 2));
        s.failed(t0 + REMEASURE_AFTER_FAILURE);
        assert!(!s.due(t0 + REMEASURE_AFTER_FAILURE + REMEASURE_AFTER_FAILURE));
        assert!(s.due(t0 + REMEASURE_AFTER_FAILURE * 3));
        // many failures: never beyond the settled interval
        for i in 0..20 {
            s.failed(t0 + Duration::from_secs(i));
        }
        assert!(s.due(t0 + Duration::from_secs(20) + REMEASURE_EVERY));
        // a failure after good samples keeps them
        let mut s = Stats::new(t0);
        s.add(t0, q(10, 90_000));
        s.failed(t0);
        assert_eq!(s.quality().unwrap().kbit_s, Some(90_000));
    }

    #[test]
    fn old_samples_decay_and_again_forgets() {
        let t0 = Instant::now();
        let mut s = Stats::new(t0);
        s.add(t0, q(300, 500));
        let later = t0 + SAMPLE_LIFETIME + Duration::from_secs(1);
        let fast = s.add(later, q(10, 90_000));
        assert_eq!(s.samples.len(), 1, "the old slow sample is gone");
        assert_eq!(fast.kbit_s, Some(90_000));
        s.again(later);
        assert!(s.verdict.is_none() && s.due(later));
    }

    #[test]
    fn a_clearly_fast_link_needs_one_probe_only() {
        // 256 KB at the "clearly fast" mark take 66 ms of signal: above it
        // a second and third probe tell nothing new
        const { assert!(CLEARLY_FAST_KBIT_S >= 4 * SLOW_KBIT_S) };
        // (enough bytes that jitter is not the signal)
        const { assert!(PROBE_BYTES >= 256 * 1024) };
        const { assert!(PROBE_SAMPLES == 3) };
    }

    #[test]
    fn slow_is_by_numbers_and_by_nature() {
        let fast = Quality {
            rtt_ms: 4,
            kbit_s: Some(200_000),
            verdict: None,
        };
        let bt = Quality {
            rtt_ms: 90,
            kbit_s: Some(1_400),
            verdict: None,
        };
        assert!(!fast.slow());
        assert!(bt.slow());
        assert!(
            Quality {
                rtt_ms: 400,
                kbit_s: None,
                verdict: None
            }
            .slow(),
            "a long round trip alone is slow"
        );
        assert!(
            !LinkNote {
                kind: LinkKind::Wifi,
                quality: Some(fast)
            }
            .slow()
        );
        assert!(
            LinkNote {
                kind: LinkKind::Hotspot,
                quality: Some(bt)
            }
            .slow()
        );
        // a Bluetooth network is slow before it is measured, and by its nature
        assert!(
            LinkNote {
                kind: LinkKind::BluetoothNet,
                quality: None
            }
            .slow()
        );
        assert!(
            LinkNote {
                kind: LinkKind::BluetoothNet,
                quality: Some(fast)
            }
            .slow()
        );
        assert!(
            !LinkNote {
                kind: LinkKind::Wifi,
                quality: None
            }
            .slow()
        );
        let t = LinkNote {
            kind: LinkKind::BluetoothNet,
            quality: Some(bt),
        }
        .text();
        assert_eq!(t, "Bluetooth network - slow link (about 1.4 Mbit/s, 90 ms)");
        assert_eq!(
            LinkNote {
                kind: LinkKind::Wifi,
                quality: None
            }
            .text(),
            "Wi-Fi"
        );
    }

    #[test]
    fn the_live_view_is_made_small_on_a_slow_link() {
        let o = slow_options(LinkOptions::default());
        assert_eq!(o.params.max_size, 720);
        assert!(o.params.max_fps <= 10);
        assert!(o.params.bit_rate <= 600_000);
        assert!(o.params.quality <= 40);
        assert!(o.mirror_every >= Duration::from_millis(1500));
        // never raised: a smaller wish stays
        let mut small = LinkOptions::default();
        small.params.max_size = 480;
        small.params.bit_rate = 300_000;
        small.mirror_every = Duration::from_secs(5);
        let o = slow_options(small);
        assert_eq!((o.params.max_size, o.params.bit_rate), (480, 300_000));
        assert_eq!(o.mirror_every, Duration::from_secs(5));
        // the display's own size (0) becomes a bounded one
        let mut own = LinkOptions::default();
        own.params.max_size = 0;
        assert_eq!(slow_options(own).params.max_size, 720);
    }

    #[test]
    fn transfers_are_asked_about_only_when_large_and_slow() {
        let bt = LinkNote {
            kind: LinkKind::BluetoothNet,
            quality: None,
        };
        let wifi = LinkNote {
            kind: LinkKind::Wifi,
            quality: Some(Quality {
                rtt_ms: 5,
                kbit_s: Some(90_000),
                verdict: None,
            }),
        };
        assert!(transfer_warning(500 << 20, false, &wifi).is_none());
        assert!(transfer_warning(1 << 20, false, &bt).is_none());
        let w = transfer_warning(300 << 20, false, &bt).unwrap();
        assert!(
            w.contains("slow link") && w.contains("300") && w.contains("min"),
            "{w}"
        );
        // 300 MiB at 150 kB/s is half an hour
        assert!(
            w.contains("about 35 min") || w.contains("about 34 min"),
            "{w}"
        );
        let f = transfer_warning(0, true, &bt).unwrap();
        assert!(f.contains("folders"), "{f}");
        assert!(transfer_warning(0, true, &wifi).is_none());
    }

    #[test]
    fn errors_say_what_to_check() {
        let e = explain(
            "the phone did not answer (failed to connect to '192.168.44.1:37123': Connection refused): is Wireless debugging on, and the phone on this network?",
            LinkKind::BluetoothNet,
        );
        assert!(
            e.contains("Wireless debugging is off") && e.contains("port"),
            "{e}"
        );
        let e = explain("the phone did not answer (timed out)", LinkKind::Hotspot);
        assert!(
            e.contains("client isolation") && e.contains("adb tcpip"),
            "{e}"
        );
        let e = explain(
            "the phone did not answer (timed out)",
            LinkKind::BluetoothNet,
        );
        assert!(e.contains("slow") && e.contains("dropped"), "{e}");
        let e = explain(
            "this computer has no route to 192.168.44.1: x",
            LinkKind::BluetoothNet,
        );
        assert!(e.contains("not on the phone's network"), "{e}");
        // an error that is already clear is kept
        let s = "another phone answers at this address (its serial is not the one remembered): it was disconnected again";
        assert_eq!(explain(s, LinkKind::Hotspot), s);
        let s =
            "the phone did not accept this computer (x): pair it first (QR code or pairing code)";
        assert_eq!(explain(s, LinkKind::Hotspot), s);
    }

    #[test]
    fn usb_only_things_are_said_so_on_the_network() {
        assert!(usb_only("R58M12345", "x").is_none());
        assert!(usb_only("emulator-5554", "x").is_none());
        let w = usb_only("192.168.44.1:5555", "flashing").unwrap();
        assert!(w.starts_with("Needs a USB cable") && w.contains("flashing"));
        assert!(usb_only("adb-R58-AbC._adb-tls-connect._tcp", "x").is_some());
    }

    #[test]
    fn time_grows_on_a_slow_link() {
        assert_eq!(
            scale(Duration::from_secs(10), false),
            Duration::from_secs(10)
        );
        assert_eq!(
            scale(Duration::from_secs(10), true),
            Duration::from_secs(30)
        );
    }
}
