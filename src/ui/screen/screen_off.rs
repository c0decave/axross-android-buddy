//! The live view's "phone screen off" switch (crate::display): the phone's
//! own display dark while its screen is mirrored here. The toolbar's
//! toggle turns it off and on at any time; the setting "Turn the phone's
//! screen off when the view starts" (off by default) turns it off by
//! itself once the picture comes. It comes back on when the toggle is
//! turned off, the view stops or fails, the phone is unplugged, or the
//! program quits - the phone's side does it when this program can't
//! (crash, cable): crate::display's note.

use buddy_device::Device;
use egui::{RichText, Ui};

use crate::display::{self, DisplayEvent, DisplayHandle};
use crate::jobs::Jobs;
use crate::link::LinkState;

/// What the switch shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Shown {
    #[default]
    On,
    Starting,
    Off {
        displays: u32,
        way: String,
        /// Where the helper runs from (crate::helper_source).
        helper: crate::helper_source::HelperWay,
    },
}

#[derive(Default)]
pub struct ScreenOff {
    /// The setting: off by itself when a view starts (saved; off by default).
    pub auto: bool,
    /// The toolbar's toggle: the user wants the phone's display off now.
    pub want: bool,
    handle: Option<DisplayHandle>,
    pub shown: Shown,
    /// Why the last try failed (the toggle went back off).
    pub failed: Option<String>,
    /// The last thing to say (text, is an error).
    pub note: Option<(String, bool)>,
    /// The view the setting turned it off for (once per view).
    auto_for: Option<u64>,
    /// The helper download runs.
    pub downloading: bool,
    download_rx: Option<crossbeam_channel::Receiver<Result<std::path::PathBuf, String>>>,
}

/// The view shows the phone's screen now (the display may go dark: no
/// consent dialog to tap on the phone).
pub fn live(state: LinkState) -> bool {
    matches!(
        state,
        LinkState::Streaming | LinkState::Mirroring | LinkState::Reconnecting
    )
}

impl ScreenOff {
    /// Whether the helper runs now (the display off or going off).
    pub fn running(&self) -> bool {
        self.handle.is_some()
    }

    /// The display back on: the helper ended (the view stopped, the phone
    /// went). The toggle goes off with it.
    pub fn stop(&mut self) {
        self.want = false;
        self.handle = None;
        self.shown = Shown::On;
        self.auto_for = None;
    }

    /// Each frame (all phones, whichever tab shows): starts or ends the
    /// helper as the toggle and the view say, and takes its events.
    pub fn tick(&mut self, jobs: &Jobs, dev: Option<&Device>, link: Option<u64>, state: LinkState) {
        let live = link.is_some() && live(state) && dev.is_some();
        if self.auto && live && link.is_some() && self.auto_for != link {
            self.auto_for = link;
            if self.failed.is_none() {
                self.want = true;
            }
        }
        if link.is_none() && self.want {
            // (the view ended: the toggle with it)
            self.want = false;
        }
        let run = self.want && live;
        match (&self.handle, run, dev) {
            (None, true, Some(dev)) => {
                self.failed = None;
                self.shown = Shown::Starting;
                self.handle = Some(display::start(jobs, dev.clone()));
            }
            (Some(_), false, _) => {
                // (its drop ends the helper: `quit`, the display on)
                self.handle = None;
                self.shown = Shown::On;
            }
            _ => {}
        }
        let events: Vec<DisplayEvent> = match &self.handle {
            Some(h) => h.events.try_iter().collect(),
            None => Vec::new(),
        };
        for ev in events {
            match ev {
                DisplayEvent::Starting => self.shown = Shown::Starting,
                DisplayEvent::Off {
                    displays,
                    way,
                    helper,
                } => {
                    self.note = Some((
                        format!(
                            "The phone's screen is off ({}; {}); it comes back when you turn this off, stop the view or unplug the phone - or with its power button.",
                            display::way_label(&way),
                            helper.label()
                        ),
                        false,
                    ));
                    self.shown = Shown::Off {
                        displays,
                        way,
                        helper,
                    };
                }
                DisplayEvent::Woke => {
                    self.want = false;
                    self.handle = None;
                    self.shown = Shown::On;
                    self.note = Some((
                        "The phone's screen was turned on on the phone (its power button): the switch is off now.".into(),
                        false,
                    ));
                }
                DisplayEvent::Failed(why) => {
                    self.want = false;
                    self.handle = None;
                    self.shown = Shown::On;
                    self.note = Some((format!("Phone screen off: {why}"), true));
                    self.failed = Some(why);
                }
                DisplayEvent::Restored => {
                    if !self.want {
                        self.handle = None;
                        self.shown = Shown::On;
                    }
                }
            }
        }
        if let Some(rx) = &self.download_rx
            && let Ok(r) = rx.try_recv()
        {
            self.downloading = false;
            self.download_rx = None;
            self.note = Some(match r {
                Ok(_) => {
                    self.failed = None;
                    (
                        "The screen-off helper is downloaded and checked.".into(),
                        false,
                    )
                }
                Err(e) => (format!("The screen-off helper: {e}"), true),
            });
        }
        if self.handle.is_some() || self.downloading {
            jobs.repaint_after(std::time::Duration::from_millis(100));
        }
    }

    /// The toolbar's toggle.
    pub fn toggle(&mut self, ui: &mut Ui, can: bool) {
        let mut on = self.want;
        let label = match &self.shown {
            Shown::Starting => "📴 Phone screen off…",
            Shown::Off { .. } => "📴 Phone screen off",
            Shown::On => "📴 Phone screen off",
        };
        let r = ui
            .add_enabled(can || self.want, egui::Checkbox::new(&mut on, label))
            .on_hover_text(
                "The phone's own display dark while the view goes on here (as scrcpy's --turn-screen-off). It comes back when you untick this, stop the view, unplug the phone or quit - also if this program crashes. The phone's power button lights it at any time.",
            )
            .on_disabled_hover_text("While the view shows the phone's screen");
        if r.changed() {
            self.want = on;
            if on {
                self.failed = None;
            }
        }
    }

    /// The setting and what the switch has to say (a row under the toolbar).
    pub fn row(&mut self, ui: &mut Ui, jobs: &Jobs) {
        ui.horizontal_wrapped(|ui| self.setting_ui(ui, jobs));
        self.status(ui);
    }

    fn setting_ui(&mut self, ui: &mut Ui, jobs: &Jobs) {
        ui.checkbox(
            &mut self.auto,
            "Turn the phone's screen off when the view starts",
        )
        .on_hover_text(
            "Off by default. The toolbar's \"Phone screen off\" turns it on or off at any time.",
        );
        let needs_download = self
            .failed
            .as_deref()
            .is_some_and(|f| f.contains("download it here"));
        if needs_download
            && crate::companion_get::CAN_DOWNLOAD
            && ui
                .add_enabled(
                    !self.downloading,
                    egui::Button::new("Download the screen-off helper"),
                )
                .on_hover_text(display::download_url(display::DISPLAY_RELEASE))
                .clicked()
        {
            self.downloading = true;
            let (tx, rx) = crossbeam_channel::bounded(1);
            self.download_rx = Some(rx);
            jobs.spawn("display-download", move |jobs| {
                let _ = tx.send(display::download());
                jobs.repaint();
            });
        }
    }

    /// The line under the toolbar while it has something to say.
    fn status(&mut self, ui: &mut Ui) {
        if let Some((t, err)) = &self.note {
            let pal = crate::theme::palette(ui.ctx());
            let mut close = false;
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(t).color(if *err { pal.bad } else { pal.muted }));
                close = ui.small_button("OK").clicked();
            });
            if close {
                self.note = None;
            }
        }
    }
}
