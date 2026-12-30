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

/// The phones as All phones lists them (0.2.0: the page's table - its
/// header has "Connect over Wi-Fi…"): each with its box to act on several,
/// its colour and name, its state and transport, the Wi-Fi row.
pub fn list(app: &mut App, ui: &mut Ui) {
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
    let pal = crate::theme::palette(ui.ctx());
    // (one row a phone, in columns - the design's table, review 0.2.0 UI
    // L7: its box and colour among several, its name (a click opens it),
    // the serial whole in mono, its state as a word, its connection)
    egui::ScrollArea::horizontal().show(ui, |ui| {
        egui::Grid::new("all-phones-table")
            .num_columns(if several { 6 } else { 4 })
            .spacing(egui::vec2(16.0, 8.0))
            .min_row_height(32.0)
            .show(ui, |ui| {
                if several {
                    ui.label("");
                    ui.label("");
                }
                for h in ["Phone", "Serial", "State", "Connection"] {
                    let r = ui.label(crate::ui::kit::medium(h).color(pal.muted).small());
                    r.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::ColumnHeader, true, h)
                    });
                }
                ui.end_row();
                for e in &app.devices {
                    let key = DeviceKey::of(e);
                    let selected = app.selected.as_ref() == Some(&key)
                        && !app.multi.open
                        && !app.pc_modem_shown && !app.pc_fetch_shown;
                    let colour = app.colours.get(&key).copied().unwrap_or(0);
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
                        ui.label(RichText::new("●").color(crate::theme::phone_colour(colour)))
                            .on_hover_text("This phone's colour among the phones connected");
                    }
                    let name = if e.model.is_empty() {
                        short_serial(&e.serial, n)
                    } else {
                        e.model.replace('_', " ")
                    };
                    // (the hover's text made only while it shows: with many
                    // phones listed, not one connection-log scan a row a
                    // frame)
                    let conn_log = &app.conn_log;
                    let r = ui.selectable_label(selected, name).on_hover_ui(|ui| {
                        // (with the last reasons from the connection log: why
                        // it was lost, the server restarted, ...)
                        let recent: Vec<String> = conn_log
                            .about(&e.serial, 3)
                            .into_iter()
                            .map(crate::connlog::line)
                            .collect();
                        ui.label(format!(
                            "Open this phone\nSerial: {}\nTransport: {}\nProduct: {}\nUSB: {}{}",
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
                    });
                    if r.clicked() {
                        choose = Some(key.clone());
                    }
                    ui.label(crate::ui::kit::measured(&e.serial).color(pal.ink_2));
                    ui.horizontal(|ui| {
                        // (a state chip: a word, never the colour alone)
                        let kind = if e.state.usable() {
                            crate::ui::kit::Chip::Ok
                        } else {
                            crate::ui::kit::Chip::Warn
                        };
                        crate::ui::kit::chip(ui, kind, e.state.label());
                        if dups.contains(&e.serial) {
                            ui.label(RichText::new("same serial twice").small().color(pal.bad))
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
                    ui.horizontal(|ui| {
                        let shown = super::wifi::row(app, ui, e);
                        if let Some(a) = shown {
                            wifi_act = Some(a);
                        }
                        if e.serial.starts_with("emulator-") {
                            ui.label(RichText::new("Emulator").small().weak());
                        }
                    });
                    ui.end_row();
                }
            });
    });
    if let Some(k) = toggle
        && !app.multi.checked.remove(&k)
    {
        app.multi.checked.insert(k);
    }
    if several {
        let n = app.multi.checked.len();
        ui.add_space(4.0);
        if n > 0 {
            // (the strip of a pending choice of yours: the actions follow
            // below - install, push files, screenshots, restart)
            crate::ui::kit::chip(
                ui,
                crate::ui::kit::Chip::You,
                &format!("Act on {n} checked phone(s): below"),
            )
            .on_hover_text(
                "Install, push files, take screenshots or restart on all checked phones at once",
            );
        } else {
            ui.label(crate::ui::kit::meta(
                ui,
                "Check two or more phones to act on them at once.",
            ));
        }
    }
    if let Some(k) = choose {
        app.selected = Some(k);
        app.selected_fb = None;
        app.pc_modem_shown = false;
        app.pc_fetch_shown = false;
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
        app.pc_fetch_shown = false;
        app.selected_fb = None;
        app.multi.open = false;
    }
    if ui
        .selectable_label(app.pc_fetch_shown, "Fetch APK (this computer)")
        .on_hover_text(
            "Take an app straight from Google Play and save its APK files here - no phone needed",
        )
        .clicked()
    {
        app.pc_fetch_shown = true;
        app.pc_modem_shown = false;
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
        app.pc_fetch_shown = false;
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
