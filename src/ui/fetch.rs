//! "Fetch APK" - a page of its own ("this computer": no phone needed):
//! the setup (terms, apkeep, the Google account), the packages to fetch,
//! the device profile, the rows of the job with Cancel, and for every
//! failure the next step as a button (src/nextstep.rs).
//!
//! Everything that touches the network, a file, the keyring or a process
//! runs on a worker (src/fetchapk.rs); this file draws and keeps the
//! events. The token typed in is moved into a `Secret` the moment Sign in
//! is pressed, the field is emptied and its editing state dropped; the
//! page never shows it again.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use buddy_adb::Cancel;
use buddy_device::Device;
use egui::RichText;

use crate::apkeep::{ToolState, Unsupported};
use crate::fetchapk::{self, Abi, Failure, PlayEnv, PlayEv, Profile, Request, RowState, Status};
use crate::jobs::{DeviceKey, Jobs};
use crate::nextstep::{self, Msg};
use crate::playacct::{self, Where};
use crate::secret::Secret;

pub const TITLE: &str = "Fetch APK";

/// What the page asks its caller to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageOut {
    /// The Apps tab (its Export APK takes an app that is on a phone).
    GoApps,
}

/// A job as the page shows it.
pub struct Run {
    pub id: u64,
    pub rows: Vec<(String, RowState)>,
    pub log: Vec<String>,
    pub bytes: u64,
    pub cancel: Cancel,
    pub summary: Option<String>,
}

impl Run {
    pub fn running(&self) -> bool {
        self.summary.is_none()
    }
}

struct Install {
    id: u64,
    cancel: Cancel,
    done: u64,
    total: u64,
}

/// What a button of a failure's banner does.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Act {
    AskInstall,
    Focus(&'static str),
    GoApps,
    AcceptSigner(String, String),
    Refetch,
}

pub struct PlayPane {
    /// The environment of the jobs (a test sets one; else made on first use).
    pub env: Option<PlayEnv>,
    pub status: Option<Status>,
    status_asked: bool,
    // setup
    terms_box: bool,
    confirm_install: bool,
    /// "Reset the signer list" was pressed once: the second press does it.
    confirm_reset: bool,
    install: Option<Install>,
    email: String,
    token: String,
    token_gen: u32,
    signin: Option<u64>,
    signin_cancel: Option<Cancel>,
    /// The last thing the setup said: (text, is an error).
    pub note: Option<(String, bool)>,
    // fetch
    input: String,
    dest: String,
    splits: bool,
    apks: bool,
    /// The library question of this fetch, asked app by app: each app
    /// with its own tick. It is gone once the job starts, so the next
    /// fetch asks again.
    confirm: Option<Vec<(String, bool)>>,
    google_terms: bool,
    use_phone: bool,
    abi: Abi,
    locale: String,
    timezone: String,
    /// What the connected phone suggested: (its serial, the profile).
    pub phone: Option<(String, Profile)>,
    probe_asked: Option<String>,
    probe_error: Option<String>,
    /// The selected phone is there but is not read: its connection's
    /// question is open, or the entry only carries the encrypted one.
    pub phone_held: bool,
    pub run: Option<Run>,
    /// Signers the user accepted for the next fetch of a package.
    accepted: BTreeMap<String, String>,
    /// The packages of the last request (for "fetch again").
    last: Vec<String>,
}

impl Default for PlayPane {
    fn default() -> PlayPane {
        PlayPane {
            env: None,
            status: None,
            status_asked: false,
            terms_box: false,
            confirm_install: false,
            confirm_reset: false,
            install: None,
            email: String::new(),
            token: String::new(),
            token_gen: 0,
            signin: None,
            signin_cancel: None,
            note: None,
            input: String::new(),
            dest: String::new(),
            splits: true,
            apks: false,
            confirm: None,
            google_terms: false,
            use_phone: true,
            abi: Abi::Arm64,
            locale: "en_US".into(),
            timezone: "UTC".into(),
            phone: None,
            probe_asked: None,
            probe_error: None,
            phone_held: false,
            run: None,
            accepted: BTreeMap::new(),
            last: Vec::new(),
        }
    }
}

/// The selected phone is not read (its connection waits for an answer, or
/// only carries the encrypted one).
pub const PHONE_HELD: &str = "The selected phone is not read: its connection waits for your answer, or only carries the encrypted one. Next: answer on the phone's own page (or choose its \"encrypted channel\" entry), or choose the profile here.";

/// The packages the field names, or the first line's problem.
pub fn parse_input(text: &str) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for (n, l) in text.lines().enumerate() {
        if l.trim().is_empty() {
            continue;
        }
        let p = playacct::parse_target(l).map_err(|e| format!("Line {}: {e}", n + 1))?;
        if !out.contains(&p) {
            out.push(p);
        }
        if out.len() > 50 {
            return Err("At most 50 apps at once.".into());
        }
    }
    if out.is_empty() {
        return Err("Enter a package name (com.example.app) or a Play Store link.".into());
    }
    Ok(out)
}

/// What this page does for a message's button ([`Msg::steps`]). The signer's
/// button carries the fingerprint and is made where the failure is shown.
fn button_for(act: nextstep::Act) -> Option<Act> {
    use nextstep::Act as N;
    Some(match act {
        N::InstallTool => Act::AskInstall,
        N::SignIn => Act::Focus("signin"),
        N::ReadTerms => Act::Focus("terms"),
        N::ExportFromPhone => Act::GoApps,
        N::FetchAgain => Act::Refetch,
        _ => return None,
    })
}

/// The first button of a message's steps.
fn button_of(m: &Msg) -> Option<nextstep::Act> {
    m.steps().into_iter().find_map(|s| match s {
        nextstep::Step::Do(a) => Some(a),
        nextstep::Step::Say(_) => None,
    })
}

impl PlayPane {
    /// The fields as typed (the tests).
    pub fn set_fields(&mut self, input: &str, dest: &str) {
        self.input = input.to_owned();
        self.dest = dest.to_owned();
    }

    pub fn set_sign_in_fields(&mut self, email: &str, token: &str) {
        self.email = email.to_owned();
        self.token = token.to_owned();
    }

    pub fn set_apks(&mut self, on: bool) {
        self.apks = on;
    }

    /// Whether the library question is open (the tests).
    pub fn asking_library(&self) -> bool {
        self.confirm.is_some()
    }

    pub fn busy(&self) -> bool {
        self.run.as_ref().is_some_and(Run::running)
            || self.install.is_some()
            || self.signin.is_some()
            || self.confirm.is_some()
    }

    /// A job's event.
    pub fn event(&mut self, id: u64, ev: PlayEv) {
        match ev {
            PlayEv::Status(s) => {
                self.status = Some(*s);
            }
            PlayEv::ToolProgress(d, t) => {
                if let Some(i) = self.install.as_mut().filter(|i| i.id == id) {
                    i.done = d;
                    i.total = t;
                }
            }
            PlayEv::ToolInstalled(r) => {
                if self.install.as_ref().is_some_and(|i| i.id == id) {
                    self.install = None;
                    self.note = Some(match r {
                        Ok(()) => (
                            "apkeep is installed and checked against its pin.".into(),
                            false,
                        ),
                        Err(Failure::Cancelled) => ("The download was cancelled.".into(), false),
                        Err(f) => (f.text(), true),
                    });
                }
            }
            PlayEv::SignedIn(r) => {
                if self.signin == Some(id) {
                    self.signin = None;
                    self.signin_cancel = None;
                    self.note = Some(match r {
                        Ok(Where::Keyring(k)) => (
                            format!("Signed in. The token is kept in the system keyring ({k})."),
                            false,
                        ),
                        Ok(Where::Session(why)) => (
                            format!(
                                "Signed in, but there is no usable keyring ({why}): the token is kept in memory until buddy ends."
                            ),
                            false,
                        ),
                        Err(Failure::Cancelled) => ("Sign-in cancelled.".into(), false),
                        Err(f) => (f.text(), true),
                    });
                }
            }
            PlayEv::SignedOut(r) => {
                self.note = Some(match r {
                    Ok(()) => (
                        "Signed out: the token and the address are deleted.".into(),
                        false,
                    ),
                    Err(e) => (
                        format!(
                            "The keyring would not delete the token: {e}. Remove the entry \"axross-android-buddy\" in your keyring manager."
                        ),
                        true,
                    ),
                });
            }
            PlayEv::StateReset(r) => {
                self.note = Some(match r {
                    Ok(to) => (
                        format!(
                            "The damaged file was moved to {to}; every signer is forgotten, so each app asks for its signer again."
                        ),
                        false,
                    ),
                    Err(e) => (format!("The damaged file could not be moved: {e}"), true),
                });
            }
            PlayEv::TermsAccepted(r) => {
                if let Err(e) = r {
                    self.note = Some((format!("The answer could not be saved: {e}"), true));
                }
            }
            // (a reply about a phone that is not the selected one any more says
            // nothing about this one)
            PlayEv::Phone { serial, .. } if self.probe_asked.as_deref() != Some(&serial) => {}
            PlayEv::Phone { serial, result } => match result {
                Ok(p) => {
                    self.probe_error = None;
                    self.phone = Some((serial, p));
                }
                Err(e) => self.probe_error = Some(e),
            },
            ev => {
                let Some(r) = self.run.as_mut().filter(|r| r.id == id) else {
                    return;
                };
                match ev {
                    PlayEv::Rows(names) => {
                        r.rows = names.into_iter().map(|n| (n, RowState::Waiting)).collect();
                    }
                    PlayEv::Row(i, st) => {
                        if let Some(x) = r.rows.get_mut(i) {
                            x.1 = st;
                        }
                    }
                    PlayEv::Log(l) => {
                        if r.log.len() >= 500 {
                            r.log.remove(0);
                        }
                        r.log.push(l);
                    }
                    PlayEv::Progress(b) => r.bytes = b,
                    PlayEv::Done(s) => r.summary = Some(s),
                    _ => {}
                }
            }
        }
    }

    /// Stops what runs (the page's Cancel; the tests).
    pub fn cancel(&self) {
        if let Some(r) = self.run.as_ref().filter(|r| r.running()) {
            r.cancel.cancel();
        }
        if let Some(i) = &self.install {
            i.cancel.cancel();
        }
        if let Some(c) = &self.signin_cancel {
            c.cancel();
        }
    }

    fn profile(&self) -> Profile {
        match (&self.phone, self.use_phone) {
            (Some((_, p)), true) => p.clone(),
            _ => Profile {
                abi: self.abi,
                locale: self.locale.clone(),
                timezone: self.timezone.clone(),
                hint: None,
            },
        }
    }

    fn start_fetch(&mut self, jobs: &Jobs, packages: Vec<String>, confirmed: BTreeSet<String>) {
        let Some(env) = self.env.clone() else { return };
        let id = crate::jobs::worker_id();
        let cancel = Cancel::new();
        self.run = Some(Run {
            id,
            rows: packages
                .iter()
                .map(|p| (p.clone(), RowState::Waiting))
                .collect(),
            log: Vec::new(),
            bytes: 0,
            cancel: cancel.clone(),
            summary: None,
        });
        self.last = packages.clone();
        let mut req = Request::new(packages, PathBuf::from(self.dest.trim()));
        req.profile = self.profile();
        req.splits = self.splits;
        req.apks = self.apks;
        req.library_confirmed = confirmed;
        req.accept_google_terms = self.google_terms;
        req.accept_signers = self.accepted.clone();
        fetchapk::start_fetch(jobs, env, id, req, cancel);
    }

    /// The page. `phone` is a connected, opened phone (its profile is read
    /// once, read-only); `folder` the default destination.
    #[allow(clippy::too_many_arguments)]
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        jobs: &Jobs,
        state_file: &Path,
        phone: Option<(&DeviceKey, &Device)>,
        folder: &Path,
    ) -> Option<PageOut> {
        let pal = crate::theme::palette(ui.ctx());
        if self.env.is_none() {
            self.env = Some(PlayEnv::system(state_file.to_owned()));
        }
        if self.dest.is_empty() {
            self.dest = folder.display().to_string();
        }
        if !self.status_asked {
            self.status_asked = true;
            if let Some(env) = self.env.clone() {
                fetchapk::start_status(jobs, env, crate::jobs::worker_id());
            }
        }
        // (a connected phone: its profile, read once; nothing is tapped)
        if let Some((k, dev)) = phone
            && self.probe_asked.as_deref() != Some(k.serial.as_str())
        {
            self.probe_asked = Some(k.serial.clone());
            // (nothing of the phone before is shown for this one)
            self.phone = None;
            self.probe_error = None;
            fetchapk::start_probe(
                jobs,
                dev.clone(),
                k.serial.clone(),
                crate::jobs::worker_id(),
            );
        }
        if phone.is_none() {
            self.phone = None;
            self.probe_error = None;
            self.probe_asked = None;
        }
        let mut out: Option<PageOut> = None;
        let mut act: Option<Act> = None;
        let mut go = false;
        let mut accept_terms = false;
        let mut sign_in = false;
        let mut sign_out = false;
        let mut reset_state = false;
        let mut start_confirmed: Option<Vec<String>> = None;
        let mut install_yes = false;
        let busy = self.busy();
        let st = self.status.clone();
        egui::ScrollArea::vertical()
            .id_salt("fetch-page")
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new("Takes an app straight from Google Play and saves its APK files on this computer. No phone is needed, nothing is installed or tapped on one. Only free apps, or apps the account already owns.")
                            .color(pal.ink_2),
                    )
                    .wrap(),
                );
                ui.add_space(6.0);
                // ---------------------------------------------------- setup
                let terms_ok = st.as_ref().is_some_and(|s| s.terms);
                let tool_state = st.as_ref().map(|s| s.tool.clone());
                if let Some(s) = &st
                    && let Some(d) = &s.damaged
                {
                    super::error_label(ui, &format!("The signer pins' file is damaged: {d}. Nothing is fetched until it is dealt with. Next: repair the file by hand, or reset it below."));
                    ui.add(egui::Label::new(RichText::new("The file is kept as it is and copied beside it. Repair it by hand, or reset it: every pinned signer is forgotten and each app asks for its signer again.").small().color(pal.muted)).wrap());
                    if self.confirm_reset {
                        // (review 2, L-D: says what is lost, asks once more)
                        ui.add(egui::Label::new(RichText::new("Really reset? Every pinned signer of every app is forgotten: each app asks for its signer again, and a changed signer would no longer be noticed until it is pinned again. The damaged file stays as a copy beside it.").strong().color(pal.warn)).wrap());
                        ui.horizontal(|ui| {
                            if ui.button("Yes, reset the signer list").clicked() {
                                reset_state = true;
                                self.confirm_reset = false;
                            }
                            if ui.button("Cancel").clicked() {
                                self.confirm_reset = false;
                            }
                        });
                    } else if ui.button("Reset the signer list").clicked() {
                        self.confirm_reset = true;
                    }
                }
                // 1. terms
                super::kit::group_frame(ui).show(ui, |ui| {
                    ui.label(RichText::new("1. Terms of use").strong());
                    if terms_ok {
                        ui.label(RichText::new("Accepted for this version of apkeep.").small().color(pal.ok));
                    } else {
                        ui.add(egui::Label::new(RichText::new(playacct::TERMS).color(pal.warn)).wrap());
                        ui.checkbox(&mut self.terms_box, "I understand and use a separate account");
                        if ui
                            .add_enabled(self.terms_box && st.is_some(), egui::Button::new("Accept"))
                            .clicked()
                        {
                            accept_terms = true;
                        }
                    }
                });
                // 2. the tool
                super::kit::group_frame(ui).show(ui, |ui| {
                    ui.label(RichText::new("2. The tool").strong());
                    match &tool_state {
                        None => {
                            ui.label(RichText::new("Looking…").small().color(pal.muted));
                        }
                        Some(ToolState::Ready) => {
                            ui.label(RichText::new("apkeep 1.1.0 (EFF, MIT) is installed; it is checked against its pinned SHA-256 before every run.").small().color(pal.ok));
                        }
                        Some(ToolState::Unsupported(u)) => {
                            let m = Failure::ToolUnsupported(u.clone()).msg();
                            if let Some(i) = super::kit::banner(
                                ui,
                                super::kit::Banner::Warn,
                                &m.with_next(),
                                if *u == Unsupported::NoMacBuild || matches!(u, Unsupported::NoBuild(_)) {
                                    &["Export from phone"]
                                } else {
                                    &[]
                                },
                                false,
                            ) && i == 0
                            {
                                act = Some(Act::GoApps);
                            }
                        }
                        Some(ToolState::NotInstalled) => {
                            ui.label("apkeep, the program that talks to Google Play, is not installed. Buddy does not ship it: it is downloaded from its own GitHub release after you confirm, and checked against a pinned SHA-256.");
                            if let Some(d) = st.as_ref().and_then(|s| s.download.clone()) {
                                if self.confirm_install {
                                    super::kit::group_frame(ui).show(ui, |ui| {
                                        for (k, v) in [
                                            ("Name", format!("{} {}", d.name, d.version)),
                                            ("Licence", d.licence.clone()),
                                            ("Size", format!("{:.1} MB", d.size as f64 / 1e6)),
                                            ("From", d.url.clone()),
                                            ("SHA-256", d.sha256.clone()),
                                        ] {
                                            ui.horizontal_wrapped(|ui| {
                                                ui.label(RichText::new(k).small().color(pal.muted));
                                                ui.label(RichText::new(v).small().monospace());
                                            });
                                        }
                                        ui.horizontal(|ui| {
                                            if ui.add_enabled(!busy, egui::Button::new("Download and install")).clicked() {
                                                install_yes = true;
                                            }
                                            if ui.button("Not now").clicked() {
                                                self.confirm_install = false;
                                            }
                                        });
                                    });
                                } else if ui
                                    .add_enabled(!busy && terms_ok, egui::Button::new("Install tool…"))
                                    .on_hover_text("Shows what is downloaded first; nothing is fetched before you confirm")
                                    .clicked()
                                {
                                    act = Some(Act::AskInstall);
                                }
                            }
                            if !terms_ok {
                                ui.label(RichText::new("Accept the terms (1) first.").small().color(pal.muted));
                            }
                        }
                    }
                    if let Some(i) = &self.install {
                        let f = if i.total > 0 { i.done as f32 / i.total as f32 } else { 0.0 };
                        ui.add(egui::ProgressBar::new(f).text(format!("download {:.0}%", f * 100.0)));
                        if ui.button("Cancel").clicked() {
                            i.cancel.cancel();
                        }
                    }
                });
                // 3. the account
                super::kit::group_frame(ui).show(ui, |ui| {
                    ui.label(RichText::new("3. Google account").strong());
                    match st.as_ref().and_then(|s| s.account.clone()) {
                        Some((who, wh)) => {
                            ui.label(
                                RichText::new(match &wh {
                                    Where::Keyring(k) => format!("Signed in as {who}. The token is in the system keyring ({k})."),
                                    Where::Session(_) => format!("Signed in as {who}. No usable keyring: the token is kept in memory until buddy ends."),
                                })
                                .color(pal.ok),
                            );
                            if ui.add_enabled(!busy, egui::Button::new("Sign out")).clicked() {
                                sign_out = true;
                            }
                        }
                        None => {
                            if let Some(p) = st.as_ref().and_then(|s| s.account_problem.clone()) {
                                super::error_label(ui, &format!("The keyring could not be read: {p}. Next: unlock it, then reopen this page."));
                            }
                            ui.add(egui::Label::new(RichText::new("Log in with an ordinary browser, on a SEPARATE account, at accounts.google.com/EmbeddedSetup. Open the developer tools, tab Network, take the last request to accounts.google.com, tab Cookies, and copy the value of the cookie oauth_token (it starts with oauth2_4/). Paste it here with the account's address. It works once and only for a short time; buddy trades it for the long-lived token and keeps only that, in the system keyring. Your password is never asked for. An AAS token (aas_et/...) you already have can be pasted instead.").small().color(pal.muted)).wrap());
                            let note = st.as_ref().map(|s| s.exposure_note.clone()).unwrap_or_default();
                            if !note.is_empty() {
                                ui.add(egui::Label::new(RichText::new(note).small().color(pal.warn)).wrap());
                            }
                            let l = ui.label("Account address:");
                            ui.add_enabled(
                                !busy,
                                egui::TextEdit::singleline(&mut self.email).desired_width(320.0),
                            )
                            .labelled_by(l.id);
                            let l = ui.label("oauth_token cookie or AAS token:");
                            let id = ui.make_persistent_id(("play-token", self.token_gen));
                            ui.add_enabled(
                                !busy,
                                egui::TextEdit::singleline(&mut self.token)
                                    .id(id)
                                    .password(true)
                                    .desired_width(320.0),
                            )
                            .labelled_by(l.id);
                            let ready = !self.token.trim().is_empty() && !self.email.trim().is_empty();
                            if ui
                                .add_enabled(ready && !busy && terms_ok, egui::Button::new("Sign in"))
                                .clicked()
                            {
                                sign_in = true;
                            }
                            if !terms_ok {
                                ui.label(RichText::new("Accept the terms (1) first.").small().color(pal.muted));
                            }
                            if self.signin.is_some() {
                                ui.label(RichText::new("Signing in…").small().color(pal.muted));
                                if ui.button("Cancel").clicked()
                                    && let Some(c) = &self.signin_cancel
                                {
                                    c.cancel();
                                }
                            }
                        }
                    }
                });
                if let Some((t, bad)) = &self.note {
                    ui.add(egui::Label::new(RichText::new(t).color(if *bad { pal.bad } else { pal.ok })).wrap());
                }
                ui.add_space(6.0);
                // ---------------------------------------------- the fetch
                let l = ui.label("Package names or Play links (one per line):");
                ui.add_enabled(
                    !busy,
                    egui::TextEdit::multiline(&mut self.input)
                        .hint_text("com.example.app\nhttps://play.google.com/store/apps/details?id=com.example.other")
                        .desired_rows(2)
                        .desired_width(f32::INFINITY),
                )
                .labelled_by(l.id);
                let parsed = parse_input(&self.input);
                match (&parsed, self.input.trim().is_empty()) {
                    (Err(e), false) => super::error_label(ui, &format!("{e} Next: fix the list above - one package name or Play link per line.")),
                    (Ok(p), _) => {
                        ui.label(
                            RichText::new(if p.len() == 1 {
                                format!("Will fetch {}", p[0])
                            } else {
                                format!("Will fetch {} apps, one after another", p.len())
                            })
                            .small()
                            .color(pal.ok),
                        );
                    }
                    _ => {}
                }
                ui.horizontal(|ui| {
                    let l = ui.label("Save to folder:");
                    ui.add_enabled(!busy, egui::TextEdit::singleline(&mut self.dest).desired_width(360.0))
                        .labelled_by(l.id);
                });
                let dest_ok = !self.dest.trim().is_empty() && Path::new(self.dest.trim()).is_absolute();
                if !dest_ok && !self.dest.trim().is_empty() {
                    super::error_label(ui, "The folder must be a full path. Next: type one that starts at the root (/home/you/apks, or C:\\apks on Windows).");
                }
                // the device profile
                egui::CollapsingHeader::new("Device profile")
                    .default_open(false)
                    .show(ui, |ui| {
                        if let Some((_, p)) = &self.phone {
                            let h = p.hint.clone().unwrap_or_default();
                            ui.checkbox(
                                &mut self.use_phone,
                                format!(
                                    "Use the connected phone's profile: {}, Android SDK {}, {} dpi, {}",
                                    p.abi.label(),
                                    h.sdk.map_or("?".into(), |n| n.to_string()),
                                    h.density.map_or("?".into(), |n| n.to_string()),
                                    p.locale
                                ),
                            );
                            ui.label(RichText::new("Read from the phone (read only). Google Play gets one of apkeep's preset profiles: the ABI, locale and time zone are applied; the SDK level and density are only recorded in info.json.").small().color(pal.muted));
                        } else if let Some(e) = &self.probe_error {
                            ui.add(egui::Label::new(RichText::new(Msg::ProfileNotRead(e.clone()).with_next()).small().color(pal.warn)).wrap());
                        } else if self.phone_held {
                            ui.add(egui::Label::new(RichText::new(PHONE_HELD).small().color(pal.muted)).wrap());
                        } else {
                            ui.label(RichText::new("No phone connected: choose the profile here (a phone, when connected, suggests it).").small().color(pal.muted));
                        }
                        let from_phone = self.phone.is_some() && self.use_phone;
                        ui.add_enabled_ui(!from_phone && !busy, |ui| {
                            ui.horizontal(|ui| {
                                ui.label("ABI:");
                                ui.selectable_value(&mut self.abi, Abi::Arm64, "arm64-v8a");
                                ui.selectable_value(&mut self.abi, Abi::X86_64, "x86_64");
                            });
                            ui.horizontal(|ui| {
                                ui.label("Locale:");
                                ui.add(egui::TextEdit::singleline(&mut self.locale).desired_width(80.0));
                                ui.label("Time zone:");
                                ui.add(egui::TextEdit::singleline(&mut self.timezone).desired_width(160.0));
                            });
                        });
                        ui.add_enabled(!busy, egui::Checkbox::new(&mut self.splits, "Also the split APKs Google Play lists for the profile"));
                        ui.add_enabled(!busy, egui::Checkbox::new(&mut self.apks, "Also one .apks file: base.apk and the splits in a plain ZIP (for installers that take a split set; not a bundletool set)"));
                        ui.add_enabled(!busy, egui::Checkbox::new(&mut self.google_terms, "Accept Google's Terms of Service for the account (apkeep --accept-tos), if Google asks"));
                    });
                ui.horizontal(|ui| {
                    let ready_setup = terms_ok && matches!(tool_state, Some(ToolState::Ready)) && st.as_ref().is_some_and(|s| s.account.is_some());
                    let ready = parsed.is_ok() && dest_ok && !busy && ready_setup;
                    let b = ui.add_enabled(ready, egui::Button::new("Fetch"));
                    if b.clicked() {
                        go = true;
                    }
                    if !ready_setup && st.is_some() {
                        ui.label(RichText::new("Finish the setup above first (terms, tool, account).").small().color(pal.muted));
                    }
                    if self.run.as_ref().is_some_and(Run::running) {
                        let stopping = self.run.as_ref().is_some_and(|r| r.cancel.is_cancelled());
                        if ui.add_enabled(!stopping, egui::Button::new("Cancel")).on_hover_text("Stops the download and deletes what it wrote so far").clicked() {
                            self.cancel();
                        }
                    }
                });
                // ---------------------------- the library question, per app
                if let Some(apps) = &mut self.confirm {
                    super::kit::group_frame(ui).show(ui, |ui| {
                        ui.label(RichText::new("Add these apps to the account's Google Play library?").strong());
                        ui.add(egui::Label::new(RichText::new("A free app taken from Google Play is added to the Google Play library of the signed-in account (it shows in that account's list of apps). Tick each app you mean; an app that stays unticked is not fetched. Nothing is bought.").color(pal.ink_2)).wrap());
                        for (name, on) in apps.iter_mut() {
                            ui.checkbox(on, format!("Add {name} to the library and fetch it"));
                        }
                        ui.horizontal(|ui| {
                            let any = apps.iter().any(|(_, on)| *on);
                            if ui.add_enabled(any, egui::Button::new("Fetch the ticked apps")).clicked() {
                                start_confirmed = Some(apps.iter().filter(|(_, on)| *on).map(|(n, _)| n.clone()).collect());
                            }
                            if ui.button("Do not fetch").clicked() {
                                start_confirmed = Some(Vec::new());
                            }
                        });
                    });
                }
                // ------------------------------------------------ results
                if let Some(r) = &self.run {
                    ui.separator();
                    for (name, row) in &r.rows {
                        match row {
                            RowState::Waiting => {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(RichText::new(name).color(pal.ink));
                                    ui.label(RichText::new("waiting").small().color(pal.muted));
                                });
                            }
                            RowState::Running(w) => {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(RichText::new(name).color(pal.ink));
                                    ui.label(RichText::new(format!("{w}… {:.1} MB", r.bytes as f64 / 1e6)).small().color(pal.ink_2));
                                });
                            }
                            RowState::Done { dir, note } => {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(RichText::new(name).color(pal.ink));
                                    ui.label(RichText::new(format!("saved to {} {note}", dir.display())).small().color(pal.ok));
                                });
                            }
                            RowState::Cancelled => {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(RichText::new(name).color(pal.ink));
                                    ui.label(RichText::new("cancelled").small().color(pal.muted));
                                });
                            }
                            RowState::Failed(f) => {
                                ui.label(RichText::new(name).color(pal.ink));
                                let m = f.msg();
                                let (label, a) = match (button_of(&m), f) {
                                    (Some(n @ nextstep::Act::AcceptSigner), Failure::SignerUnknown { fingerprint })
                                    | (Some(n @ nextstep::Act::AcceptSigner), Failure::SignerChanged { new: fingerprint, .. }) => (
                                        Some(n.label()),
                                        Some(Act::AcceptSigner(name.clone(), fingerprint.clone())),
                                    ),
                                    (n, _) => match n.and_then(|n| Some((n.label(), button_for(n)?))) {
                                        Some((l, a)) => (Some(l), Some(a)),
                                        None => (None, None),
                                    },
                                };
                                let labels: Vec<&str> = label.into_iter().collect();
                                if let Some(0) = super::kit::banner(ui, super::kit::Banner::Bad, &m.with_next(), &labels, false) {
                                    act = a;
                                }
                            }
                        }
                    }
                    if r.running() {
                        ui.add(egui::ProgressBar::new(0.0).animate(true).text(format!("{:.1} MB written", r.bytes as f64 / 1e6)));
                    }
                    if let Some(s) = &r.summary {
                        ui.add(egui::Label::new(RichText::new(s).color(pal.ink)).wrap());
                    }
                    ui.label(RichText::new("Job log").small().color(pal.muted));
                    egui::ScrollArea::vertical()
                        .id_salt("fetch-log")
                        .max_height(160.0)
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            for l in &r.log {
                                ui.add(egui::Label::new(RichText::new(l).small().monospace().color(pal.ink_2)).wrap());
                            }
                        });
                }
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("An app that is already installed on a phone: Apps tab, Export APK (a plain copy of its APKs, no install, no tap).").small().color(pal.muted));
                    if ui.small_button("Go to the Apps tab").clicked() {
                        out = Some(PageOut::GoApps);
                    }
                });
            });
        // -------------------------------------------------------- actions
        let env = self.env.clone();
        if accept_terms && let Some(env) = env.clone() {
            fetchapk::start_accept_terms(jobs, env, crate::jobs::worker_id());
        }
        if install_yes && let Some(env) = env.clone() {
            let id = crate::jobs::worker_id();
            let cancel = Cancel::new();
            self.install = Some(Install {
                id,
                cancel: cancel.clone(),
                done: 0,
                total: 0,
            });
            self.confirm_install = false;
            self.note = None;
            fetchapk::start_install(jobs, env, id, cancel);
        }
        if sign_in && let Some(env) = env.clone() {
            let id = crate::jobs::worker_id();
            let cancel = Cancel::new();
            // (the token leaves the field at once: moved, not copied)
            let token = Secret::new(std::mem::take(&mut self.token));
            let email = self.email.trim().to_owned();
            let old = ui.make_persistent_id(("play-token", self.token_gen));
            ui.ctx().data_mut(|d| {
                d.remove::<egui::text_edit::TextEditState>(old);
            });
            self.token_gen += 1;
            self.signin = Some(id);
            self.signin_cancel = Some(cancel.clone());
            self.note = None;
            fetchapk::start_sign_in(jobs, env, id, email, token, cancel);
        }
        if sign_out && let Some(env) = env {
            self.email.clear();
            fetchapk::start_sign_out(jobs, env, crate::jobs::worker_id());
        }
        if reset_state && let Some(env) = self.env.clone() {
            fetchapk::start_reset_state(jobs, env, crate::jobs::worker_id());
        }
        match start_confirmed {
            Some(p) if p.is_empty() => self.confirm = None,
            Some(p) => {
                self.confirm = None;
                let set: BTreeSet<String> = p.iter().cloned().collect();
                self.start_fetch(jobs, p, set);
            }
            None => {}
        }
        match act {
            Some(Act::AskInstall) => self.confirm_install = true,
            Some(Act::Focus(_)) => {}
            Some(Act::GoApps) => out = Some(PageOut::GoApps),
            Some(Act::AcceptSigner(pkg, fp)) => {
                // (the app was handed out already, in the fetch the user
                // confirmed: it is in the library)
                self.accepted.insert(pkg.clone(), fp);
                let set = BTreeSet::from([pkg.clone()]);
                self.start_fetch(jobs, vec![pkg], set);
            }
            Some(Act::Refetch) => {
                // (asked again, app by app)
                let p = self.last.clone();
                if !p.is_empty() {
                    self.confirm = Some(p.into_iter().map(|n| (n, false)).collect());
                }
            }
            None => {}
        }
        if go && let Ok(p) = parse_input(&self.input) {
            self.confirm = Some(p.into_iter().map(|n| (n, false)).collect());
        }
        out
    }
}

/// The tool's own words for the Settings page and tests.
pub fn tool_line(s: &ToolState) -> String {
    match s {
        ToolState::Ready => "installed".into(),
        ToolState::NotInstalled => "not installed".into(),
        ToolState::Unsupported(u) => u.to_string(),
    }
}
