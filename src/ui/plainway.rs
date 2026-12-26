//! The older way (`adb tcpip`, not encrypted) as a last resort (review
//! net-2 Part B): the card above its button. TLS first - the card says what
//! to do instead until TLS is proven impossible ([`crate::tlsplan`]); then
//! the honest warning and the phone's own opt-in.

use egui::{RichText, Ui};

use super::App;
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
    // the phone's Android: read once, on a worker
    if !app.wifi.sdk_of.contains_key(&key.serial) {
        app.wifi.sdk_of.insert(key.serial.clone(), None);
        crate::wifi::read_sdk(&app.jobs, app.adb.clone(), key.clone());
    }
    let sdk = app.wifi.sdk_of.get(&key.serial).copied().flatten();
    let plan = tlsplan::plan(sdk, link, app.wifi.tls_absent.contains(&link));
    match &plan {
        Plan::TlsRequired { next } => {
            ui.add(
                egui::Label::new(
                    RichText::new(format!(
                        "Not offered: encrypted Wireless debugging comes first. {next}"
                    ))
                    .color(pal.warn),
                )
                .wrap(),
            );
            if matches!(link, LinkKind::BluetoothNet | LinkKind::Hotspot)
                && ui.button("Check Wireless debugging here").clicked()
            {
                super::doctor::open_for(app, None);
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
