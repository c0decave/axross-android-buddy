//! The live view's phone-audio row (crate::audio): "Phone audio here" (off
//! by default, never remembered as on), what the phone does meanwhile, the
//! output device, the volume and how it goes. Everything here draws and
//! sends commands; the worker does the rest (SPEC section 9).

use std::sync::Arc;

use buddy_device::Device;
use egui::{RichText, Ui};

use crate::audio::output::{Backend, Cpal, OutputDevice};
use crate::audio::{self, AudioEvent, AudioHandle, AudioOptions, AudioState, AudioStats};
use crate::jobs::{DeviceKey, Jobs};

pub struct AudioPane {
    pub handle: Option<AudioHandle>,
    pub state: AudioState,
    pub detail: String,
    pub stats: Option<AudioStats>,
    /// The output device's id (None: the system's default; settings).
    pub device: Option<String>,
    /// 0.0 ..= 2.0 (settings).
    pub volume: f32,
    /// The phone plays on meanwhile (settings).
    pub keep_playing: bool,
    pub devices: Option<Result<Vec<OutputDevice>, String>>,
    devices_asked: bool,
    /// The helper is not on this computer: the row offers its download.
    pub need_helper: bool,
    pub downloading: bool,
    pub download_note: Option<(String, bool)>,
    /// Where the sound goes (the tests put a fake sound card here).
    pub backend: Arc<dyn Backend>,
}

impl Default for AudioPane {
    fn default() -> Self {
        AudioPane {
            handle: None,
            state: AudioState::Stopped,
            detail: String::new(),
            stats: None,
            device: None,
            volume: 1.0,
            keep_playing: true,
            devices: None,
            devices_asked: false,
            need_helper: false,
            downloading: false,
            download_note: None,
            backend: Arc::new(Cpal),
        }
    }
}

impl AudioPane {
    pub fn is_on(&self) -> bool {
        self.handle.is_some()
    }

    pub fn start(&mut self, jobs: &Jobs, key: &DeviceKey, dev: &Device) {
        if self.handle.is_some() {
            return;
        }
        let opts = AudioOptions {
            device: self.device.clone(),
            keep_playing: self.keep_playing,
            volume: self.volume,
            ..AudioOptions::default()
        };
        self.state = AudioState::Starting;
        self.detail = "starting…".into();
        self.stats = None;
        self.need_helper = false;
        self.handle = Some(audio::start(
            jobs,
            key.clone(),
            dev.clone(),
            opts,
            self.backend.clone(),
        ));
    }

    /// Off (never waits: the worker ends its stream and the helper).
    pub fn stop(&mut self) {
        if let Some(h) = self.handle.take() {
            h.stop();
            self.state = AudioState::Stopped;
            self.detail.clear();
            self.stats = None;
        }
    }

    pub fn event(&mut self, id: u64, ev: AudioEvent) {
        match ev {
            AudioEvent::Devices(list) => {
                self.devices = Some(list);
                return;
            }
            AudioEvent::HelperDownloaded(r) => {
                self.downloading = false;
                self.download_note = Some(match r {
                    Ok(_) => (
                        "The audio helper is here (checked against its pin): turn phone audio on again."
                            .into(),
                        false,
                    ),
                    Err(e) => (format!("The audio helper's download: {e}"), true),
                });
                if self.download_note.as_ref().is_some_and(|(_, err)| !err) {
                    self.need_helper = false;
                }
                return;
            }
            _ => {}
        }
        // (a stopped worker's late events are not the new one's)
        if self.handle.as_ref().is_none_or(|h| h.id != id) {
            return;
        }
        match ev {
            AudioEvent::State(s, d) => {
                self.state = s;
                self.detail = d;
                if matches!(s, AudioState::Stopped | AudioState::Failed) {
                    // (its worker ends by itself; the row is off)
                    self.handle = None;
                    self.stats = None;
                }
            }
            AudioEvent::Stats(s) => self.stats = Some(s),
            AudioEvent::NeedHelper => self.need_helper = true,
            AudioEvent::Devices(_) | AudioEvent::HelperDownloaded(_) => {}
        }
    }

    fn device_name(&self) -> String {
        match &self.device {
            None => "System default".into(),
            Some(id) => self
                .devices
                .as_ref()
                .and_then(|l| l.as_ref().ok())
                .and_then(|l| l.iter().find(|d| &d.id == id))
                .map(|d| d.name.clone())
                .unwrap_or_else(|| "(a device not listed now)".into()),
        }
    }

    /// The row; `live`: the live view runs (phone audio goes with it).
    pub fn ui(&mut self, ui: &mut Ui, jobs: &Jobs, key: &DeviceKey, dev: &Device, live: bool) {
        if !live && self.handle.is_some() {
            self.stop();
        }
        ui.horizontal_wrapped(|ui| {
            let mut on = self.handle.is_some();
            let r = ui
                .add_enabled(live || on, egui::Checkbox::new(&mut on, "Phone audio here"))
                .on_hover_text(
                    "The phone's sound plays on this computer while the live view runs \
                     (Android 11 or newer; a helper runs on the phone meanwhile, as with scrcpy). \
                     Nothing is recorded or kept.",
                )
                .on_disabled_hover_text("Start the live view first");
            if r.changed() {
                if on {
                    self.start(jobs, key, dev);
                } else {
                    self.stop();
                }
            }
            let before = self.keep_playing;
            // (the question and its two answers kept on one line)
            ui.horizontal(|ui| {
                ui.label("On the phone:");
                ui.radio_value(&mut self.keep_playing, true, "keep playing")
                    .on_hover_text(
                        "Android 13 or newer: the phone plays on; apps that refuse to be \
                         captured stay on the phone only",
                    );
                ui.radio_value(&mut self.keep_playing, false, "mute")
                    .on_hover_text(
                        "The phone is quiet while its sound plays here (Android 11 and 12 \
                         can only do this). Android routes all of its sound here then - \
                         also that of apps that ask not to be captured",
                    );
            });
            if self.keep_playing != before && self.handle.is_some() {
                // (a new start: the helper takes it as an argument)
                self.stop();
                self.start(jobs, key, dev);
            }
            if !self.devices_asked {
                self.devices_asked = true;
                audio::list_devices(jobs, key.clone(), self.backend.clone());
            }
            let mut chosen = self.device.clone();
            egui::ComboBox::from_id_salt(("audio-output", key))
                .selected_text(self.device_name())
                .width(180.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut chosen, None, "System default");
                    if let Some(Ok(list)) = &self.devices {
                        for d in list {
                            ui.selectable_value(&mut chosen, Some(d.id.clone()), &d.name);
                        }
                    }
                })
                .response
                .on_hover_text("This computer's sound output for the phone");
            if chosen != self.device {
                self.device = chosen;
                if let Some(h) = &self.handle {
                    h.set_device(self.device.clone());
                }
            }
            if ui
                .small_button("⟳")
                .on_hover_text("List the sound outputs again")
                .clicked()
            {
                audio::list_devices(jobs, key.clone(), self.backend.clone());
            }
            // (the volume on a line of its own: the slider, its value and its
            // word stay together in a narrow side panel - 0.2.0)
            ui.end_row();
            let mut pct = (self.volume * 100.0).round();
            if ui
                .add(
                    egui::Slider::new(&mut pct, 0.0..=200.0)
                        .suffix(" %")
                        .text("volume"),
                )
                .changed()
            {
                self.volume = (pct / 100.0).clamp(0.0, 2.0);
                if let Some(h) = &self.handle {
                    h.set_volume(self.volume);
                }
            }
        });
        let status = match (self.state, &self.stats) {
            (AudioState::Playing, Some(s)) => Some((
                format!(
                    "Playing {} - about {:.0} ms behind{}",
                    self.detail,
                    s.level_ms + 10.0,
                    if s.underruns > 0 {
                        format!(", {} gap(s)", s.underruns)
                    } else {
                        String::new()
                    }
                ),
                false,
            )),
            (AudioState::Playing, None) => Some((format!("Playing {}", self.detail), false)),
            (AudioState::Starting, _) => Some(("Phone audio: starting…".into(), false)),
            (AudioState::Reconnecting, _) => Some((
                format!("Phone audio: connecting again… ({})", self.detail),
                false,
            )),
            (AudioState::Failed, _) if !self.detail.is_empty() => Some((self.detail.clone(), true)),
            _ => None,
        };
        if let Some((t, err)) = status {
            if err {
                super::error_label(ui, &t);
            } else {
                ui.label(RichText::new(t).weak());
            }
        }
        if let Some(Err(e)) = &self.devices {
            super::error_label(ui, &format!("The sound outputs could not be listed: {e}"));
        }
        if self.need_helper {
            ui.horizontal_wrapped(|ui| {
                let can = cfg!(feature = "net") && audio::helper::pin().is_some();
                if ui
                    .add_enabled(
                        can && !self.downloading,
                        egui::Button::new("Download the audio helper"),
                    )
                    .on_hover_text(format!(
                        "{} from the companion's GitHub release, checked against the SHA-256 this program pins",
                        audio::helper::jar_name(audio::helper::AUDIO_RELEASE)
                    ))
                    .clicked()
                {
                    self.downloading = true;
                    self.download_note = None;
                    audio::download_helper(jobs, key.clone());
                }
                if self.downloading {
                    ui.label(RichText::new("downloading…").weak());
                }
            });
        }
        if let Some((t, err)) = &self.download_note {
            if *err {
                super::error_label(ui, t);
            } else {
                ui.label(RichText::new(t).weak());
            }
        }
    }
}
