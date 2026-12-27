//! How the window names and marks a phone when several are connected
//! (0.2.0): its model, a short hash of its serial (never the serial
//! itself in a pane: a wireless one is an address), its transport where
//! two share one serial, and a colour of its own - the same in the device
//! list, the panes, the job list and the questions. The colour is never
//! the only sign: the name is always beside it.

use buddy_device::Device;
use buddy_device::identity::Identity;
use egui::{RichText, Ui};

use crate::jobs::DeviceKey;

/// A short hash of a serial: "#3fa2" (the log's hashed serial, cut).
pub fn short_hash(serial: &str) -> String {
    let h = crate::logfile::serial(serial);
    let hex = h.strip_prefix("phone-").unwrap_or(&h);
    format!("#{}", &hex[..4.min(hex.len())])
}

/// One connected phone as the window names it.
#[derive(Clone, Debug)]
pub struct PhoneTag {
    pub key: DeviceKey,
    /// The model ("Pixel 7"), or the hash where it says none.
    pub model: String,
    /// "#3fa2", and "· transport 5" where another phone has its serial.
    pub tag: String,
    /// Another phone has its serial (the twin rules apply).
    pub twin: bool,
    pub colour: usize,
    /// Open and listed: what the panes can act on.
    pub dev: Option<Device>,
    /// As read when it was opened (questions read it again).
    pub identity: Option<Identity>,
    /// Where it stands: every surface that shows the phone shows this
    /// state's words and steps ([`crate::nextstep::PhoneState`]).
    pub state: crate::nextstep::PhoneState,
}

impl PhoneTag {
    /// Why the phone cannot be acted on yet, with its next steps (None: it
    /// can).
    pub fn why_not_ready(&self) -> Option<crate::nextstep::Msg> {
        self.state.msg()
    }

    /// "Pixel 7 · #3fa2" (with "· transport 5" for a twin).
    pub fn name(&self) -> String {
        if self.model.is_empty() {
            self.tag.clone()
        } else {
            format!("{} · {}", self.model, self.tag)
        }
    }
}

/// The tag of a phone: its model and the hash, its transport when a twin.
pub fn tag_of(key: &DeviceKey, model: &str, twin: bool) -> (String, String) {
    let model = model.replace('_', " ");
    let mut tag = short_hash(&key.serial);
    if twin {
        tag.push_str(&format!(
            " · transport {}",
            key.transport_id
                .map(|t| t.to_string())
                .unwrap_or_else(|| "-".into())
        ));
    }
    (model, tag)
}

/// The phone's dot and name, one label (the dot's colour, the name in the
/// text colour).
pub fn label(ui: &mut Ui, colour_i: usize, name: &str) -> egui::Response {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.label(RichText::new("●").color(crate::theme::phone_colour(colour_i)));
        ui.label(name);
    })
    .response
}

/// The phone's dot and name, strong (a pane's header).
pub fn strong(ui: &mut Ui, colour_i: usize, name: &str) {
    ui.label(RichText::new("●").color(crate::theme::phone_colour(colour_i)));
    ui.strong(name);
}

/// The lowest colour number not in `taken`.
pub fn free_colour(taken: &[usize]) -> usize {
    (0..).find(|i| !taken.contains(i)).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_and_tags() {
        let k = DeviceKey {
            serial: "R58M1234567".into(),
            transport_id: Some(5),
        };
        let h = short_hash(&k.serial);
        assert!(h.starts_with('#') && h.len() == 5, "{h}");
        assert!(!h.contains("R58M"));
        let (m, t) = tag_of(&k, "Pixel_7", true);
        assert_eq!(m, "Pixel 7");
        assert!(t.ends_with("· transport 5"), "{t}");
        assert_eq!(free_colour(&[0, 1, 3]), 2);
    }
}
