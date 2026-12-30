//! The card on the Screen tab when something was refused because a switch
//! is off on the phone: "Remote control is off on the phone. [Open the
//! switch on the phone]". The button opens the companion app on the phone
//! at that switch, marked (`setup::show_optin`, on the link's worker); the
//! phone's user turns it on there with one tap - the program never sets a
//! switch. The card goes as soon as the companion says the switch is on
//! (`optins.changed`), and what was refused is not done then: the user
//! does it again (no delayed taps). One card at a time, inline - never a
//! dialog per refusal.

use egui::{RichText, Ui};

use crate::link::LinkInfo;

/// What a switch allows (the card's first words), and its text in the
/// companion app.
pub fn names(switch: &str) -> (&'static str, &'static str) {
    match switch {
        "screen" => ("Screen sharing", "Share the screen with the computer"),
        "control" => ("Remote control", "Let the computer tap, swipe and type"),
        "clipboard" => (
            "Setting the phone's clipboard",
            "Let the computer set the clipboard",
        ),
        "clipboard_read" => (
            "Reading the phone's clipboard",
            "Let the computer read the clipboard",
        ),
        "share" => (
            "Sharing files into apps",
            "Let the computer share files into apps",
        ),
        "notifications" => (
            "The notification mirror",
            "Show these apps' notifications on the computer",
        ),
        "keep_awake" => (
            "Keeping the screen on",
            "Keep the screen on while the computer controls it",
        ),
        "chat_copy" => (
            "The chat copy",
            "Keep a copy of new chat messages for the computer",
        ),
        "relay" => ("The encrypted connection", "adb relay"),
        _ => ("A switch", "the switch"),
    }
}

/// Whether the companion says `switch` is on.
pub fn is_on(i: &LinkInfo, switch: &str) -> bool {
    match switch {
        "screen" => i.screen,
        "control" => i.control,
        "clipboard" => i.clipboard,
        "clipboard_read" => i.clipboard_read,
        "share" => i.share,
        "notifications" => i.notifications,
        "keep_awake" => i.keep_awake,
        "chat_copy" => i.chat_copy,
        _ => false,
    }
}

pub enum Choice {
    /// Open the switch on the phone.
    Open,
    Hide,
}

/// The card: `can_open` - the companion can open its switches
/// (`optins.show`); `opened` - the user asked already.
pub fn card(ui: &mut Ui, switch: &str, can_open: bool, opened: bool) -> Option<Choice> {
    let (what, label) = names(switch);
    let pal = crate::theme::palette(ui.ctx());
    let mut out = None;
    crate::ui::kit::group_frame(ui)
        .fill(pal.cool_soft)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!("{what} is off on the phone."))
                        .strong()
                        .color(pal.ink),
                );
                if can_open {
                    if ui
                        .button("Open the switch on the phone")
                        .on_hover_text(format!(
                            "Opens the companion app on the phone at \"{label}\": you turn it on \
                             there with one tap. Nothing is switched from here."
                        ))
                        .clicked()
                    {
                        out = Some(Choice::Open);
                    }
                } else {
                    ui.label(
                        RichText::new(format!(
                            "Open the companion app on the phone and turn on \"{label}\"."
                        ))
                        .color(pal.ink),
                    );
                }
                if ui.small_button("Hide").clicked() {
                    out = Some(Choice::Hide);
                }
            });
            let hint = if switch == "screen" {
                // (the live view itself was refused: it goes on by itself)
                format!(
                    "Once \"{label}\" is on, the view goes on by itself (Android asks before the screen is shared)."
                )
            } else if opened {
                format!(
                    "Opened on the phone: tap \"{label}\" there. Then do again what was refused - it is not done by itself."
                )
            } else {
                "What was refused is not done later: do it again once the switch is on.".into()
            };
            ui.label(RichText::new(hint).color(pal.ink));
        });
    out
}

#[cfg(test)]
mod tests {
    /// Every switch the companion has is named (the Companion tab lists
    /// them all) - none falls back to "A switch".
    #[test]
    fn every_switch_has_its_name() {
        for s in buddy_companion::setup::SWITCHES {
            let (what, label) = super::names(s);
            assert_ne!(what, "A switch", "{s}");
            assert_ne!(label, "the switch", "{s}");
        }
    }
}
