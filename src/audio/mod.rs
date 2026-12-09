//! Phone audio on this computer during the live view (README "Phone
//! audio"): the phone's sound captured by a helper on the phone
//! ([`helper`], started over ADB with the shell's rights, as scrcpy does),
//! sent as raw 48 kHz stereo PCM (about 1.5 Mbit/s: nothing to decode, no
//! codec library), kept in a small jitter buffer that also absorbs the two
//! clocks' drift (`buddy_media::audio`), and played on an output device of
//! the user's choice ([`output`]).
//!
//! - Off by default; on only by the user's "Phone audio here" in the live
//!   view, for that view (never remembered as on).
//! - Nothing is recorded, nothing of the sound is logged: the buffer holds
//!   a few hundred milliseconds and is gone with the session.
//! - One worker per phone owns the output stream and the helper; a
//!   dropped connection is reconnected (a few tries, with growing pauses);
//!   a missing or vanished output device stops it and says so (sound never
//!   jumps to another device by itself). The GUI only sends commands and
//!   reads events (SPEC section 9).

pub mod helper;
pub mod output;

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use buddy_adb::Cancel;
use buddy_device::Device;
use buddy_media::audio::{Jitter, PHONE_RATE, TARGET_MS};
use crossbeam_channel::{Receiver, Sender, bounded};

use crate::jobs::{DeviceKey, Event, Jobs};
use output::{Backend, Feed, OutputDevice, Playing};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioState {
    Starting,
    Playing,
    /// The connection dropped: trying again.
    Reconnecting,
    Stopped,
    /// It could not start or go on (the text says why); off.
    Failed,
}

/// What the buffer and the output do (never the sound).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AudioStats {
    /// The sound's delay here: the buffer's level (ms).
    pub level_ms: f32,
    pub underruns: u64,
    pub dropped: u64,
    /// Packets the phone dropped (a slow connection).
    pub gaps: u64,
    /// The drift correction (ppm).
    pub drift_ppm: f64,
    pub device: String,
    pub device_rate: u32,
}

#[derive(Clone, Debug)]
pub enum AudioEvent {
    State(AudioState, String),
    Stats(AudioStats),
    /// The output devices (the devices job).
    Devices(Result<Vec<OutputDevice>, String>),
    /// The helper is not on this computer (or not the pinned one): the
    /// view offers to download it.
    NeedHelper,
    /// The helper's download ended.
    HelperDownloaded(Result<String, String>),
}

/// What a start is given.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioOptions {
    /// The output device's id (None: the system's default).
    pub device: Option<String>,
    /// The phone plays on (Android 13+), or is quiet while its sound
    /// plays here.
    pub keep_playing: bool,
    /// 0.0 ..= 2.0
    pub volume: f32,
    /// The jitter buffer's target (ms).
    pub target_ms: u32,
}

impl Default for AudioOptions {
    fn default() -> Self {
        AudioOptions {
            device: None,
            keep_playing: true,
            volume: 1.0,
            target_ms: TARGET_MS,
        }
    }
}

enum AudioCmd {
    Device(Option<String>),
}

/// The GUI's side of the phone audio.
pub struct AudioHandle {
    /// Its events carry this ([`crate::jobs::worker_id`]).
    pub id: u64,
    pub cancel: Cancel,
    volume: Arc<AtomicU32>,
    cmds: Sender<AudioCmd>,
}

impl AudioHandle {
    /// At once, also while playing (never waits).
    pub fn set_volume(&self, v: f32) {
        let v = if v.is_finite() {
            v.clamp(0.0, 2.0)
        } else {
            0.0
        };
        self.volume.store(v.to_bits(), Ordering::Relaxed);
    }

    /// Plays on another device (never waits; false: not taken now).
    pub fn set_device(&self, device: Option<String>) -> bool {
        self.cmds.try_send(AudioCmd::Device(device)).is_ok()
    }

    pub fn stop(&self) {
        self.cancel.cancel();
    }
}

impl Drop for AudioHandle {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// Tries after a dropped connection before giving up, and the pauses.
pub const RETRIES: u32 = 5;
const PAUSES: [u64; 5] = [500, 1000, 2000, 4000, 8000];

/// Starts the phone audio for `key` (the worker does the rest).
pub fn start(
    jobs: &Jobs,
    key: DeviceKey,
    dev: Device,
    opts: AudioOptions,
    backend: Arc<dyn Backend>,
) -> AudioHandle {
    let cancel = Cancel::new();
    let id = crate::jobs::worker_id();
    let volume = Arc::new(AtomicU32::new(opts.volume.clamp(0.0, 2.0).to_bits()));
    let (tx, rx) = bounded(8);
    let (c2, v2) = (cancel.clone(), volume.clone());
    jobs.spawn("audio", move |jobs| {
        let mut sup = Supervisor {
            id,
            jobs: jobs.clone(),
            key,
            dev,
            opts,
            backend,
            cancel: c2,
            volume: v2,
            cmds: rx,
            out: None,
            jitter: Arc::new(std::sync::Mutex::new(Jitter::new(PHONE_RATE, TARGET_MS))),
            gaps: 0,
        };
        sup.run();
        // (the stream ends here, on this thread, before the event says so)
        sup.out = None;
        sup.emit(AudioEvent::State(AudioState::Stopped, String::new()));
    });
    AudioHandle {
        id,
        cancel,
        volume,
        cmds: tx,
    }
}

/// Lists the output devices on a worker (an event with id 0).
pub fn list_devices(jobs: &Jobs, key: DeviceKey, backend: Arc<dyn Backend>) {
    jobs.spawn("audio-devices", move |jobs| {
        let result = backend.devices();
        jobs.send(
            Event::Audio {
                key,
                id: 0,
                ev: AudioEvent::Devices(result),
            },
            None,
        );
    });
}

/// Downloads the helper from the companion's release (the user's click).
pub fn download_helper(jobs: &Jobs, key: DeviceKey) {
    jobs.spawn("audio-helper-get", move |jobs| {
        let result = helper::download().map(|p| p.display().to_string());
        jobs.send(
            Event::Audio {
                key,
                id: 0,
                ev: AudioEvent::HelperDownloaded(result),
            },
            None,
        );
    });
}

struct Supervisor {
    id: u64,
    jobs: Jobs,
    key: DeviceKey,
    dev: Device,
    opts: AudioOptions,
    backend: Arc<dyn Backend>,
    cancel: Cancel,
    volume: Arc<AtomicU32>,
    cmds: Receiver<AudioCmd>,
    out: Option<Box<dyn Playing>>,
    jitter: Arc<std::sync::Mutex<Jitter>>,
    gaps: u64,
}

/// How a session ended.
enum End {
    Stop,
    Again(String),
    Fail(String),
}

// gui-worker: the audio worker's thread
impl Supervisor {
    fn emit(&self, ev: AudioEvent) {
        self.jobs.send(
            Event::Audio {
                key: self.key.clone(),
                id: self.id,
                ev,
            },
            Some(&self.cancel),
        );
    }

    fn state(&self, s: AudioState, detail: impl Into<String>) {
        self.emit(AudioEvent::State(s, detail.into()));
    }

    fn feed(&self) -> Feed {
        Feed {
            jitter: self.jitter.clone(),
            volume: self.volume.clone(),
        }
    }

    /// The output on `device`, or why not (the old one is closed first).
    fn open_output(&mut self, device: Option<&str>) -> Result<(), String> {
        self.out = None;
        let what = match device {
            Some(_) => "the chosen output device",
            None => "the default output device",
        };
        match self.backend.open(device, self.feed()) {
            Ok(o) => {
                // (not the device's name: it may carry a person's)
                log::info!("phone audio: playing on {what} at {} Hz", o.rate());
                self.out = Some(o);
                Ok(())
            }
            Err(e) => Err(format!("phone audio: {what}: {e}")),
        }
    }

    fn run(&mut self) {
        self.state(AudioState::Starting, "starting");
        self.jitter = Arc::new(std::sync::Mutex::new(Jitter::new(
            PHONE_RATE,
            self.opts.target_ms,
        )));
        // the output first: a missing device is said before the phone is
        // touched
        let device = self.opts.device.clone();
        if let Err(e) = self.open_output(device.as_deref()) {
            self.state(AudioState::Failed, e);
            return;
        }
        // (the helper from the companion's APK when it checks out; the jar
        // - the phone's companion release's when it is a verified one, else
        // the pinned helper - only when it is pushed: crate::helper_source)
        let (dev, cancel) = (self.dev.clone(), self.cancel.clone());
        let jar = move || {
            crate::companion_update::phone_jar(&dev, "audio", &cancel).or_else(helper::find_jar)
        };
        let sdk = match helper::sdk(&self.dev, &self.cancel) {
            Ok(s) => s,
            Err(e) => {
                if !self.cancel.is_cancelled() {
                    self.state(AudioState::Failed, e);
                }
                return;
            }
        };
        let source = match helper::choose(sdk, self.opts.keep_playing) {
            Ok(s) => s,
            Err(e) => {
                self.state(AudioState::Failed, e);
                return;
            }
        };
        let params = helper::StartParams {
            sdk,
            source,
            keep_playing: self.opts.keep_playing,
        };
        let mut tries = 0u32;
        loop {
            if self.cancel.is_cancelled() {
                return;
            }
            self.jitter.lock().unwrap().clear();
            let end = match helper::start(
                &self.dev,
                &jar,
                params,
                self.jitter.clone(),
                &self.cancel,
            ) {
                Ok(session) => {
                    tries = 0;
                    let how = match (session.format.source, session.format.keep) {
                        (helper::wire::SOURCE_SUBMIX, _) => {
                            "the phone's whole sound (the phone is quiet meanwhile)"
                        }
                        (_, true) => "the phone's sound (it plays on the phone too)",
                        (_, false) => "the phone's sound (the phone is quiet meanwhile)",
                    };
                    self.state(
                        AudioState::Playing,
                        format!("{how} · {}", session.way.label()),
                    );
                    let end = self.play(&session);
                    drop(session);
                    end
                }
                Err(e) if e.no_jar => {
                    self.emit(AudioEvent::NeedHelper);
                    self.state(
                            AudioState::Failed,
                            if helper::pin().is_some() {
                                e.text
                            } else {
                                format!(
                                    "phone audio needs the helper of companion {} - this build has none pinned yet",
                                    helper::AUDIO_RELEASE
                                )
                            },
                        );
                    return;
                }
                Err(e) if !e.retry => End::Fail(e.text),
                Err(e) => End::Again(e.text),
            };
            match end {
                End::Stop => return,
                End::Fail(why) => {
                    self.state(AudioState::Failed, why);
                    return;
                }
                End::Again(why) => {
                    if self.cancel.is_cancelled() {
                        return;
                    }
                    tries += 1;
                    if tries > RETRIES {
                        self.state(
                            AudioState::Failed,
                            format!("phone audio stopped: {why} (tried {RETRIES} times)"),
                        );
                        return;
                    }
                    log::info!("phone audio: reconnecting ({tries}/{RETRIES}): {why}");
                    self.state(AudioState::Reconnecting, why);
                    let pause = Duration::from_millis(PAUSES[(tries as usize - 1).min(4)]);
                    if let Some(end) = self.idle(pause) {
                        match end {
                            End::Fail(why) => self.state(AudioState::Failed, why),
                            _ => return,
                        }
                        return;
                    }
                }
            }
        }
    }

    /// The commands and the output's health while a session plays; the
    /// stats every half second.
    fn play(&mut self, session: &helper::AudioSession) -> End {
        let mut stats_at = Instant::now();
        loop {
            if let Some(end) = self.idle(Duration::from_millis(100)) {
                return end;
            }
            if !session.is_open() {
                return End::Again(session.reason());
            }
            if stats_at.elapsed() >= Duration::from_millis(500) {
                stats_at = Instant::now();
                self.gaps = session.gaps.load(Ordering::Relaxed);
                self.emit_stats();
            }
        }
    }

    fn emit_stats(&self) {
        let s = self.jitter.lock().unwrap().stats();
        let (device, device_rate) = self
            .out
            .as_ref()
            .map(|o| (o.name(), o.rate()))
            .unwrap_or_default();
        self.emit(AudioEvent::Stats(AudioStats {
            level_ms: s.level_ms,
            underruns: s.underruns,
            dropped: s.dropped,
            gaps: self.gaps,
            drift_ppm: s.correction * 1e6,
            device,
            device_rate,
        }));
    }

    /// Waits `d` in short slices, taking commands and watching the output
    /// and the cancel; Some: the session ends.
    fn idle(&mut self, d: Duration) -> Option<End> {
        let until = Instant::now() + d;
        loop {
            if self.cancel.is_cancelled() {
                return Some(End::Stop);
            }
            while let Ok(c) = self.cmds.try_recv() {
                match c {
                    AudioCmd::Device(dev) => {
                        self.opts.device = dev.clone();
                        if let Err(e) = self.open_output(dev.as_deref()) {
                            return Some(End::Fail(e));
                        }
                        self.emit_stats();
                    }
                }
            }
            if self.out.as_ref().is_some_and(|o| o.lost()) {
                let name = self.out.as_ref().map(|o| o.name()).unwrap_or_default();
                self.out = None;
                return Some(End::Fail(format!(
                    "phone audio stopped: the output device {name} is gone - choose another and turn it on again"
                )));
            }
            let now = Instant::now();
            if now >= until {
                return None;
            }
            std::thread::sleep((until - now).min(Duration::from_millis(20)));
        }
    }
}
