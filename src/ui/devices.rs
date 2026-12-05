//! The device list: every phone the adb server knows, by transport, with
//! labels that tell look-alike serials apart.

use egui::{RichText, Ui};

use buddy_adb::devices::{duplicate_serials, placeholder_serial};

use super::App;
use crate::jobs::DeviceKey;

/// The shortest prefix length (at least 6) that tells every serial apart.
pub fn unique_prefix_len(serials: &[&str]) -> usize {
    let longest = serials.iter().map(|s| s.chars().count()).max().unwrap_or(0);
    let mut n = 6.min(longest);
    while n < longest {
        let mut seen = std::collections::HashSet::new();
        let unique = serials
            .iter()
            .all(|s| seen.insert(s.chars().take(n).collect::<String>()));
        if unique {
            return n;
        }
        n += 1;
    }
    longest
}

/// A serial shortened to `n` characters ("…" when cut).
pub fn short_serial(s: &str, n: usize) -> String {
    if s.chars().count() <= n.max(8) {
        s.to_owned()
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}

pub fn list(app: &mut App, ui: &mut Ui) {
    crate::ui::kit::section(ui, "Phones");
    ui.add_space(4.0);
    if ui
        .button("Connect over Wi-Fi…")
        .on_hover_text("Pair a phone by QR code or pairing code (Android 11+), reconnect a known one, or switch an older one with adb tcpip")
        .clicked()
    {
        super::wifi::open(app);
    }
    ui.add_space(4.0);
    fastboot_list(app, ui);
    if app.devices.is_empty() {
        ui.label(RichText::new("none connected").weak());
        return;
    }
    let dups = duplicate_serials(&app.devices);
    let serials: Vec<&str> = app.devices.iter().map(|e| e.serial.as_str()).collect();
    let n = unique_prefix_len(&serials);
    let mut choose = None;
    let mut wifi_act = None;
    let mut toggle: Option<DeviceKey> = None;
    let several = app.devices.len() > 1;
    egui::ScrollArea::vertical().show(ui, |ui| {
        for e in &app.devices {
            let key = DeviceKey::of(e);
            let selected =
                app.selected.as_ref() == Some(&key) && !app.multi.open && !app.pc_modem_shown;
            // (with several phones: a box to act on many at once, and each
            // phone's colour - the same in the panes and the job list)
            let colour = app.colours.get(&key).copied().unwrap_or(0);
            let title = if e.model.is_empty() {
                short_serial(&e.serial, n)
            } else {
                format!(
                    "{}  ·  {}",
                    e.model.replace('_', " "),
                    short_serial(&e.serial, n)
                )
            };
            // (with the last reasons from the connection log: why it was
            // lost, the server restarted, ...)
            let recent: Vec<String> = app
                .conn_log
                .about(&e.serial, 3)
                .into_iter()
                .map(crate::connlog::line)
                .collect();
            let r = ui
                .horizontal(|ui| {
                    if several {
                        let mut on = app.multi.checked.contains(&key);
                        let c = ui
                            .add_enabled(e.state.usable(), egui::Checkbox::without_text(&mut on))
                            .on_hover_text("Act on this phone with others (several phones)");
                        c.widget_info(|| {
                            egui::WidgetInfo::selected(
                                egui::Role::CheckBox,
                                e.state.usable(),
                                on,
                                "Act on this phone with others",
                            )
                        });
                        if c.changed() {
                            toggle = Some(key.clone());
                        }
                        ui.label(RichText::new("●").color(crate::theme::phone_colour(colour)));
                    }
                    ui.selectable_label(selected, title)
                })
                .inner;
            let r = r.on_hover_text(format!(
                "Serial: {}\nTransport: {}\nProduct: {}\nUSB: {}{}",
                e.serial,
                e.transport_id.map(|t| t.to_string()).unwrap_or("-".into()),
                e.product,
                e.usb,
                if recent.is_empty() {
                    String::new()
                } else {
                    format!(
                        "\n\nLast changes (View → Connection log):\n{}",
                        recent.join("\n")
                    )
                }
            ));
            if r.clicked() {
                choose = Some(key.clone());
            }
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                let pal = crate::theme::palette(ui.ctx());
                let color = if e.state.usable() { pal.ok } else { pal.warn };
                ui.label(RichText::new(e.state.label()).small().color(color));
                if dups.contains(&e.serial) {
                    ui.label(
                        RichText::new("same serial twice")
                            .small()
                            .color(crate::theme::palette(ui.ctx()).bad),
                    )
                    .on_hover_text(
                        "Two phones report this serial. Both are kept apart by their transport; \
                         actions that lose data check the phone again before they run.",
                    );
                } else if placeholder_serial(&e.serial) {
                    ui.label(RichText::new("placeholder serial").small().weak())
                        .on_hover_text("This serial is not unique to one phone.");
                }
            });
            // Wi-Fi or USB, the signal, the same phone on both
            if let Some(a) = super::wifi::row(app, ui, e) {
                wifi_act = Some(a);
            }
            ui.add_space(2.0);
        }
    });
    if let Some(k) = toggle
        && !app.multi.checked.remove(&k)
    {
        app.multi.checked.insert(k);
    }
    if several {
        let n = app.multi.checked.len();
        ui.add_space(4.0);
        if ui
            .add_enabled(
                n > 0,
                egui::Button::selectable(app.multi.open, format!("Act on {n} checked phone(s)…")),
            )
            .on_hover_text(
                "Install, push files, take screenshots or restart on all checked phones at once",
            )
            .clicked()
        {
            app.multi.open = true;
            app.selected_fb = None;
            app.pc_modem_shown = false;
        }
    }
    if let Some(k) = choose {
        app.selected = Some(k);
        app.selected_fb = None;
        app.pc_modem_shown = false;
        app.multi.open = false;
    }
    // (modems on this computer: serial ports, no phone needed)
    ui.separator();
    if ui
        .selectable_label(app.pc_modem_shown, "Serial modems (this computer)")
        .on_hover_text("An AT terminal to a USB modem or a phone in modem mode")
        .clicked()
    {
        app.pc_modem_shown = true;
        app.selected_fb = None;
        app.multi.open = false;
    }
    if let Some(a) = wifi_act {
        super::wifi::row_action(app, a);
    }
}

/// Phones in fastboot mode (when the program is there).
fn fastboot_list(app: &mut App, ui: &mut Ui) {
    if app.fb_devices.is_empty() {
        return;
    }
    ui.label(RichText::new("In fastboot mode").small().strong());
    let serials: Vec<&str> = app.fb_devices.iter().map(|d| d.serial.as_str()).collect();
    let dup: Vec<String> = {
        let mut seen = std::collections::HashMap::<&str, usize>::new();
        for s in &serials {
            *seen.entry(s).or_default() += 1;
        }
        seen.into_iter()
            .filter(|(_, n)| *n > 1)
            .map(|(s, _)| s.to_owned())
            .collect()
    };
    let n = unique_prefix_len(&serials);
    let mut choose = None;
    for d in &app.fb_devices {
        let key = crate::fb::FbKey::of(d);
        let sel = app.selected_fb.as_ref() == Some(&key);
        let label = format!(
            "⚙ {}{}",
            short_serial(&d.serial, n),
            if d.usb.is_empty() {
                String::new()
            } else {
                format!("  ·  usb {}", d.usb)
            }
        );
        if ui
            .selectable_label(sel, label)
            .on_hover_text(format!("Serial: {}", d.serial))
            .clicked()
        {
            choose = Some(key);
        }
        if dup.contains(&d.serial) {
            ui.label(
                RichText::new("same serial twice: changes are refused")
                    .small()
                    .color(crate::theme::palette(ui.ctx()).bad),
            );
        }
    }
    if let Some(k) = choose {
        app.selected_fb = Some(k);
        app.pc_modem_shown = false;
    }
    ui.separator();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes_tell_apart() {
        assert_eq!(unique_prefix_len(&["R58M1234567", "R58M1299999"]), 7);
        assert_eq!(unique_prefix_len(&["emulator-5554"]), 6);
        assert_eq!(short_serial("R58M1234567", 7), "R58M123…");
        assert_eq!(short_serial("abc", 6), "abc");
    }
}
