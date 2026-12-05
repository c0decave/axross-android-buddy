//! This computer's sound output for the phone audio: cpal (axross-amp's
//! reviewed audio stack - ALSA on Linux, CoreAudio on macOS, WASAPI on
//! Windows) behind a small trait, so the tests can put a fake device in its
//! place (no sound card in CI).
//!
//! The device's callback renders from the jitter buffer (shared with the
//! network reader under a lock held for one packet or one callback at
//! most) and never allocates. A stream lives on the audio worker's thread
//! from its opening to its end - cpal's streams are not `Send` everywhere -
//! and is dropped there, never on the GUI thread (closing an ALSA stream
//! waits for its thread).

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use buddy_media::audio::Jitter;

/// An output device as the window lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputDevice {
    /// cpal's id (kept in the settings; None in the settings: the default).
    pub id: String,
    pub name: String,
}

/// What a stream plays from.
#[derive(Clone)]
pub struct Feed {
    pub jitter: Arc<Mutex<Jitter>>,
    /// The volume, f32 bits (0.0 .. 2.0).
    pub volume: Arc<AtomicU32>,
}

// gui-worker: the output device's callback thread (and the fake's)
impl Feed {
    /// `frames` of `out` (interleaved, `channels`) rendered at `rate`.
    pub fn render(&self, out: &mut [f32], channels: usize, rate: u32) {
        let v = f32::from_bits(self.volume.load(Ordering::Relaxed));
        let mut j = self.jitter.lock().unwrap_or_else(|p| p.into_inner());
        j.set_volume(v);
        j.render(out, channels, rate);
    }
}

/// A playing stream (dropped: it stops).
pub trait Playing {
    /// What it plays on (the device's name).
    fn name(&self) -> String;
    /// The device's rate.
    fn rate(&self) -> u32;
    /// The device went away (unplugged, the sound server gone).
    fn lost(&self) -> bool;
}

/// Where sound can go.
pub trait Backend: Send + Sync {
    /// The output devices (on a worker: a sound server may be slow).
    fn devices(&self) -> Result<Vec<OutputDevice>, String>;
    /// `device` (an id of [`Backend::devices`]; None: the default) playing
    /// from `feed`. On the audio worker, which keeps the stream.
    fn open(&self, device: Option<&str>, feed: Feed) -> Result<Box<dyn Playing>, String>;
}

/// The device's buffer asked for: 10 ms at 48 kHz (the device may give
/// more; the delay is the jitter buffer's target plus this).
const OUTPUT_BUFFER: u32 = 480;

/// The system's sound output through cpal.
pub struct Cpal;

impl Backend for Cpal {
    // gui-worker: the devices job
    fn devices(&self) -> Result<Vec<OutputDevice>, String> {
        use cpal::traits::{DeviceTrait, HostTrait};
        let host = cpal::default_host();
        let list = host.output_devices().map_err(|e| e.to_string())?;
        let mut out: Vec<OutputDevice> = Vec::new();
        for device in list {
            let (Ok(id), Ok(description)) = (device.id(), device.description()) else {
                continue;
            };
            let id = id.to_string();
            if !out.iter().any(|d| d.id == id) {
                out.push(OutputDevice {
                    id,
                    name: clean(description.name()),
                });
            }
        }
        Ok(out)
    }

    // gui-worker: the audio worker
    fn open(&self, device: Option<&str>, feed: Feed) -> Result<Box<dyn Playing>, String> {
        use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
        let host = cpal::default_host();
        let chosen = match device {
            Some(id) => {
                let found = id
                    .parse::<cpal::DeviceId>()
                    .ok()
                    .and_then(|id| host.device_by_id(&id));
                Some(found.ok_or_else(|| "it is not there (unplugged?)".to_owned())?)
            }
            None => None,
        };
        let device = match chosen {
            Some(d) => d,
            None => host
                .default_output_device()
                .ok_or("this computer has no sound output")?,
        };
        let config = device.default_output_config().map_err(|e| e.to_string())?;
        let name = device
            .description()
            .map(|d| clean(d.name()))
            .unwrap_or_else(|_| "the default output".into());
        let rate = config.sample_rate();
        let format = config.sample_format();
        let small = match config.buffer_size() {
            cpal::SupportedBufferSize::Range { min, max } => {
                Some(cpal::BufferSize::Fixed(OUTPUT_BUFFER.clamp(*min, *max)))
            }
            cpal::SupportedBufferSize::Unknown => None,
        };
        let lost = Arc::new(AtomicBool::new(false));
        let mut result = Err(String::from("no buffer size"));
        for size in small.into_iter().chain([cpal::BufferSize::Default]) {
            let mut stream_config: cpal::StreamConfig = config.into();
            stream_config.buffer_size = size;
            let (f, l) = (feed.clone(), lost.clone());
            result = match format {
                cpal::SampleFormat::F32 => build::<f32>(&device, stream_config, f, l),
                cpal::SampleFormat::I16 => build::<i16>(&device, stream_config, f, l),
                cpal::SampleFormat::U16 => build::<u16>(&device, stream_config, f, l),
                cpal::SampleFormat::I32 => build::<i32>(&device, stream_config, f, l),
                other => Err(format!("its sample format {other:?} is not supported")),
            };
            if result.is_ok() {
                break;
            }
        }
        let stream = result?;
        stream.play().map_err(|e| e.to_string())?;
        Ok(Box::new(CpalPlaying {
            _stream: stream,
            name,
            rate,
            lost,
        }))
    }
}

struct CpalPlaying {
    _stream: cpal::Stream,
    name: String,
    rate: u32,
    lost: Arc<AtomicBool>,
}

impl Playing for CpalPlaying {
    fn name(&self) -> String {
        self.name.clone()
    }
    fn rate(&self) -> u32 {
        self.rate
    }
    fn lost(&self) -> bool {
        self.lost.load(Ordering::Relaxed)
    }
}

/// The pieces a callback renders in (made once: the callback never
/// allocates).
const PIECE: usize = 4096;

// gui-worker: the audio worker builds it; the callback runs on the sound
// system's own thread
fn build<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    feed: Feed,
    lost: Arc<AtomicBool>,
) -> Result<cpal::Stream, String>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
{
    use cpal::traits::DeviceTrait;
    let channels = config.channels.max(1) as usize;
    let rate = config.sample_rate;
    let piece = (PIECE / channels).max(1) * channels;
    let mut scratch = vec![0.0f32; piece];
    device
        .build_output_stream(
            config,
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                for chunk in data.chunks_mut(piece) {
                    let s = &mut scratch[..chunk.len()];
                    feed.render(s, channels, rate);
                    for (o, v) in chunk.iter_mut().zip(s.iter()) {
                        *o = T::from_sample(*v);
                    }
                }
            },
            move |err| {
                // (what failed, never what played)
                log::warn!("phone audio: the output: {err}");
                if matches!(
                    err.kind(),
                    cpal::ErrorKind::DeviceNotAvailable
                        | cpal::ErrorKind::StreamInvalidated
                        | cpal::ErrorKind::HostUnavailable
                ) {
                    lost.store(true, Ordering::Relaxed);
                }
            },
            None,
        )
        .map_err(|e| e.to_string())
}

/// A device name as shown: no control characters, not too long.
fn clean(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(80).collect()
}

/// The tests' sound card: a thread that takes 10 ms of sound every 10 ms,
/// as a device would, and counts what came (never keeps it).
#[doc(hidden)]
#[derive(Default)]
pub struct FakeOutput {
    pub devices: Mutex<Vec<OutputDevice>>,
    /// Frames taken, and those with sound in them.
    pub frames: AtomicU64,
    pub loud: AtomicU64,
    /// The last 10 ms' RMS of the left channel (f32 bits).
    pub rms: AtomicU32,
    /// The RMS of the last 10 ms that had sound all through (f32 bits):
    /// the level of the sound itself, never of a block an underrun or the
    /// start's ramp cut (a loaded machine underruns now and then; the
    /// last block alone may be silence then).
    pub rms_sounding: AtomicU32,
    /// 10 ms blocks with sound in part only, or none, after the first
    /// sound (underruns and ramps).
    pub broken_blocks: AtomicU64,
    /// Streams open now, and opened in all.
    pub live: AtomicUsize,
    pub opened: AtomicUsize,
    /// The device the last stream was opened on.
    pub last: Mutex<Option<String>>,
    /// The tests: every stream's device goes away now.
    pub lose: AtomicBool,
    /// The tests: listing devices fails.
    pub fail_list: AtomicBool,
}

#[doc(hidden)]
#[derive(Clone)]
pub struct Fake(pub Arc<FakeOutput>);

impl Fake {
    pub fn new(devices: &[(&str, &str)]) -> Fake {
        let list = devices
            .iter()
            .map(|(id, name)| OutputDevice {
                id: (*id).into(),
                name: (*name).into(),
            })
            .collect();
        Fake(Arc::new(FakeOutput {
            devices: Mutex::new(list),
            ..FakeOutput::default()
        }))
    }
}

pub const FAKE_RATE: u32 = 44_100;

impl Backend for Fake {
    // gui-worker: the devices job
    fn devices(&self) -> Result<Vec<OutputDevice>, String> {
        if self.0.fail_list.load(Ordering::SeqCst) {
            return Err("the sound server does not answer".into());
        }
        Ok(self.0.devices.lock().unwrap().clone())
    }

    // gui-worker: the audio worker
    fn open(&self, device: Option<&str>, feed: Feed) -> Result<Box<dyn Playing>, String> {
        let devices = self.0.devices.lock().unwrap().clone();
        let d = match device {
            Some(id) => devices
                .iter()
                .find(|d| d.id == id)
                .cloned()
                .ok_or_else(|| "it is not there (unplugged?)".to_owned())?,
            None => devices
                .first()
                .cloned()
                .ok_or("this computer has no sound output")?,
        };
        *self.0.last.lock().unwrap() = Some(d.id.clone());
        self.0.opened.fetch_add(1, Ordering::SeqCst);
        self.0.live.fetch_add(1, Ordering::SeqCst);
        let stop = Arc::new(AtomicBool::new(false));
        let lost = Arc::new(AtomicBool::new(false));
        {
            let (state, stop, lost) = (self.0.clone(), stop.clone(), lost.clone());
            std::thread::Builder::new()
                .name("buddy-fake-output".into())
                .spawn(move || {
                    let n = (FAKE_RATE / 100) as usize;
                    let mut buf = vec![0.0f32; 2 * n];
                    let t0 = std::time::Instant::now();
                    let mut k = 0u32;
                    while !stop.load(Ordering::SeqCst) {
                        if state.lose.load(Ordering::SeqCst) {
                            lost.store(true, Ordering::SeqCst);
                            break;
                        }
                        feed.render(&mut buf, 2, FAKE_RATE);
                        let loud = buf
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .filter(|f| f[0].abs() > 1e-3)
                            .count();
                        state.frames.fetch_add(n as u64, Ordering::SeqCst);
                        state.loud.fetch_add(loud as u64, Ordering::SeqCst);
                        let rms = buddy_media::audio::rms(&buf, 2, 0);
                        state.rms.store(rms.to_bits(), Ordering::SeqCst);
                        // (a 440 Hz sine has a few samples near zero in
                        // 10 ms: "all through" is 98 % of the frames)
                        if loud >= n - n / 50 {
                            state.rms_sounding.store(rms.to_bits(), Ordering::SeqCst);
                        } else if state.loud.load(Ordering::SeqCst) > loud as u64 {
                            state.broken_blocks.fetch_add(1, Ordering::SeqCst);
                        }
                        k += 1;
                        let due = t0 + Duration::from_millis(10 * k as u64);
                        if let Some(w) = due.checked_duration_since(std::time::Instant::now()) {
                            std::thread::sleep(w);
                        }
                    }
                    state.live.fetch_sub(1, Ordering::SeqCst);
                })
                .map_err(|e| e.to_string())?;
        }
        Ok(Box::new(FakePlaying {
            name: d.name,
            stop,
            lost,
        }))
    }
}

struct FakePlaying {
    name: String,
    stop: Arc<AtomicBool>,
    lost: Arc<AtomicBool>,
}

impl Playing for FakePlaying {
    fn name(&self) -> String {
        self.name.clone()
    }
    fn rate(&self) -> u32 {
        FAKE_RATE
    }
    fn lost(&self) -> bool {
        self.lost.load(Ordering::SeqCst)
    }
}

impl Drop for FakePlaying {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}
