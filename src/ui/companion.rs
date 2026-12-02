//! The card on the Screen and Messages tabs when the phone has no
//! companion app, or an older one than needed: install it - from the APK
//! beside the program, or (an explicit click; a build with the `net`
//! feature) downloaded from its GitHub release. Both are checked against
//! the pinned SHA-256 before anything touches the phone
//! (crate::companion_get).

use egui::{RichText, Ui};

use crate::ops::CompanionFrom;

/// Where the full README tells how to switch the companion on.
pub const DOCS: &str = "https://github.com/c0decave/axross-android-buddy/blob/main/docs/README-full.md#the-companion-app";

/// What the card can do now.
pub struct Card<'a> {
    pub why: &'a str,
    pub bundled: Option<&'a std::path::Path>,
    pub busy: bool,
    pub result: Option<&'a Result<String, String>>,
    /// Another device has the phone's serial: nothing is installed.
    pub twin: bool,
}

pub enum Choice {
    Install(CompanionFrom),
    /// Installed: the tab connects again.
    Again,
}

pub fn card(ui: &mut Ui, c: Card<'_>) -> Option<Choice> {
    let mut out = None;
    let pal = crate::theme::palette(ui.ctx());
    egui::Frame::group(ui.style())
        .fill(pal.notice_bg)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(format!(
                    "{} (needed for the live view with input, messages, the clipboard and notifications). Install it now?",
                    c.why
                ))
                .color(pal.notice_text),
            );
            ui.horizontal_wrapped(|ui| {
                let can = !c.busy && !c.twin;
                if ui
                    .add_enabled(
                        can && c.bundled.is_some(),
                        egui::Button::new("Install from this download"),
                    )
                    .on_hover_text(match c.bundled {
                        Some(p) => format!(
                            "The companion {} beside this program ({}), checked against its pinned SHA-256",
                            buddy_companion::setup::NEEDED_RELEASE,
                            p.display()
                        ),
                        None => "No companion APK beside this program".into(),
                    })
                    .clicked()
                    && let Some(p) = c.bundled
                {
                    out = Some(Choice::Install(CompanionFrom::Bundled(p.to_path_buf())));
                }
                if crate::companion_get::CAN_DOWNLOAD
                    && c.bundled.is_none()
                    && ui
                        .add_enabled(can, egui::Button::new("Download from GitHub and install"))
                        .on_hover_text(format!(
                            "{} - the companion's release by its tag, checked against its pinned SHA-256 before it is installed. The program's only network access, and only on this click.",
                            crate::companion_get::download_url(buddy_companion::setup::NEEDED_RELEASE)
                        ))
                        .clicked()
                {
                    out = Some(Choice::Install(CompanionFrom::Download));
                }
                if c.busy {
                    ui.spinner();
                    ui.label("Installing…");
                }
            });
            if c.twin {
                ui.label(
                    RichText::new("Another device has this phone's serial: nothing is installed until only one is attached.")
                        .weak(),
                );
            }
            match c.result {
                Some(Ok(t)) => {
                    ui.label(format!(
                        "{t}. On the phone, open axross companion and turn on its switches (screen, control) and its Accessibility service."
                    ));
                    ui.horizontal(|ui| {
                        ui.hyperlink_to("How to switch it on", DOCS);
                        if ui.button("Connect again").clicked() {
                            out = Some(Choice::Again);
                        }
                    });
                }
                Some(Err(e)) => super::error_label(ui, e),
                None => {}
            }
        });
    out
}
