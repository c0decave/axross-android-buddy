//! The older way (`adb tcpip`, not encrypted) as a last resort (review
//! net-2 Part B): the card above its button. TLS first - the card says what
//! to do instead until TLS is proven impossible ([`crate::tlsplan`]); then
//! the honest warning and the phone's own opt-in.

use egui::{RichText, Ui};

use super::App;
use super::wifi::SdkRead;
use crate::jobs::DeviceKey;
use crate::netlink::detect::LinkKind;
use crate::tlsplan::{self, Plan};

/// Draws the card for the phone chosen on USB and the link; true when the
/// switch may be made (TLS proven impossible, and the opt-in ticked).
pub fn card(app: &mut App, ui: &mut Ui, link: LinkKind) -> bool {
    let pal = crate::theme::palette(ui.ctx());
    let Some(key): Option<DeviceKey> = app.wifi.tcpip_phone.clone() else {
        return false;
    };
    // the phone's Android: read on a worker (twice before it is "unknown")
    if !app.wifi.sdk_of.contains_key(&key.serial) {
        app.wifi.sdk_of.insert(key.serial.clone(), SdkRead::Reading);
        crate::wifi::read_sdk(&app.jobs, app.adb.clone(), key.clone());
    }
    let read = app
        .wifi
        .sdk_of
        .get(&key.serial)
        .copied()
        .unwrap_or(SdkRead::Reading);
    // (the TLS-first text is drawn only once the version is known: a phone
    // being read, or one that could not be, is not "as new as it can be" -
    // review net-3 N4)
    match read {
        SdkRead::Reading => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Reading the phone's Android version…");
            });
            return false;
        }
        SdkRead::Failed => {
            ui.add(
                egui::Label::new(
                    RichText::new(
                        "Could not read this phone's Android version. Android 11 and newer have Wireless debugging (designed to be encrypted; buddy cannot confirm it), which is the way; Android 10 and older have only the older way. Next: check that USB debugging is allowed on the phone's screen and try again - or, if you know it is Android 10 or older (Settings → About phone), say so.",
                    )
                    .color(pal.warn),
                )
                .wrap(),
            );
            ui.horizontal_wrapped(|ui| {
                if ui.button("Try reading again").clicked() {
                    app.wifi.sdk_of.remove(&key.serial);
                }
                if ui.button("This phone is Android 10 or older").clicked() {
                    app.wifi
                        .sdk_of
                        .insert(key.serial.clone(), SdkRead::Claimed(29));
                }
            });
            return false;
        }
        SdkRead::Known(_) | SdkRead::Claimed(_) => {}
    }
    let sdk = read.sdk();
    if let SdkRead::Claimed(_) = read {
        ui.label(
            RichText::new("Android 10 or older, as you said (not read from the phone).").weak(),
        );
    }
    let plan = tlsplan::plan(sdk, link, app.wifi.tls_absent_for(&key.serial, link));
    match &plan {
        Plan::TlsRequired { next } => {
            ui.add(
                egui::Label::new(
                    RichText::new(format!(
                        "Not offered: Wireless debugging (designed to be encrypted; buddy cannot confirm it) comes first. {next}"
                    ))
                    .color(pal.warn),
                )
                .wrap(),
            );
            if matches!(link, LinkKind::BluetoothNet | LinkKind::Hotspot)
                && ui.button("Check Wireless debugging here").clicked()
            {
                super::doctor::open_for_subject(app, None, Some(key.serial.clone()));
            }
            false
        }
        Plan::PlainAllowed { why } => {
            ui.add(egui::Label::new(RichText::new(tlsplan::warning(why)).color(pal.bad)).wrap());
            let mut on = app.wifi.plain_optin.contains(&key.serial);
            if ui
                .checkbox(
                    &mut on,
                    "I understand that this phone's ADB will not be encrypted",
                )
                .changed()
            {
                if on {
                    app.wifi.plain_optin.insert(key.serial.clone());
                } else {
                    app.wifi.plain_optin.remove(&key.serial);
                }
            }
            on
        }
    }
}
