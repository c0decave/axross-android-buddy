//! The connection doctor's view (review net-2 Part C4): per phone, the
//! link, TLS's state, why not, and the next step as a button or exact
//! words. Reads on a worker ([`crate::doctor::collect`]); "Watch for it"
//! reads again with growing pauses until the phone can be connected.

use std::time::{Duration, Instant};

use egui::{RichText, Ui};

use super::App;
use super::wifi as wifi_ui;
use crate::doctor::{self, Action, Cause, Diagnosis, Facts, Input, Step};

/// Pauses between the readings of a watch: 2 s, doubling to 30 s.
pub fn watch_pause(tries: u32) -> Duration {
    Duration::from_secs((2u64 << tries.min(4)).min(30))
}

#[derive(Default)]
pub struct State {
    /// The known phone asked about (its id), or None: the typed address.
    pub phone: Option<String>,
    /// The address typed for a phone that is not remembered.
    pub addr: String,
    /// The phone's own serial this reading is about where it is not a
    /// remembered one (the USB phone of the older-way tab): what a finding
    /// "no TLS here" is stored for (review net-3 N3).
    pub subject: Option<String>,
    seq: u64,
    pub busy: Option<(u64, Instant)>,
    pub facts: Option<Facts>,
    pub diagnosis: Option<Diagnosis>,
    pub watching: bool,
    tries: u32,
    next: Option<Instant>,
    pub note: Option<String>,
    /// The server is being restarted.
    pub restarting: bool,
    /// Asked to read once as soon as the tab is shown.
    pub want_read: bool,
    /// Why the last restart of the server failed, with its steps.
    pub restart_failed: Option<crate::nextstep::Msg>,
}

impl State {
    /// For the tests: a reading handed in as if the worker had made it.
    #[doc(hidden)]
    pub fn set_facts(&mut self, f: Facts) {
        self.diagnosis = Some(doctor::diagnose(&f));
        self.facts = Some(f);
        self.busy = None;
    }

    /// The seconds until the next watch reading, for the line under the
    /// buttons.
    pub fn next_in(&self, now: Instant) -> Option<u64> {
        self.next
            .filter(|_| self.watching)
            .map(|n| n.saturating_duration_since(now).as_secs() + 1)
    }
}

/// Opens the doctor on a phone (a known phone's id, or None: the typed one).
pub fn open_for(app: &mut App, phone: Option<String>) {
    open_for_subject(app, phone, None);
}

/// [`open_for`] about the phone with this own serial (its findings are
/// stored for it).
pub fn open_for_subject(app: &mut App, phone: Option<String>, subject: Option<String>) {
    app.wifi.doctor.phone = phone;
    app.wifi.doctor.subject = subject;
    app.wifi.doctor.facts = None;
    app.wifi.doctor.diagnosis = None;
    app.wifi.doctor.want_read = true;
    app.wifi.tab = wifi_ui::WifiTab::Doctor;
    if !app.wifi.open {
        wifi_ui::open(app);
    }
}

/// The phone's own serial the reading is about: the remembered phone's, or
/// the one the older-way tab named.
fn subject_of(app: &App) -> Option<String> {
    known(app)
        .map(|k| k.serial)
        .or_else(|| app.wifi.doctor.subject.clone())
}

fn known(app: &App) -> Option<crate::wifi::KnownPhone> {
    let id = app.wifi.doctor.phone.as_ref()?;
    app.settings
        .wifi_phones
        .iter()
        .find(|k| &k.id() == id)
        .cloned()
}

fn input(app: &App) -> Input {
    let k = known(app);
    let st = &app.wifi.doctor;
    let typed = (!st.addr.trim().is_empty()).then(|| st.addr.trim().to_owned());
    let connected_tls = k.as_ref().is_some_and(|k| {
        app.devices.iter().any(|e| {
            e.state.usable()
                && app.wifi.origin.get(&e.serial).is_some_and(|o| {
                    o.reached.tls
                        && !o.tcpip
                        && (o.reached.hw_serial.as_deref() == Some(k.serial.as_str())
                            || (k.guid.is_some() && o.reached.guid == k.guid))
                })
        })
    });
    Input {
        serial: subject_of(app),
        guid: k.as_ref().and_then(|k| k.guid.clone()),
        addr: k.as_ref().and_then(|k| k.last_addr.clone()).or(typed),
        sdk: k.as_ref().and_then(|k| k.sdk),
        link_hint: None,
        connect_error: app
            .wifi
            .status
            .as_ref()
            .filter(|(_, e)| *e)
            .map(|(t, _)| t.clone()),
        connected_tls,
        tls_absent_here: false,
        adb_path: app.adb_start.get().path.map(|p| p.display().to_string()),
    }
}

/// Reads now (once at a time).
pub fn read_now(app: &mut App) {
    if app.wifi.doctor.busy.is_some() {
        return;
    }
    app.wifi.doctor.seq += 1;
    let seq = app.wifi.doctor.seq;
    app.wifi.doctor.busy = Some((seq, Instant::now()));
    let inp = input(app);
    crate::wifi::doctor(
        &app.jobs,
        app.adb.clone(),
        seq,
        inp,
        app.wifi.jobs_cancel().clone(),
    );
}

/// A reading came in.
pub fn event(app: &mut App, seq: u64, mut facts: Facts) {
    let st = &mut app.wifi.doctor;
    if st.busy.is_none_or(|b| b.0 != seq) {
        return;
    }
    st.busy = None;
    // (what a reading shows of TLS being absent is stored per phone and per
    // link, with its time - and only when it was a finding, never an
    // absence of reading: review net-3 N3. A listener found clears it.)
    let subject = subject_of(app);
    if let Some(phone) = subject
        && facts.server_error.is_none()
    {
        match &facts.tls_check {
            doctor::TlsCheck::Found => {
                app.wifi.tls_absent.remove(&(phone, facts.link));
            }
            doctor::TlsCheck::Absent(how) => {
                app.wifi
                    .tls_absent
                    .insert((phone, facts.link), (Instant::now(), how.clone()));
            }
            doctor::TlsCheck::NotChecked(_) => {}
        }
    }
    facts.tls_absent_here =
        subject_of(app).is_some_and(|p| app.wifi.tls_absent_for(&p, facts.link));
    let d = doctor::diagnose(&facts);
    let st = &mut app.wifi.doctor;
    // (a watch ends when there is something to connect, or nothing to fix;
    // a server that is down or a timeout is retried by itself, with growing
    // pauses - the diagnosis stays on screen all the time)
    match d.cause {
        Cause::Ready | Cause::Working | Cause::PortChanged if st.watching => {
            st.watching = false;
            st.note = Some("Wireless debugging is on now: connect below.".into());
        }
        Cause::ServerDown | Cause::TimedOut => st.watching = true,
        _ => {}
    }
    if st.watching {
        st.next = Some(Instant::now() + watch_pause(st.tries));
        st.tries += 1;
    } else {
        st.tries = 0;
        st.next = None;
    }
    st.facts = Some(facts);
    st.diagnosis = Some(d);
}

/// Each frame: the first reading when the tab is shown, the watch.
pub fn logic(app: &mut App) {
    if !app.wifi.open || app.wifi.tab != wifi_ui::WifiTab::Doctor {
        return;
    }
    let now = Instant::now();
    let st = &app.wifi.doctor;
    let due = st.next.is_some_and(|n| now >= n) && st.watching;
    if (st.want_read || due || (st.facts.is_none() && st.busy.is_none() && st.seq == 0))
        && st.busy.is_none()
    {
        app.wifi.doctor.want_read = false;
        read_now(app);
    }
}

/// A button of the diagnosis pressed (the tab, and the tests).
pub fn run_action(app: &mut App, a: &Action) {
    match a {
        Action::Connect(addr) => {
            if let Some(k) = known(app) {
                wifi_ui::connect_known_at(app, &k, Some(addr.to_string()));
            } else {
                app.wifi.connect_addr = addr.to_string();
                wifi_ui::connect_typed(app);
            }
        }
        Action::Pair => app.wifi.tab = wifi_ui::WifiTab::Code,
        Action::Recheck => app.wifi.doctor.want_read = true,
        Action::Watch => {
            let st = &mut app.wifi.doctor;
            st.watching = true;
            st.tries = 0;
            st.next = Some(Instant::now());
        }
        Action::RestartServer => restart(app, None),
        Action::Mdns(b) => restart(app, Some(*b)),
        Action::EnterAddress => app.wifi.tab = wifi_ui::WifiTab::Known,
        Action::OwnNetwork => app.wifi.tab = wifi_ui::WifiTab::NoWifi,
        Action::OlderWay => app.wifi.tab = wifi_ui::WifiTab::Tcpip,
    }
}

fn restart(app: &mut App, backend: Option<doctor::MdnsBackend>) {
    if app.wifi.doctor.restarting {
        return;
    }
    app.wifi.doctor.restarting = true;
    app.wifi.doctor.note = Some("Restarting the adb server…".into());
    crate::wifi::restart_server(&app.jobs, app.adb.clone(), app.adb_start.clone(), backend);
}

/// The server restarted (or why not).
pub fn restarted(app: &mut App, result: Result<String, crate::nextstep::Msg>) {
    let st = &mut app.wifi.doctor;
    st.restarting = false;
    st.restart_failed = None;
    st.note = Some(match result {
        Ok(t) => format!("{t}. Reading again."),
        Err(m) => {
            // (the words and the instruction, in one note: no bare failure)
            let says: Vec<String> = m
                .steps()
                .into_iter()
                .filter_map(|s| match s {
                    crate::nextstep::Step::Say(t) => Some(t),
                    crate::nextstep::Step::Do(_) => None,
                })
                .collect();
            let t = format!(
                "The adb server did not start again: {} Next: {}",
                m.text(),
                says.join(" ")
            );
            st.restart_failed = Some(m);
            t
        }
    });
    st.want_read = true;
}

/// One diagnosis drawn: what is the matter, why, and each step. Returns the
/// action of the button pressed, if one was.
pub fn draw(ui: &mut Ui, d: &Diagnosis, pal: &crate::theme::Palette) -> Option<Action> {
    let mut out = None;
    ui.label(format!("Link: {}", d.link.label()));
    let colour = match d.tls {
        doctor::TlsState::Working | doctor::TlsState::Ready => pal.ok,
        doctor::TlsState::Impossible => pal.warn,
        doctor::TlsState::Failing => pal.bad,
    };
    ui.label(
        RichText::new(format!(
            "Wireless debugging (adb connection): {}",
            d.tls.word()
        ))
        .strong()
        .color(colour),
    );
    ui.add_space(4.0);
    ui.label(RichText::new(d.headline.as_str()).strong());
    ui.add(egui::Label::new(format!("Why: {}", d.why)).wrap());
    ui.add_space(4.0);
    ui.label(RichText::new("Next:").strong());
    for s in &d.steps {
        match s {
            Step::Do {
                label,
                hint,
                action,
            } => {
                if ui
                    .button(label.as_str())
                    .on_hover_text(hint.as_str())
                    .clicked()
                {
                    out = Some(action.clone());
                }
            }
            Step::Say(t) => {
                ui.add(egui::Label::new(t.as_str()).wrap());
            }
        }
    }
    out
}

/// The tab.
pub fn section(app: &mut App, ui: &mut Ui) {
    let pal = crate::theme::palette(ui.ctx());
    ui.label(
        "Which link this phone is on, whether Wireless debugging (designed to be encrypted; buddy cannot confirm it) works, why not, and what to do next.",
    );
    // the phone: a remembered one, or an address
    let phones: Vec<(String, String)> = app
        .settings
        .wifi_phones
        .iter()
        .map(|k| {
            (
                k.id(),
                if k.model.is_empty() {
                    k.serial.clone()
                } else {
                    format!("{} · {}", k.model.replace('_', " "), k.serial)
                },
            )
        })
        .collect();
    let current = phones
        .iter()
        .find(|(id, _)| Some(id) == app.wifi.doctor.phone.as_ref())
        .map_or("An address I type".to_owned(), |(_, n)| n.clone());
    let mut changed = false;
    egui::ComboBox::from_label("Phone")
        .selected_text(current)
        .show_ui(ui, |ui| {
            if ui
                .selectable_label(app.wifi.doctor.phone.is_none(), "An address I type")
                .clicked()
            {
                app.wifi.doctor.phone = None;
                changed = true;
            }
            for (id, name) in &phones {
                if ui
                    .selectable_label(app.wifi.doctor.phone.as_ref() == Some(id), name)
                    .clicked()
                {
                    app.wifi.doctor.phone = Some(id.clone());
                    changed = true;
                }
            }
        });
    if app.wifi.doctor.phone.is_none() {
        ui.horizontal(|ui| {
            ui.label("Address (ip:port, optional)");
            ui.add(
                egui::TextEdit::singleline(&mut app.wifi.doctor.addr)
                    .hint_text("192.168.1.50:37123")
                    .desired_width(180.0),
            );
        });
    }
    if changed {
        app.wifi.doctor.facts = None;
        app.wifi.doctor.diagnosis = None;
        app.wifi.doctor.want_read = true;
    }
    ui.horizontal(|ui| {
        if ui
            .add_enabled(
                app.wifi.doctor.busy.is_none(),
                egui::Button::new("Check again"),
            )
            .clicked()
        {
            app.wifi.doctor.want_read = true;
        }
        if app.wifi.doctor.busy.is_some() {
            ui.spinner();
            ui.label("Looking…");
        }
        if app.wifi.doctor.watching {
            if ui.button("Stop watching").clicked() {
                app.wifi.doctor.watching = false;
                app.wifi.doctor.next = None;
            }
            if let Some(s) = app.wifi.doctor.next_in(Instant::now()) {
                ui.label(
                    RichText::new(format!(
                        "Looking again in {s} s (try {})",
                        app.wifi.doctor.tries
                    ))
                    .weak(),
                );
            }
        }
    });
    if let Some(n) = &app.wifi.doctor.note {
        ui.label(n.as_str());
    }
    if let Some(m) = app.wifi.doctor.restart_failed.clone()
        && let Some(a) = wifi_ui::draw_steps(ui, &m, &[crate::nextstep::Act::Recheck])
    {
        wifi_ui::run_act(app, a);
    }
    ui.separator();
    let Some(d) = app.wifi.doctor.diagnosis.clone() else {
        ui.label(RichText::new("Reading the link…").weak());
        return;
    };
    if let Some(a) = draw(ui, &d, &pal) {
        run_action(app, &a);
    }
    if let Some(sdk) = app.wifi.doctor.facts.as_ref().and_then(|f| f.sdk) {
        ui.add_space(4.0);
        ui.label(RichText::new(format!("The phone's Android: API {sdk}")).weak());
    }
}
