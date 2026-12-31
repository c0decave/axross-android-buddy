//! The window. Everything here runs on the GUI thread and only draws, reads
//! state and starts work through `crate::ops` (SPEC section 9): no socket,
//! no file, no process, no blocking wait - `scripts/check_gui_thread.py`
//! checks this folder for them in CI, and buddy-adb's guard panics in debug
//! builds if a frame reaches a blocking call.

pub mod appearance;
pub mod apps;
pub mod backup;
pub mod bootroot;
pub mod certs;
pub mod clipboard;
pub mod companion;
pub mod companion_tab;
pub mod companion_update;
pub mod devices;
pub mod doctor;
pub mod editor;
pub mod fastboot;
pub mod fetch;
pub mod filelist;
pub mod files;
pub mod health;
pub mod icons;
pub mod info;
pub mod keys_lock;
pub mod kit;
pub mod logcat;
pub mod messages;
pub mod modem;
pub mod multi;
pub mod nav;
pub mod netlink;
pub mod network;
pub mod phones;
pub mod plainway;
pub mod quickfind;
pub mod relay;
pub mod screen;
pub mod shell;
pub mod tools;
pub mod unlock;
pub mod update;
pub mod views;
pub mod wifi;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use buddy_adb::{Adb, Cancel, DeviceEntry, DeviceState, RebootTarget};
use buddy_device::Device;
use buddy_device::identity::Identity;
use crossbeam_channel::Receiver;
use egui::{RichText, Ui};

use crate::jobs::{DeviceKey, Event, Jobs, Pane};
use crate::{hub, ops};

/// The Logcat ring's size (for the tests).
pub fn logcat_ring() -> usize {
    logcat::RING
}

/// How long the GUI handles events in one frame; the rest waits.
pub const EVENT_BUDGET: Duration = Duration::from_millis(4);
/// A spinner shows only after this long (no flicker on fast answers).
pub const SPINNER_DELAY: Duration = Duration::from_millis(300);

/// Whether a session's phone is the one of another (hardware serial,
/// build, android_id); None: not known (an identity not read).
fn same_phone(old: &Session, new: &Session) -> Option<bool> {
    match (&old.identity, &new.identity, &old.device, &new.device) {
        (Some(a), Some(b), Some(da), Some(db)) => Some(
            a.serialno == b.serialno
                && a.fingerprint == b.fingerprint
                && da.android_id == db.android_id,
        ),
        (Some(a), Some(b), _, _) => {
            Some(a.serialno == b.serialno && a.fingerprint == b.fingerprint)
        }
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Screen,
    Messages,
    Companion,
    Files,
    Network,
    Modem,
    Certs,
    Apps,
    Logcat,
    Shell,
    Health,
    Info,
    Tools,
    Boot,
    Backup,
    Clipboard,
}

impl Tab {
    pub const ALL: [Tab; 16] = [
        Tab::Screen,
        Tab::Messages,
        Tab::Companion,
        Tab::Files,
        Tab::Network,
        Tab::Modem,
        Tab::Certs,
        Tab::Apps,
        Tab::Logcat,
        Tab::Shell,
        Tab::Health,
        Tab::Info,
        Tab::Tools,
        Tab::Clipboard,
        Tab::Boot,
        Tab::Backup,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Tab::Screen => "Screen",
            Tab::Messages => "Messages",
            Tab::Companion => "Companion",
            Tab::Network => "Network",
            Tab::Modem => "Modem/AT",
            Tab::Certs => "Certificates",
            Tab::Files => "Files",
            Tab::Apps => "Apps",
            Tab::Logcat => "Logcat",
            Tab::Shell => "Shell",
            Tab::Health => "Health",
            Tab::Info => "Device info",
            Tab::Tools => "Quick tools",
            Tab::Clipboard => "Clipboard",
            Tab::Boot => "Boot and root",
            Tab::Backup => "Backup",
        }
    }
}

/// One phone's window state. Kept while the phone is listed (and shown as
/// gone after), so switching between phones keeps each one's panes.
pub struct Session {
    pub key: DeviceKey,
    pub entry: DeviceEntry,
    pub generation: u64,
    pub present: bool,
    pub device: Option<Device>,
    pub identity: Option<Identity>,
    pub opening: bool,
    /// What follows the open (the Files listing, the leftover check of Fetch
    /// APK, the backup state, the sweep of old private copies) was started.
    /// A phone whose connection question is open starts none of it until the
    /// answer (review net-10 R10-1): [`App::begin_work`].
    pub work_started: bool,
    pub open_error: Option<String>,
    pub tab: Tab,
    pub files: files::FilesPane,
    pub apps: apps::AppsPane,
    pub logcat: logcat::LogcatPane,
    pub shell: shell::ShellPane,
    pub info: info::InfoPane,
    pub screen: screen::ScreenPane,
    pub messages: messages::MessagesPane,
    pub network: network::NetworkPane,
    pub modem: modem::ModemPane,
    pub certs: certs::CertsPane,
    pub companion: companion_tab::CompanionPane,
    /// Wake, unlock and lock (the Screen and Device info tabs).
    pub unlock: unlock::UnlockPane,
    /// Quick switches and the bug report.
    pub tools: tools::ToolsPane,
    pub clip: clipboard::ClipPane,
    /// Media backup, messages and contacts export, call log (0.2.0).
    pub backup: backup::BackupPane,
    /// Device health (0.2.0): battery, storage, CPU, signal.
    pub health: health::HealthPane,
    /// The camera and app views of their own, each in a window.
    pub views: views::ViewsPane,
    /// The last result, for the status line (text, is an error).
    pub notice: Option<(String, bool)>,
}

impl Session {
    fn new(entry: &DeviceEntry, generation: u64, home: &std::path::Path) -> Session {
        Session {
            key: DeviceKey::of(entry),
            entry: entry.clone(),
            generation,
            present: true,
            device: None,
            identity: None,
            opening: false,
            work_started: false,
            open_error: None,
            tab: Tab::Files,
            files: files::FilesPane::new(home),
            apps: apps::AppsPane::default(),
            logcat: logcat::LogcatPane::default(),
            shell: shell::ShellPane::default(),
            info: info::InfoPane::default(),
            screen: screen::ScreenPane::default(),
            messages: messages::MessagesPane::default(),
            network: network::NetworkPane::default(),
            modem: modem::ModemPane::new(modem::Side::Phone),
            certs: certs::CertsPane::default(),
            companion: companion_tab::CompanionPane::default(),
            unlock: unlock::UnlockPane::default(),
            tools: tools::ToolsPane::default(),
            clip: clipboard::ClipPane::default(),
            backup: backup::BackupPane::default(),
            health: health::HealthPane::default(),
            views: views::ViewsPane::default(),
            notice: None,
        }
    }

    /// What the companion is trusted as on this phone: a release, or the
    /// build the user accepted here this run (the tests' fakes: any).
    pub fn trust(&self) -> buddy_companion::setup::Trust {
        buddy_companion::setup::Trust {
            allow_unpinned: self.screen.allow_unpinned || self.messages.allow_unpinned,
            allow_debug: false,
            accept: self.screen.accept.or(self.messages.accept),
        }
    }

    /// The device, when it is open and still listed.
    pub fn ready(&self) -> Option<&Device> {
        if self.present && self.entry.state.usable() {
            self.device.as_ref()
        } else {
            None
        }
    }

    /// The device for an action that MOVES the phone's data over adb (a
    /// drop, a background read, a change the user confirmed): [`Self::ready`]
    /// and the link's question answered ([`crate::linkgate`]). Every
    /// entry point that acts without its page being drawn - a drop on the
    /// window, a timer, a confirmed dialog - takes its device from here, so
    /// a page held back by the card is held back for them too (review net-9
    /// R9-1). A source scan (tests/entry_points.rs) keeps it so.
    pub fn acting(&self) -> Option<&Device> {
        self.ready()
            .filter(|_| crate::linkgate::private_adb_ok(&self.key.serial))
    }

    fn stop_streams(&mut self) {
        self.logcat.stop();
        self.shell.stop();
        self.screen.stop();
        // (the camera off, the app displays removed: their helpers end with
        // their sessions - and with the phone's connection)
        self.views
            .stop_all("The views of their own ended: the phone went away or was reopened.");
        self.messages.stop();
        // (an unlock dialog's secret goes with the phone: overwritten)
        self.unlock.dialog = None;
        self.modem.stop();
        // (a bug report needs the phone: cancelled, its part file removed)
        self.tools.stop();
        self.clip.stop();
        self.backup.stop();
        self.health.stop();
        // (only the jobs that touch the phone: a copy on this computer goes
        // on through a USB hiccup - 012-robustness L4)
        self.files.cancel_phone_jobs();
    }
}

/// A question before an action that loses data (gate B, SPEC section 8.5).
#[derive(Clone)]
pub struct Ask {
    /// The confirm of a held install's question (0.2.2, review H-1) is
    /// armed only [`ARM_DWELL`] after the question shows with its phone
    /// checked, and takes only a press that began after that: a double
    /// click on one question never answers the next one, which opens
    /// where the first one was.
    pub armed: bool,
    /// When (egui's time) the confirm arms; None until the phone is checked.
    pub arm_at: Option<f64>,
    /// When (egui's time) the last pointer press began.
    pub press_at: Option<f64>,
    /// When (egui's time) Enter or Space last went down (not a repeat):
    /// the keyboard's answer counts only for a key pressed after the
    /// confirm armed (review 0.2.2 final, N-1).
    pub key_at: Option<f64>,
    /// When Enter or Space last went down, a repeat too: a click within
    /// [`KEY_CLICK`] of it is the keyboard's (egui may report it a frame
    /// later), else an assistive technology's.
    pub keyed_at: Option<f64>,
    pub key: DeviceKey,
    pub generation: u64,
    pub title: String,
    pub body: String,
    pub confirm: String,
    pub action: AskAction,
    /// Gate A: the phone's serial must be typed.
    pub typed_needed: bool,
    pub typed: String,
    /// The phone's identity read when the question opened (review 1, L13);
    /// None while it is read - yes is off until then.
    pub identity: Option<Identity>,
    /// Which question (the identity read answers this one only).
    pub seq: u64,
    /// More phones the action acts on (a move between two phones, a delete
    /// on the left pane's phone, an action on several phones): each named
    /// in the question, its identity read as the first one's is.
    pub more: Vec<AskPhone>,
}

/// A further phone a question names (0.2.0).
#[derive(Clone)]
pub struct AskPhone {
    pub key: DeviceKey,
    pub generation: u64,
    pub name: String,
    pub colour: usize,
    pub identity: Option<Identity>,
}

#[derive(Clone)]
pub enum AskAction {
    Delete(Vec<Vec<u8>>),
    /// The package, and the user it goes for.
    Uninstall(String, u32),
    /// The companion (its package, the user), from the Companion tab.
    UninstallCompanion(String, u32),
    /// APKs installed with "allow older version".
    InstallDowngrade(ops::ApkSource),
    /// An install held because its app is installed already (0.2.2): the
    /// choice made in the question.
    ReplaceInstall(Box<apps::ReplaceAsk>),
    /// Several apps uninstalled for the current user (asked once, every
    /// app named; the system apps left out unless ticked).
    UninstallMany(Box<apps::UninstallManyAsk>),
    /// A move between this computer and the phone (its sources removed
    /// once the copies are verified).
    Move(crate::fileops::FileJob),
    ClearData(String),
    Reboot(RebootTarget),
    /// Gate A: a CA into the system store until the next restart (root).
    SystemCa(Vec<u8>),
    /// A delete on another phone (the Files tab's left pane showing it).
    DeleteOther(Box<crate::fileops::OtherPhone>, Vec<Vec<u8>>),
    /// An action on several phones (asked once for all of them).
    Multi(crate::multi::MultiAct),
    /// A boot-and-root action over ADB (src/ui/bootroot.rs); an app's
    /// data restored needs the typed serial.
    Boot(bootroot::BootAction),
    /// The Health tab: an app's cache or every app's freed.
    HealthCache(crate::health::CacheAction),
}

/// How long (s) a held install's question shows, its phone checked,
/// before its confirm takes a click (review 0.2.2 H-1).
pub const ARM_DWELL: f64 = 0.7;

/// How long after Enter or Space went down a click on the question's
/// confirm is the keyboard's (seconds).
pub const KEY_CLICK: f64 = 0.25;

/// Ctrl+Q (⌘Q on macOS) and nothing else - not with Shift, not with Alt:
/// taken out of the frame's input; whether it was there.
pub fn take_quit_keys(i: &mut egui::InputState) -> bool {
    let mut found = false;
    i.events.retain(|e| {
        let quit = matches!(
            e,
            egui::Event::Key { key: egui::Key::Q, pressed: true, modifiers, .. }
                if modifiers.matches_exact(egui::Modifiers::COMMAND)
        );
        found |= quit;
        !quit
    });
    found
}

/// The least room (points) the tabs lay out in; a smaller window scrolls.
pub const MIN_CONTENT: egui::Vec2 = egui::vec2(560.0, 360.0);

/// The least width of the Messages page: it shows one column at a time
/// when narrow, so the smallest window (720 x 480) shows it whole, never
/// scrolled sideways (review 0.2.0 UI M2).
pub const MIN_MESSAGES_W: f32 = 400.0;

pub struct App {
    /// The Clipboard page's computer half and what all phones share.
    pub clip: clipboard::Center,
    pub jobs: Jobs,
    ctx: egui::Context,
    rx: Receiver<Event>,
    pub adb: Adb,
    hub_cancel: Cancel,
    pub server_down: Option<String>,
    /// Starting the ADB server (src/adbstart.rs): the settings the Hub
    /// reads, whether this server is the one the run is configured for, and
    /// what was said last (None: nothing to say).
    pub adb_start: crate::adbstart::Shared,
    adb_configured: bool,
    pub adb_note: Option<crate::adbstart::Note>,
    /// Why phones were lost or the server went (memory only).
    pub conn_log: crate::connlog::ConnLog,
    /// The connection log's window is open.
    pub conn_log_open: bool,
    /// The companion's APK beside the program (checked against its pin).
    pub companion_bundle: Option<PathBuf>,
    /// The phones a companion install runs for, and each phone's last
    /// outcome (review 8, N8-L4: one phone's install never frees or
    /// hides another's).
    pub companion_busy: std::collections::BTreeSet<DeviceKey>,
    pub companion_results: BTreeMap<DeviceKey, Result<String, String>>,
    /// Wrong unlock attempts per phone (its serial) this run: after
    /// `unlock::MAX_TRIES` the program offers no more (a replug does not
    /// reset them; the phone unlocked does).
    pub unlock_failed: BTreeMap<String, u8>,
    /// A thread that could not be started (said until dismissed).
    pub spawn_error: Option<String>,
    /// The number of the last question asked.
    pub ask_seq: u64,
    /// Themes and design (crate::theme).
    pub appearance: appearance::Appearance,
    pub devices: Vec<DeviceEntry>,
    pub have_list: bool,
    gens: HashMap<DeviceKey, (u64, DeviceState)>,
    next_gen: u64,
    pub selected: Option<DeviceKey>,
    pub sessions: BTreeMap<DeviceKey, Session>,
    home: PathBuf,
    pub ask: Option<Ask>,
    /// Installs held because their app is installed already (0.2.2): asked
    /// one after another, each its own question.
    pub install_questions: std::collections::VecDeque<(DeviceKey, crate::install_check::Held)>,
    /// How many of a phone's held installs were asked about in this run.
    install_shown: HashMap<DeviceKey, usize>,
    marked: bool,
    /// Whose answers of the adb layer's gate this window says ([`buddy_adb::gate`]).
    pub gate_owner: u64,
    // fastboot
    pub fastboot: Option<buddy_fastboot::Fastboot>,
    pub fb_devices: Vec<buddy_fastboot::FbDevice>,
    pub fb_panes: BTreeMap<crate::fb::FbKey, fastboot::FbPane>,
    pub selected_fb: Option<crate::fb::FbKey>,
    fb_next_gen: u64,
    /// The window's close waits while a change is written.
    pub quit_ask: bool,
    allow_quit: bool,
    /// Kept between runs (crate::settings).
    pub settings: crate::settings::Settings,
    /// The file they are saved to: `settings::path()` (a test sets one of
    /// its own - review 8, N8-L5).
    pub settings_file: PathBuf,
    saved: crate::settings::Settings,
    save_due: Option<Instant>,
    /// Privacy mode as the phones' panes were last given it: one switch
    /// for the program, on every phone (SPEC 4.4; review 0.2.0 privacy
    /// M1) - a pane that differs from it was switched by the user.
    privacy_given: bool,
    /// Earlier fastboot changes (their journals), newest first.
    pub journals: Vec<crate::fb::JournalInfo>,
    /// CA overlays whose outcome is not known yet, by the phone they ran
    /// on (chaos BUG-04): read again when it is opened next.
    pub overlay_pending: Vec<(
        buddy_device::identity::Identity,
        buddy_cert::android::Pending,
    )>,
    /// The selected phone left and an entry with its serial came: it was
    /// selected (chaos BUG-10); once opened, its identity decides whether
    /// the old view state carries over. (old key)
    following: Option<DeviceKey>,
    /// The update (src/update.rs): set up by main only (`update::at_start`).
    pub update: update::UpdateUi,
    /// "Connect over Wi-Fi…" and the Wi-Fi phones' state (ui::wifi).
    pub wifi: wifi::WifiPanel,
    /// The phone's own network (Bluetooth tethering, hotspot) and the
    /// links' measurements (ui::netlink).
    pub netlink: netlink::NetPanel,
    /// The encrypted connections through the companions (ui::relay).
    pub relay: relay::RelayPanel,
    /// The serial modems of this computer (crate::ui::modem), and whether
    /// they are shown instead of a phone.
    pub pc_modem: modem::ModemPane,
    pub pc_modem_shown: bool,
    /// The Fetch APK page ("this computer": no phone needed) is shown.
    pub pc_fetch_shown: bool,
    /// Fetch APK's page state (src/ui/fetch.rs).
    pub play: fetch::PlayPane,
    /// The several-phones view (0.2.0).
    pub multi: multi::MultiPane,
    /// Each phone's colour (src/ui/phones.rs), kept while it is listed.
    pub colours: BTreeMap<DeviceKey, usize>,
    /// Boot and root: the wizards (one open at a time, for one phone -
    /// shown with it over ADB and in fastboot mode).
    pub boot: bootroot::BootUi,
    /// Companion updates from this computer (src/companion_update.rs).
    pub companion_update: companion_update::Updater,
    /// The sidebar's picker, the "go to" box, the keyboard sheet, the
    /// start page (src/ui/nav.rs).
    pub nav: nav::Nav,
    /// Privacy mode for the terminals' recorders (term_session::open_log).
    pub shell_privacy: crate::term_session::PrivacyFlag,
    /// The local cache (docs/CACHE.md): main gives it the system's
    /// keyring; a window a test builds has none unless the test sets one.
    pub cache: buddy_cache::Cache,
    /// Settings → Privacy and messages → Local cache.
    pub cache_panel: appearance::CachePanel,
}

impl App {
    /// The app; the Hub starts following the adb server's devices.
    pub fn new(ctx: &egui::Context, adb: Adb, home: PathBuf) -> App {
        Self::with_settings(ctx, adb, home, crate::settings::Settings::default())
    }

    /// The app with settings read before the window opened.
    pub fn with_settings(
        ctx: &egui::Context,
        adb: Adb,
        home: PathBuf,
        settings: crate::settings::Settings,
    ) -> App {
        // (egui's own Quit keys off: Quit's keys are the window's -
        // take_quit_keys)
        crate::theme::no_egui_quit_keys(ctx);
        let home = settings
            .pc_folder
            .clone()
            .filter(|p| p.is_absolute())
            .unwrap_or(home);
        // (the program's own fonts: every symbol it draws, on every system)
        crate::fonts::install(ctx);
        let (jobs, rx) = Jobs::new(ctx);
        // (verified newer companion releases kept on this computer: read,
        // their signatures checked again, on the first lookup - a worker's)
        buddy_companion::setup::set_loader(crate::companion_update::load_cache);
        crate::helper_source::install_cert_check();
        // (the companion's APK beside the program, for the install card)
        ops::companion_bundle(&jobs);
        // (another phone's APKs a quit left in the staging folder)
        jobs.spawn("sweep", |_| {
            ops::sweep_apk_staging();
            crate::rcs::sweep_local_leftovers();
        });
        let hub_cancel = Cancel::new();
        let home_for_multi = home.clone();
        // (only the server this run is configured for is ever started: a
        // window on another address - a test's fake server - never runs adb)
        let adb_configured = crate::adbstart::is_configured(&adb.server);
        let adb_start = crate::adbstart::Shared::new(
            settings.adb_autostart && adb_configured,
            settings.adb.clone().filter(|p| p.is_absolute()),
        );
        hub::start(&jobs, adb.clone(), hub_cancel.clone(), adb_start.clone());
        // (the system's word on animations, and the local time zone: read
        // once, on workers - never on the GUI thread)
        crate::motion::start(&jobs);
        crate::localtime::start(&jobs);
        crate::fb::start(&jobs, hub_cancel.clone(), settings.fastboot.clone());
        App {
            clip: clipboard::Center::default(),
            jobs,
            ctx: ctx.clone(),
            rx,
            adb,
            hub_cancel,
            server_down: None,
            adb_start,
            adb_configured,
            adb_note: None,
            conn_log: Default::default(),
            conn_log_open: false,
            companion_bundle: None,
            companion_busy: Default::default(),
            companion_results: Default::default(),
            unlock_failed: Default::default(),
            spawn_error: None,
            ask_seq: 0,
            appearance: appearance::Appearance::default(),
            devices: Vec::new(),
            have_list: false,
            gens: HashMap::new(),
            next_gen: 1,
            selected: None,
            sessions: BTreeMap::new(),
            home,
            ask: None,
            install_questions: std::collections::VecDeque::new(),
            install_shown: HashMap::new(),
            marked: false,
            gate_owner: buddy_adb::gate::new_owner(),
            fastboot: None,
            fb_devices: Vec::new(),
            fb_panes: BTreeMap::new(),
            selected_fb: None,
            fb_next_gen: 1,
            quit_ask: false,
            allow_quit: false,
            saved: settings.clone(),
            privacy_given: settings.privacy,
            settings,
            settings_file: crate::settings::path(),
            save_due: None,
            journals: Vec::new(),
            overlay_pending: Vec::new(),
            following: None,
            update: Default::default(),
            wifi: Default::default(),
            netlink: Default::default(),
            relay: Default::default(),
            pc_modem: modem::ModemPane::new(modem::Side::Pc),
            pc_modem_shown: false,
            pc_fetch_shown: false,
            play: fetch::PlayPane::default(),
            multi: multi::MultiPane::new(&home_for_multi),
            colours: BTreeMap::new(),
            // (named: tests/theme_tokens.rs reads a Default::default() near
            // "colours" as a default colour)
            boot: bootroot::BootUi::default(),
            companion_update: Default::default(),
            nav: nav::Nav::default(),
            shell_privacy: Default::default(),
            cache: crate::cache::none(),
            cache_panel: appearance::CachePanel::default(),
        }
    }

    /// Every listed phone as the window names it: model, short hash, its
    /// transport when a twin, its colour, its device when ready.
    pub fn tags(&self) -> Vec<phones::PhoneTag> {
        let dups = buddy_adb::devices::duplicate_serials(&self.devices);
        self.sessions
            .iter()
            .filter(|(_, s)| s.present)
            .map(|(k, s)| {
                let twin = dups.contains(&k.serial);
                let (model, tag) = phones::tag_of(k, &s.entry.model, twin);
                let gate = wifi::gate(self, &k.serial);
                let state = if !s.entry.state.usable() {
                    crate::nextstep::PhoneState::Unusable(s.entry.state.label().to_owned())
                } else if s.ready().is_none() {
                    match &s.open_error {
                        Some(e) if !s.opening => crate::nextstep::PhoneState::OpenFailed(e.clone()),
                        _ => crate::nextstep::PhoneState::Opening,
                    }
                } else if gate == wifi::Gate::Carrier {
                    crate::nextstep::PhoneState::Carrier
                } else if gate == wifi::Gate::RelayDown {
                    crate::nextstep::PhoneState::RelayDown
                } else if gate != wifi::Gate::Open {
                    crate::nextstep::PhoneState::WaitingForAnswer
                } else {
                    crate::nextstep::PhoneState::Ready
                };
                phones::PhoneTag {
                    state,
                    key: k.clone(),
                    model,
                    tag,
                    twin,
                    colour: self.colours.get(k).copied().unwrap_or(0),
                    // (a phone whose connection has a question to answer is
                    // not offered to the panes and the installs that would
                    // carry private data to or from it - the Files tab's
                    // other pane, review net-2 R4.4)
                    dev: s
                        .ready()
                        .cloned()
                        .filter(|_| !wifi::needs_plain_ack(self, &k.serial)),
                    identity: s.identity.clone(),
                }
            })
            .collect()
    }

    /// A phone's state in words with its first step, for a notice (never a
    /// bare "not ready").
    pub fn state_words(&self, k: &DeviceKey) -> String {
        let m = self
            .tags()
            .into_iter()
            .find(|t| &t.key == k)
            .and_then(|t| t.why_not_ready())
            .unwrap_or_else(|| crate::nextstep::Msg::PhoneGone {
                wireless: crate::wifi::is_wireless(&k.serial),
            });
        let step = m.steps().into_iter().find_map(|s| match s {
            crate::nextstep::Step::Say(t) => Some(t),
            crate::nextstep::Step::Do(_) => None,
        });
        format!("{} {}", m.text(), step.unwrap_or_default())
    }

    /// A phone's state that stops its pages, as a banner with its words and
    /// next steps (the buttons run at the next frame: [`wifi::logic`]).
    fn state_banner(
        ui: &mut egui::Ui,
        kind: kit::Banner,
        state: &crate::nextstep::PhoneState,
        serial: &str,
        wifi_panel: &mut wifi::WifiPanel,
    ) {
        let Some(m) = state.msg() else { return };
        kit::banner(ui, kind, &m.text(), &[], false);
        // (a cable phone's steps are words; a network phone also gets the buttons)
        let acts: &[crate::nextstep::Act] = if crate::wifi::is_wireless(serial) {
            &[
                crate::nextstep::Act::KnownPhones,
                crate::nextstep::Act::Doctor,
            ]
        } else {
            &[crate::nextstep::Act::Doctor]
        };
        if let Some(a) = wifi::draw_steps(ui, &m, acts) {
            wifi_panel.pending_act = Some((a, serial.to_owned()));
        }
    }

    /// Everything but drawing: events, streams, debounced work.
    pub fn logic(&mut self, ctx: &egui::Context) {
        // (the GUI-stall watchdog's heartbeat, also while minimised: src/diag.rs)
        let _frame = crate::diag::heartbeat();
        let _phase = crate::diag::phase("logic");
        if !self.marked {
            buddy_adb::guard::mark_gui_thread();
            self.marked = true;
        }
        // the theme the settings name (only built when it changed)
        self.appearance.ensure(ctx, &mut self.settings);
        // the scale's keys: Ctrl+0, Ctrl+plus, Ctrl+minus (review 3,
        // N3-M2: the scale can always be put back from the keyboard)
        // (not while a terminal has the keys: Ctrl+- is the shell's ^_ there,
        // Ctrl+0 and Ctrl+= its own - review L2)
        let term_keys = self
            .selected
            .as_ref()
            .and_then(|k| self.sessions.get(k))
            .is_some_and(|s| s.tab == Tab::Shell && s.shell.has_focus());
        if !term_keys {
            appearance::scale_keys(ctx, &mut self.settings);
        }
        // (the workers scale pictures to what this GPU takes)
        crate::texture::set_max_side(ctx.input(|i| i.max_texture_side));
        // work that could not start: said, and nothing waits for it
        let failed = self.jobs.spawn_errors();
        if !failed.is_empty() {
            for s in self.sessions.values_mut() {
                if s.opening {
                    s.opening = false;
                    s.open_error = Some(crate::jobs::failure_note(&failed));
                }
            }
            self.spawn_error = Some(failed.join("; "));
        }
        let start = Instant::now();
        while start.elapsed() < EVENT_BUDGET {
            match self.rx.try_recv() {
                Ok(ev) => self.handle(ev),
                Err(_) => break,
            }
        }
        if !self.rx.is_empty() {
            ctx.request_repaint();
        }
        self.next_install_question();
        let budget_end = Instant::now() + EVENT_BUDGET;
        for s in self.sessions.values_mut() {
            // (the phone's display off while its view runs, or back on:
            // crate::display - whichever tab shows)
            // (the gate's device: a phone whose question is open is not
            // asked to turn its display off or on - review net-10 R10-1)
            let dev = s.acting().cloned();
            s.screen.tick_screen_off(&self.jobs, dev.as_ref());
            // (input kept for room in the link's queue goes on, whichever
            // tab shows)
            s.screen.flush_input();
            let more = s.logcat.ingest(budget_end);
            s.logcat.tick(&self.jobs, &s.key);
            if more || s.logcat.waiting() {
                ctx.request_repaint_after(Duration::from_millis(50));
            }
        }
        // the terminals are fed whichever tab shows (docs/SHELL.md 1: the
        // phone's programs never wait on a hidden tab), within a budget
        // (privacy mode as the user set it in the last frame, before any
        // output goes to a recorder - review L-5)
        self.sync_privacy();
        let shell_end = Instant::now() + shell::FEED_BUDGET;
        for s in self.sessions.values_mut() {
            if s.shell.pump(shell_end) {
                ctx.request_repaint();
            }
        }
        // the battery history goes on while another tab shows (once the
        // Health tab was opened and "Keep recording" is on)
        let shown = self.selected.clone();
        for s in self.sessions.values_mut() {
            if shown.as_ref() == Some(&s.key) && s.tab == Tab::Health {
                continue;
            }
            let dev = s.acting().cloned();
            if let Some(d) = s.health.background(&self.jobs, &s.key, dev.as_ref()) {
                ctx.request_repaint_after(d.max(Duration::from_millis(250)));
            }
        }
        // (the backup on connect that waited for the connection's answer)
        for s in self.sessions.values_mut() {
            let dev = s.acting().cloned();
            s.backup.tick(&self.jobs, &s.key, dev.as_ref());
        }
        self.dropped_files(ctx);
        self.clipboard_pump();
        update::poll(self);
        wifi::logic(self);
        relay::logic(self);
        // (the gate was just said for every transport: what waited for an
        // answer starts now)
        self.begin_pending_work();
        netlink::logic(self);
        companion_update::tick(self);
        if let Some(size) = ctx
            .input(|i| i.viewport().inner_rect)
            .and_then(|r| window_to_save(r, ctx.zoom_factor()))
        {
            self.settings.window = Some(size);
        }
        self.sync_privacy();
        self.keep_settings();
        // the window's keys (Ctrl+K, Ctrl+P, Alt+digit, Ctrl+digit, ...)
        // and the start page - where the user left off - once listed
        nav::keys(self, ctx);
        nav::restore(self);
        nav::remember(self);
        // Ctrl+Q (⌘Q on macOS): Quit, as the app menu's - asked first
        // while a change is written. Exactly that: not with Shift or Alt
        // (Ctrl+Alt+Q is also "@" on a German keyboard under Windows)
        if ctx.input_mut(take_quit_keys) {
            self.request_quit(ctx);
        }
        // closing while a fastboot change is written: asked first
        if ctx.input(|i| i.viewport().close_requested()) && self.busy() && !self.allow_quit {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.quit_ask = true;
        }
        // the selected phone opened when it can be - and the phone the
        // Files tab's left pane shows, and the several-phones view's
        let mut want: Vec<DeviceKey> = Vec::new();
        if let Some(key) = self.selected.clone() {
            if let Some(p) = self.sessions.get(&key).and_then(|s| s.files.peer.as_ref()) {
                want.push(p.key.clone());
            }
            want.push(key);
        }
        if self.multi.open {
            want.extend(self.multi.checked.iter().cloned());
        }
        for key in want {
            if let Some(s) = self.sessions.get_mut(&key)
                && s.present
                && s.entry.state.usable()
                && s.device.is_none()
                && !s.opening
                && s.open_error.is_none()
            {
                s.opening = true;
                ops::open_device(&self.jobs, self.adb.clone(), key);
            }
        }
    }

    /// What follows a phone's open: the Files listing and the sweep of
    /// old private copies. All of it moves the phone's data over adb, so it
    /// starts only through the gate ([`Session::acting`]): on a network phone
    /// whose question is open it waits and is retried every frame
    /// ([`Self::begin_pending_work`]) - review net-10 R10-1.
    fn begin_work(&mut self, key: &DeviceKey) {
        let Some(s) = self.sessions.get_mut(key) else {
            return;
        };
        if s.work_started {
            return;
        }
        let Some(dev) = s.acting().cloned() else {
            return;
        };
        s.work_started = true;
        s.files.start(&self.jobs, key, &dev);
        // (what a cut cable, a quit or a crash left on this phone, removed at
        // its connect - review 0.2.0 privacy M3 and L5, robustness M2 and L7)
        ops::sweep_leftovers(&self.jobs, dev);
    }

    /// The sessions whose open work waited for an answer, started the frame
    /// the gate opens.
    fn begin_pending_work(&mut self) {
        let keys: Vec<DeviceKey> = self
            .sessions
            .values()
            .filter(|s| s.device.is_some() && !s.work_started && s.acting().is_some())
            .map(|s| s.key.clone())
            .collect();
        for k in keys {
            self.begin_work(&k);
        }
    }

    fn handle(&mut self, ev: Event) {
        match ev {
            Event::Devices(list) => self.devices_changed(list),
            Event::ServerDown(why) => {
                // (once while it stays down: the hub retries every 2 s)
                if self.server_down.as_ref() != Some(&why) {
                    self.conn_log
                        .push(None, format!("The ADB server went away: {why}"));
                }
                self.server_down = Some(why);
                self.devices_changed(Vec::new());
            }
            Event::AdbStart(n) => {
                use crate::adbstart::Note;
                if let Note::Started = n {
                    self.conn_log.push(
                        None,
                        "Started the ADB server (adb start-server).".to_owned(),
                    );
                }
                self.adb_note = match n {
                    Note::Running | Note::Started => None,
                    n => Some(n),
                };
            }
            Event::ConnNote { serial, text } => self.conn_log.push(serial, text),
            Event::CompanionBundle(p) => self.companion_bundle = p,
            Event::CompanionInstalled { key, result } => {
                self.companion_busy.remove(&key);
                // (the Companion tab reads the phone again)
                if let Some(s) = self.sessions.get_mut(&key) {
                    s.companion.stale = true;
                    if result.is_ok() {
                        s.companion.hello = None;
                    }
                }
                self.companion_results.insert(key, result);
            }
            Event::Opened { key, result } => {
                if let Some(s) = self.sessions.get_mut(&key) {
                    s.opening = false;
                    match result {
                        Ok((d, i)) => {
                            // an overlay left unknown on this phone: read again
                            let mut k = 0;
                            while k < self.overlay_pending.len() {
                                let (pi, _) = &self.overlay_pending[k];
                                // (the read goes through the gate: a closed
                                // connection keeps it pending - net-10 R10-1)
                                if pi.serialno == i.serialno
                                    && pi.fingerprint == i.fingerprint
                                    && crate::linkgate::private_adb_ok(&key.serial)
                                {
                                    let (pi, p) = self.overlay_pending.remove(k);
                                    let same_boot = pi.boot_id == i.boot_id;
                                    crate::ops::overlay_recheck(
                                        &self.jobs,
                                        key.clone(),
                                        d.clone(),
                                        i.clone(),
                                        p,
                                        same_boot,
                                    );
                                } else {
                                    k += 1;
                                }
                            }
                            s.device = Some(d);
                            s.identity = Some(i);
                            s.open_error = None;
                            s.work_started = false;
                            self.follow_up(&key);
                            self.adopt_editors(&key);
                            // (its backup settings are read from this computer
                            // at once - nothing is asked of the phone but its
                            // identity, which is on the pre-answer list; a run
                            // on connect where the user turned it on waits for
                            // the answer, BackupPane::tick - net-10 R10-2)
                            let s = self.sessions.get_mut(&key).unwrap();
                            let serialno = s.identity.as_ref().map(|i| i.serialno.clone());
                            if let Some(dev) = s.device.clone() {
                                s.backup.opened(
                                    &self.jobs,
                                    &key,
                                    &dev,
                                    serialno.as_deref(),
                                    &s.entry.model,
                                );
                            }
                            // (a cable: the rest at once; a network phone whose
                            // question is open: at the answer, from the frame
                            // loop)
                            self.begin_work(&key);
                        }
                        Err(e) => s.open_error = Some(e),
                    }
                }
            }
            Event::OverlayPending { identity, pending } => {
                if !self.overlay_pending.iter().any(|(_, p)| p == &pending) {
                    self.overlay_pending.push((identity, pending));
                }
            }
            Event::Drives { key, drives } => {
                if let Some(s) = self.sessions.get_mut(&key) {
                    s.files.drives = drives;
                }
            }
            Event::LocalList {
                key,
                path,
                to,
                result,
            } => {
                if to == crate::jobs::ListTo::Multi {
                    self.multi.local_listed(path, result);
                } else if let Some(s) = self.sessions.get_mut(&key) {
                    match to {
                        crate::jobs::ListTo::Picker => s.apps.picker_local_listed(path, result),
                        _ => s.files.local_listed(path, result),
                    }
                }
            }
            Event::RemoteList {
                key,
                path,
                to,
                result,
            } => {
                if let Some(s) = self.sessions.get_mut(&key) {
                    match to {
                        crate::jobs::ListTo::Picker => s.apps.picker_remote_listed(path, result),
                        crate::jobs::ListTo::Peer(seq) => s.files.peer_listed(seq, path, result),
                        _ => s.files.remote_listed(path, result),
                    }
                }
            }
            Event::SearchProgress {
                key,
                seq,
                found,
                looked,
            } => {
                if let Some(s) = self.sessions.get_mut(&key)
                    && !s.files.search_progress(seq, found, looked)
                {
                    s.apps.search_progress(seq, found, looked);
                }
            }
            Event::SearchDone { key, seq, result } => {
                // (the Files tab's panes, else the APK browser's)
                if let Some(s) = self.sessions.get_mut(&key)
                    && let Some(r) = s.files.search_done(seq, result)
                {
                    s.apps.search_done(seq, r);
                }
            }
            Event::FolderSize { key, id, result } => {
                if let Some(s) = self.sessions.get_mut(&key) {
                    s.files.folder_sized(id, result);
                }
            }
            Event::Transfer { key, id, progress } => {
                if let Some(s) = self.row_session(&key, id) {
                    s.files.progress(id, progress);
                }
            }
            Event::TransferDone { key, id, result } => {
                let jobs = self.jobs.clone();
                if let Some(s) = self.row_session(&key, id) {
                    let k = s.key.clone();
                    let dev = s.acting().cloned();
                    s.files.transfer_done(&jobs, &k, dev.as_ref(), id, result);
                }
            }
            Event::Packages { key, result } => {
                if let Some(s) = self.sessions.get_mut(&key) {
                    s.apps.listed(result);
                }
            }
            Event::InstallHeld { key, held } => {
                for h in held {
                    // (one question per app and phone: the same APK
                    // installed twice is asked about once - review L-6; a
                    // second, other APK of an app already asked about is
                    // said, never dropped unsaid - release review L-12)
                    let same = |q: &crate::install_check::Held| {
                        q.package() == h.package() && q.new.sha256 == h.new.sha256
                    };
                    let asked = |q: &crate::install_check::Held| q.package() == h.package();
                    let open =
                        self.ask
                            .as_ref()
                            .filter(|a| a.key == key)
                            .and_then(|a| match &a.action {
                                AskAction::ReplaceInstall(r) => Some(r.held.as_ref()),
                                _ => None,
                            });
                    let waiting = self
                        .install_questions
                        .iter()
                        .filter(|(k, _)| *k == key)
                        .map(|(_, q)| q);
                    let all: Vec<&crate::install_check::Held> =
                        open.into_iter().chain(waiting).collect();
                    if all.iter().any(|q| same(q)) {
                        continue;
                    }
                    if all.iter().any(|q| asked(q)) {
                        if let Some(s) = self.sessions.get_mut(&key) {
                            s.notice = Some((
                                format!(
                                    "{}: another APK of it waits for its question already - this one was not installed; install it again once that question is answered",
                                    h.package()
                                ),
                                true,
                            ));
                        }
                        continue;
                    }
                    self.install_questions.push_back((key.clone(), h));
                }
            }
            Event::AppsBatch { key, id, ev } => {
                if let Some(s) = self.sessions.get_mut(&key) {
                    s.apps.batch_event(id, ev);
                }
            }
            Event::Play { id, ev } => self.play.event(id, ev),
            Event::UninstallPlan { key, seq, result } => self.uninstall_plan_read(key, seq, result),
            Event::Done {
                key,
                pane,
                what,
                result,
            } => {
                if let Some(s) = self.sessions.get_mut(&key) {
                    let text = match &result {
                        Ok(r) => format!("{what}: {r}"),
                        Err(e) => format!("{what}: {e}"),
                    };
                    s.notice = Some((text, result.is_err()));
                    // (what follows an action reads the phone again: only through
                    // the gate, a refused action reads nothing - net-10 R10-1)
                    let dev = s.acting().cloned();
                    match pane {
                        Pane::Files => s.files.refresh_both(&self.jobs, &key, dev.as_ref()),
                        Pane::Apps => s.apps.after_action(&self.jobs, &key, dev.as_ref()),
                        Pane::Messages => {
                            s.messages
                                .granted(&self.jobs, &key, dev.as_ref(), &what, &result)
                        }
                        Pane::Companion => {
                            // (an uninstall: the last install's outcome is
                            // no longer what is on the phone)
                            if what.starts_with("Uninstall") && result.is_ok() {
                                self.companion_results.remove(&key);
                            }
                            let trust = s.trust();
                            s.companion
                                .after(&self.jobs, &key, dev.as_ref(), trust, &what, &result)
                        }
                        Pane::Info | Pane::Screen | Pane::Certs => {}
                    }
                }
            }
            Event::LogEnded { key, error } => {
                if let Some(s) = self.sessions.get_mut(&key) {
                    s.logcat.ended(error);
                }
            }
            Event::LogFiltered {
                key,
                generation,
                upto,
                seqs,
            } => {
                if let Some(s) = self.sessions.get_mut(&key) {
                    s.logcat.filtered(generation, upto, seqs);
                }
            }
            Event::ShellOutput {
                key,
                run,
                text,
                stderr,
            } => {
                if let Some(s) = self.sessions.get_mut(&key) {
                    s.shell.run.output(run, &text, stderr);
                }
            }
            Event::ShellDone { key, run, result } => {
                if let Some(s) = self.sessions.get_mut(&key) {
                    s.shell.run.done(run, result);
                }
            }
            Event::Shell { key, ev } => {
                if let Some(s) = self.sessions.get_mut(&key) {
                    s.shell.event(ev);
                }
            }
            Event::Info { key, result } => {
                if let Some(s) = self.sessions.get_mut(&key) {
                    s.info.loaded(result);
                }
            }
            Event::Preview { key, seq, result } => {
                if let Some(s) = self.sessions.get_mut(&key) {
                    s.files.preview_done(&self.ctx, seq, result);
                }
            }
            Event::Edit { id, ev, .. } => {
                // (an editor carried to the phone's new session after a
                // replug: found by its id - one of the process, whatever
                // the session's serial: a Wi-Fi phone back at a new
                // address has another, and a save's end must reach it)
                if let Some(s) = self.sessions.values_mut().find(|s| s.files.has_editor(id)) {
                    s.files.edit_event(id, ev);
                }
            }
            Event::FileMade {
                key,
                result,
                then_edit,
            } => {
                if let Some(s) = self.sessions.get_mut(&key) {
                    let (jobs, dev) = (self.jobs.clone(), s.acting().cloned());
                    s.files
                        .file_made(&jobs, &key, dev.as_ref(), result, then_edit);
                }
            }
            Event::SyncPlan { key, result } => {
                if let Some(s) = self.sessions.get_mut(&key) {
                    s.files.sync_planned(result);
                }
            }
            Event::Fastboot(ev) => self.fastboot_event(ev),
            Event::Boot(ev) => self.boot.event(ev),
            Event::Certs { key, ev } => {
                if let Some(s) = self.sessions.get_mut(&key) {
                    s.certs.event(ev);
                }
            }
            Event::Network { key, result } => {
                if let Some(s) = self.sessions.get_mut(&key) {
                    s.network.loaded(result);
                }
            }
            Event::Health { key, ev } => {
                if let Some(s) = self.sessions.get_mut(&key)
                    && let Some(n) = s.health.event(ev)
                {
                    s.notice = Some(n);
                }
            }
            Event::Messages { key, worker, ev } => {
                // (a result is said whoever sent it; a state only from the
                // worker that runs now)
                let result = matches!(ev, crate::messages::MsgEvent::Done(..));
                if let crate::messages::MsgEvent::Cache(v) = &ev
                    && let Some(id) = v.id.clone()
                {
                    wifi::note_cache_id(self, &key, &id);
                }
                if let Some(s) = self.sessions.get_mut(&key)
                    && (result || s.messages.handle.as_ref().is_some_and(|h| h.id == worker))
                {
                    s.messages.event(ev);
                }
            }
            Event::AppDetails {
                key,
                package,
                result,
            } => {
                if let Some(s) = self.sessions.get_mut(&key) {
                    s.apps.details_loaded(package, result);
                }
            }
            Event::Themes(list, notes) => self.appearance.set_custom(list, notes),
            Event::Cache(ev) => self.cache_panel.event(ev),
            Event::ReduceMotion(m) => self.appearance.os_reduce_motion = m.unwrap_or(false),
            Event::LocalTime => self.ctx.request_repaint(),
            Event::Wifi(ev) => wifi::event(self, ev),
            Event::Net(ev) => netlink::event(self, ev),
            Event::Multi { run, key, ev } => self.multi.event(run, &key, ev),
            Event::AskIdentity { key, seq, result } => {
                if let Some(ask) = &mut self.ask
                    && ask.seq == seq
                    && (ask.key == key || ask.more.iter().any(|m| m.key == key))
                {
                    match result {
                        Ok(i) if ask.key == key => ask.identity = Some(i),
                        Ok(i) => {
                            if let Some(m) = ask.more.iter_mut().find(|m| m.key == key) {
                                m.identity = Some(i);
                            }
                        }
                        Err(e) => {
                            self.ask = None;
                            if let Some(s) = self.sessions.get_mut(&key) {
                                s.notice = Some((
                                    format!(
                                        "The phone could not be checked: {e}. Nothing was done."
                                    ),
                                    true,
                                ));
                            }
                        }
                    }
                }
            }
            Event::Audio { key, id, ev } => {
                if let Some(s) = self.sessions.get_mut(&key) {
                    s.screen.audio.event(id, ev);
                }
            }
            Event::Link { key, link, ev } => {
                let result = matches!(
                    ev,
                    crate::link::LinkEvent::Done(..) | crate::link::LinkEvent::Recording(None)
                );
                if let Some(s) = self.sessions.get_mut(&key)
                    && (result || s.screen.link.as_ref().is_some_and(|l| l.id == link))
                {
                    s.screen.event(ev);
                }
            }
            Event::Modem { key, ev } => match key {
                Some(k) => {
                    if let Some(s) = self.sessions.get_mut(&k) {
                        s.modem.event(ev);
                    }
                }
                None => self.pc_modem.event(ev),
            },
            Event::Screenshot { key, result } => {
                if let Some(s) = self.sessions.get_mut(&key) {
                    s.info.shot(result);
                }
            }
            Event::Unlock { key, ev } => {
                if let Some(s) = self.sessions.get_mut(&key) {
                    let failed = self.unlock_failed.entry(key.serial.clone()).or_default();
                    s.unlock.event(ev, failed);
                }
            }
            Event::Companion { key, ev } => {
                let mut change = None;
                if let Some(s) = self.sessions.get_mut(&key) {
                    s.companion.event(ev);
                    change = s.companion.take_pin_change();
                }
                // (a pairing that worked is pinned, a forgotten key is
                // dropped, the moment the answer arrives)
                match change {
                    Some(companion_tab::PinChange::Pin(phone, pin)) => {
                        self.settings.companion_pins.insert(phone, pin);
                    }
                    Some(companion_tab::PinChange::Unpin(phone)) => {
                        self.settings.companion_pins.remove(&phone);
                    }
                    None => {}
                }
            }
            Event::Backup { key, ev } => {
                if let Some(s) = self.sessions.get_mut(&key) {
                    let dev = s.acting().cloned();
                    s.backup.event(&self.jobs, &key, dev.as_ref(), ev);
                }
            }
        }
    }

    /// A new device list: generations bumped on any change, sessions made
    /// for new phones and marked gone for those that left.
    /// `key` was opened: if it is the phone followed after a replug (chaos
    /// BUG-10), the same phone (hardware serial, build, android_id) gets
    /// the old entry's view state - never its running work; another one is
    /// said.
    /// The session a job row belongs to: its own, or - its phone came back
    /// under a new transport and was followed - the one its rows went to
    /// (012-robustness L1, L4: a job's result is never lost with a session).
    fn row_session(&mut self, key: &DeviceKey, id: u64) -> Option<&mut Session> {
        if self.sessions.contains_key(key) {
            return self.sessions.get_mut(key);
        }
        self.sessions
            .values_mut()
            .find(|s| s.key.serial == key.serial && s.files.transfers.iter().any(|t| t.id == id))
    }

    fn follow_up(&mut self, key: &DeviceKey) {
        let Some(old_key) = self.following.clone() else {
            return;
        };
        // (the same serial back, or - a Wi-Fi phone at a new address - the
        // same phone's: its identity below decides either way)
        if (old_key.serial != key.serial
            && !wifi::same_wireless_phone(self, &old_key.serial, &key.serial))
            || self.selected.as_ref() != Some(key)
        {
            return;
        }
        self.following = None;
        let Some(mut old) = self.sessions.remove(&old_key) else {
            return;
        };
        let Some(s) = self.sessions.get_mut(key) else {
            return;
        };
        // (None: not known - an identity not read on either side)
        let same = same_phone(&old, s);
        log::info!(
            "device {}: identity checked after it came back: {}",
            crate::logfile::serial(&key.serial),
            match same {
                Some(true) => "the same phone",
                Some(false) => "another phone",
                None => "not known",
            }
        );
        let same = same == Some(true);
        // (another phone, or one not known to be the same: the editors with
        // unsaved bytes stay with the phone they came from - its session
        // kept, gone, until the user saves them on this computer or drops
        // them; never dropped unasked - review 1 H1, review 2 H2)
        if !same && old.files.unsaved() != (0, 0) {
            let n = old.files.editors.len();
            s.notice = Some((
                format!(
                    "This is not known to be the phone that was here before: its {n} file(s) in the editor stay with that phone (All phones: unsaved edits)."
                ),
                true,
            ));
            self.sessions.insert(old_key, old);
            return;
        }
        if same {
            s.tab = old.tab;
            s.files.carry_view(&old.files);
            // (the editors' bytes, unsaved ones too: the same phone)
            s.files.carry_editors(&mut old.files);
            s.shell.carry_view(&mut old.shell);
            s.logcat.carry_view(&old.logcat);
            s.modem.carry_view(&old.modem);
            s.notice = Some(("The phone is back (connected again).".into(), false));
        }
        // (the job rows go along - their results come to them still, and
        // the copies and removals a cut job made stay in view:
        // 012-robustness L1)
        s.files.carry_rows(old.files);
        if !same && old.identity.is_some() {
            self.conn_log.push(
                Some(key.serial.clone()),
                "another phone came with this serial (its identity is not the one before)",
            );
            s.notice = Some((
                "Another phone came with this serial: it is not the one that was here before."
                    .into(),
                true,
            ));
        }
    }

    /// Editors kept with a phone that went (unsaved bytes): carried to
    /// `key` - just opened - when it is the same phone (review 1 H1: a
    /// phone not selected when it left is never followed).
    fn adopt_editors(&mut self, key: &DeviceKey) {
        let olds: Vec<DeviceKey> = self
            .sessions
            .iter()
            .filter(|(k, o)| {
                *k != key
                    && !o.present
                    && !o.files.editors.is_empty()
                    && (k.serial == key.serial
                        || wifi::same_wireless_phone(self, &k.serial, &key.serial))
            })
            .map(|(k, _)| k.clone())
            .collect();
        for ok in olds {
            let Some(mut old) = self.sessions.remove(&ok) else {
                continue;
            };
            let Some(s) = self.sessions.get_mut(key) else {
                self.sessions.insert(ok, old);
                return;
            };
            if same_phone(&old, s) != Some(true) {
                self.sessions.insert(ok, old);
                continue;
            }
            let n = old.files.editors.len();
            s.files.carry_editors(&mut old.files);
            s.notice = Some((
                format!("The phone is back: its {n} file(s) in the editor came along (Files)."),
                false,
            ));
            // (nothing else running there: its rows go along too)
            if old.files.transfers.iter().all(|t| t.result.is_some()) {
                s.files.carry_rows(old.files);
            } else {
                self.sessions.insert(ok, old);
            }
        }
    }

    fn devices_changed(&mut self, list: Vec<DeviceEntry>) {
        if !list.is_empty() || self.server_down.is_none() {
            self.have_list = true;
        }
        for (serial, text) in
            crate::connlog::list_changes(&self.devices, &list, self.server_down.is_some())
        {
            let tid = list
                .iter()
                .chain(self.devices.iter())
                .find(|e| e.serial == serial)
                .and_then(|e| e.transport_id);
            log::info!(
                "device {} (transport {}): {text}",
                crate::logfile::serial(&serial),
                tid.map_or_else(|| "-".to_owned(), |t| t.to_string())
            );
            self.conn_log.push(Some(serial), text);
        }
        let mut seen = Vec::new();
        // (the phones whose connection changed: the jobs of other panes
        // that act on them are cancelled too - a phone-to-phone job, a
        // several-phones row)
        let mut moved: Vec<DeviceKey> = Vec::new();
        for e in &list {
            let key = DeviceKey::of(e);
            let changed = match self.gens.get(&key) {
                Some((_, st)) => *st != e.state,
                None => true,
            };
            if changed {
                let g = self.next_gen;
                self.next_gen += 1;
                self.gens.insert(key.clone(), (g, e.state.clone()));
            }
            let generation = self.gens[&key].0;
            let settings = &self.settings;
            let s = self.sessions.entry(key.clone()).or_insert_with(|| {
                let mut s = Session::new(e, generation, &self.home);
                apply_settings(&mut s, settings, &key);
                s
            });
            if s.generation != generation || !s.present {
                // a change of state: what was open is open no more
                s.generation = generation;
                s.device = None;
                s.opening = false;
                s.open_error = None;
                s.stop_streams();
                moved.push(key.clone());
            }
            s.entry = e.clone();
            s.present = true;
            seen.push(key);
        }
        for (key, s) in self.sessions.iter_mut() {
            if !seen.contains(key) && s.present {
                s.present = false;
                s.stop_streams();
                self.gens.remove(key);
                moved.push(key.clone());
            }
        }
        for k in &moved {
            for s in self.sessions.values_mut() {
                s.files.cancel_jobs_on(k);
            }
            self.multi.cancel_on(k);
        }
        // (chaos BUG-10) the selected phone left and its serial is back
        // under a new transport: follow it (its identity is checked once
        // it is opened)
        // (a Wi-Fi phone is followed to its new address too: the same
        // phone's serial behind both - ui::wifi::same_wireless_phone)
        if let Some(sel) = self.selected.clone()
            && self.sessions.get(&sel).is_some_and(|s| !s.present)
            && let Some(e) = list.iter().find(|e| {
                (e.serial == sel.serial || wifi::same_wireless_phone(self, &sel.serial, &e.serial))
                    && DeviceKey::of(e) != sel
                    && e.state.usable()
            })
        {
            self.following = Some(sel);
            self.selected = Some(DeviceKey::of(e));
        }
        // (gone phones are forgotten unless selected or followed - or a job
        // of theirs still runs: it is seen to its end, and can be cancelled -
        // 012-robustness L4 - or a file in their editor has unsaved bytes or
        // is being saved: never dropped unasked - review 1 H1, review 2 H2)
        let selected = self.selected.clone();
        let followed = self.following.clone();
        self.sessions.retain(|k, s| {
            s.present
                || Some(k) == selected.as_ref()
                || Some(k) == followed.as_ref()
                || s.files.transfers.iter().any(|t| t.result.is_none())
                || s.files.unsaved() != (0, 0)
        });
        // (every phone a question names: one changed, the question is void)
        if self.ask.as_ref().is_some_and(|a| {
            std::iter::once((&a.key, a.generation))
                .chain(a.more.iter().map(|m| (&m.key, m.generation)))
                .any(|(k, g)| {
                    self.sessions
                        .get(k)
                        .is_none_or(|s| s.generation != g || !s.present)
                })
        }) {
            // the phone asked about changed: the question is void
            if let Some(a) = self.ask.take()
                && let Some(s) = self.sessions.get_mut(&a.key)
            {
                s.notice = Some((
                    "The phone changed while asking: nothing was done.".into(),
                    true,
                ));
            }
        }
        if !list.is_empty() {
            self.server_down = None;
        }
        // each listed phone a colour of its own (the lowest free), kept
        // while it is listed
        self.colours.retain(|k, _| seen.contains(k));
        for k in &seen {
            if !self.colours.contains_key(k) {
                let taken: Vec<usize> = self.colours.values().copied().collect();
                self.colours.insert(k.clone(), phones::free_colour(&taken));
            }
        }
        self.multi.checked.retain(|k| seen.contains(k));
        self.devices = list;
        // one usable phone and nothing chosen: that one
        if self
            .selected
            .as_ref()
            .is_none_or(|k| !self.sessions.contains_key(k))
        {
            // (a connection that only carries the sealed one is no second
            // phone)
            let usable: Vec<_> = self
                .devices
                .iter()
                .filter(|e| {
                    e.state.usable()
                        && buddy_adb::gate::relay(&e.serial)
                            != Some(buddy_adb::gate::Relay::Carrier)
                })
                .collect();
            self.selected = if usable.len() == 1 {
                Some(DeviceKey::of(usable[0]))
            } else {
                None
            };
        }
    }

    /// The clipboards' events, the Screen page's two clipboard buttons, and
    /// live copying - whichever page shows.
    fn clipboard_pump(&mut self) {
        let changed = clipboard::pump_computer(&mut self.clip, &self.jobs);
        let now = Instant::now();
        let (changed, burst) = if self.sessions.values().any(|s| s.clip.live_send) {
            clipboard::approve_computer(&mut self.clip, &changed, now)
        } else {
            (Vec::new(), false)
        };
        let mut watch = false;
        let mut stopped = Vec::new();
        // (a Screen button's click on a phone that cannot be asked)
        let mut unasked = Vec::new();
        for s in self.sessions.values_mut() {
            if std::mem::take(&mut s.screen.clip_page_wanted) {
                s.tab = Tab::Clipboard;
            }
            // (the phone gone, or its connection's question open again)
            if s.acting().is_none() {
                if s.clip.active() {
                    s.clip.stop();
                }
                if s.screen.clip_want.take().is_some() {
                    unasked.push(s.key.clone());
                }
            }
            let name = nav::phone_name(&s.entry.model, &s.entry.serial);
            let trust = s.screen.use_companion.then(|| s.trust());
            if let Some(want) = s.screen.clip_want.take()
                && let Some(dev) = s.acting().cloned()
            {
                s.clip
                    .want(&self.jobs, &dev, trust, want, &mut self.clip, &s.key.serial);
            }
            if burst {
                clipboard::runaway_computer(&mut s.clip, &mut self.clip);
            }
            clipboard::pump_phone(
                &mut s.clip,
                &mut self.clip,
                &self.jobs,
                trust,
                &s.key.serial,
                &name,
                &changed,
                now,
            );
            if let Some(said) = s.clip.screen_said.take() {
                s.screen.notice = Some(said);
            }
            if let Some(why) = s.clip.take_stopped() {
                s.notice = Some((why.clone(), true));
                stopped.push((s.key.clone(), format!("{name}: {why}")));
            }
            watch |= s.clip.live_send;
        }
        // (the status bar shows the phone in front: told there too)
        for (key, why) in stopped {
            if let Some(sel) = self.selected.clone()
                && sel != key
                && let Some(s) = self.sessions.get_mut(&sel)
            {
                s.notice = Some((why, true));
            }
        }
        for key in unasked {
            let why = format!(
                "Phone clipboard: nothing was done. {}",
                self.state_words(&key)
            );
            if let Some(s) = self.sessions.get_mut(&key) {
                s.screen.notice = Some((why, true));
            }
        }
        self.clip.watch_computer(&self.jobs, watch);
    }

    fn dropped_files(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .filter(|p| !p.as_os_str().is_empty())
                .collect()
        });
        if dropped.is_empty() {
            return;
        }
        let Some(key) = self.selected.clone() else {
            return;
        };
        let Some(s) = self.sessions.get_mut(&key) else {
            return;
        };
        let Some(dev) = s.ready().cloned() else {
            return;
        };
        // (a page held back by the connection's question is held back for
        // a drop too: nothing goes to a phone whose link has not been
        // accepted - review net-9 R9-1)
        if !crate::linkgate::private_adb_ok(&key.serial) {
            s.notice = Some((crate::linkgate::DROP_REFUSED.into(), true));
            return;
        }
        match s.tab {
            // the live view: files to share into a messenger (its app is
            // picked in the pane)
            Tab::Screen if s.screen.link.is_some() => s.screen.pending_share = dropped,
            // a picture for the phone's clipboard: read, then sent on a click
            Tab::Clipboard => {
                if let Some(p) = dropped.into_iter().next() {
                    self.clip.open_picture(&self.jobs, p);
                }
            }
            Tab::Apps => {
                // APKs and folders (a folder: one app's APKs), several at
                // once: each app installed on its own, a base and its
                // splits together - what is neither is said in the
                // install's rows (the worker looks: no file is read here)
                match dropped.len() {
                    1 => {
                        s.apps
                            .install(&self.jobs, &key, &dev, dropped.into_iter().next().unwrap())
                    }
                    _ => s.apps.install_split(&self.jobs, &key, &dev, dropped),
                }
            }
            Tab::Files => {
                s.files.os_drop(&self.jobs, &key, &dev, dropped, None);
            }
            // a terminal: copied to the phone, its path typed (no Enter)
            Tab::Shell => {
                let folder = self.settings.shell_drop_folder.clone();
                s.shell.drop_files(&self.jobs, &key, &dev, dropped, &folder);
            }
            // (a tab that takes no files: said, nothing is copied out of
            // sight - 012-ui L9)
            _ => {
                s.notice = Some((
                    "Files dropped here are not taken: drop them on the Files tab (or APKs on Apps)"
                        .into(),
                    true,
                ));
            }
        }
    }

    /// The window's content (DESIGN.md 4.1): the sidebar under the phone
    /// switcher, the status bar, the page with its header and banners.
    pub fn ui(&mut self, ui: &mut Ui) {
        // (the GUI-stall watchdog's heartbeat: src/diag.rs)
        let _frame = crate::diag::heartbeat();
        let _phase = crate::diag::phase("ui");
        self.ui_before_sync(ui);
        // (a switch made while drawing: given to every pane and the cache
        // before this frame ends)
        self.sync_privacy();
    }

    /// A frame up to its end-of-frame sync: the cache blocked first if
    /// the settings say so, then everything drawn (the tests run it alone
    /// to see what holds without that sync - review cache-030 conf. 2).
    #[doc(hidden)]
    pub fn ui_before_sync(&mut self, ui: &mut Ui) {
        self.tighten_cache();
        self.draw(ui);
    }

    fn draw(&mut self, ui: &mut Ui) {
        let pal = crate::theme::palette(ui.ctx());
        egui::Panel::bottom("status")
            .frame(
                egui::Frame::new()
                    .fill(pal.chrome)
                    .stroke(egui::Stroke::new(1.0, pal.rule))
                    .inner_margin(egui::Margin::symmetric(16, 2)),
            )
            .show(ui, |ui| nav::status_bar(self, ui));
        egui::Panel::left("sidebar")
            .resizable(false)
            .exact_size(nav::sidebar_width(self, ui.ctx().content_rect().width()))
            .frame(
                egui::Frame::new()
                    .fill(pal.chrome)
                    .stroke(egui::Stroke::new(1.0, pal.rule))
                    .inner_margin(egui::Margin::symmetric(8, 8)),
            )
            .show(ui, |ui| nav::sidebar(self, ui));
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(pal.bg)
                    .inner_margin(egui::Margin::symmetric(24, 12)),
            )
            .show(ui, |ui| {
                // the window's own banners: work that did not start, the
                // look's notes, the update
                if let Some(e) = self.spawn_error.clone()
                    && kit::banner(
                        ui,
                        kit::Banner::Bad,
                        &format!("Work did not finish ({e})."),
                        &["OK"],
                        false,
                    )
                    .is_some()
                {
                    self.spawn_error = None;
                }
                appearance::notice_bar(ui, self);
                update::bar(ui, self);
                // (review 3, N3-M2) a window smaller than the pages need - a
                // small one, or a large scale - scrolls: no control is ever
                // out of reach. The pages lay out in at least MIN_CONTENT.
                let avail = ui.available_size();
                let messages = !self.multi.open
                    && !self.appearance.settings_open
                    && self.selected_fb.is_none()
                    && !self.pc_modem_shown
                    && !self.pc_fetch_shown
                    && self
                        .selected
                        .as_ref()
                        .and_then(|k| self.sessions.get(k))
                        .is_some_and(|s| s.tab == Tab::Messages);
                let min_x = if messages {
                    MIN_MESSAGES_W
                } else {
                    MIN_CONTENT.x
                };
                let size = egui::vec2(avail.x.max(min_x), avail.y.max(MIN_CONTENT.y));
                egui::ScrollArea::both()
                    // (Messages lays out narrower than the rest: a scroll
                    // state of its own, never one sized for the other)
                    .id_salt(("central", messages))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.allocate_ui_with_layout(
                            size,
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.set_min_size(size);
                                self.central(ui)
                            },
                        );
                    });
            });
        // the views' windows, whichever phone and page is shown
        let ctx = ui.ctx().clone();
        for s in self.sessions.values_mut() {
            let dev = s.acting().cloned();
            s.views.show(&ctx, &self.jobs, &s.key, dev.as_ref());
        }
        self.conn_log_window(&ctx);
        relay::setup_window(self, &ctx);
        wifi::window(self, &ctx);
        update::notes_window(&ctx, self);
        self.ask_dialog(&ctx);
        let fbt = self.fastboot.clone();
        self.boot.plan_dialog(&ctx, &self.jobs, fbt.as_ref());
        self.quit_dialog(&ctx);
        nav::palette_dialog(self, &ctx);
        nav::keys_dialog(self, &ctx);
        nav::jobs_window(self, &ctx);
        // (every focused widget: the ring, at once - never the colour alone)
        kit::focus_ring(&ctx);
    }

    /// The connection log: why phones were lost or the server went, newest
    /// first (memory only; this run).
    fn conn_log_window(&mut self, ctx: &egui::Context) {
        if !self.conn_log_open {
            return;
        }
        let mut open = true;
        let mut clear = false;
        egui::Window::new("Connection log")
            .open(&mut open)
            .default_size([640.0, 320.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(
                            "Why phones were lost or the ADB server went away - this run only, never saved.",
                        )
                        .weak(),
                    );
                    if ui.small_button("Clear").clicked() {
                        clear = true;
                    }
                });
                ui.separator();
                if self.conn_log.is_empty() {
                    ui.label(RichText::new("Nothing yet.").weak());
                }
                egui::ScrollArea::vertical()
                    .id_salt("conn-log")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for n in self.conn_log.notes().rev() {
                            ui.add(egui::Label::new(crate::connlog::line(n)).wrap());
                        }
                    });
            });
        if clear {
            self.conn_log.clear();
        }
        self.conn_log_open = open;
    }

    fn fastboot_event(&mut self, ev: crate::fb::FbEvent) {
        use crate::fb::{FbEvent, FbKey};
        match ev {
            FbEvent::Found(f) => self.fastboot = f,
            FbEvent::Journals(j) => self.journals = j,
            FbEvent::Devices(list) => {
                let keys: Vec<FbKey> = list.iter().map(FbKey::of).collect();
                for d in &list {
                    let k = FbKey::of(d);
                    let gen_next = &mut self.fb_next_gen;
                    let p = self.fb_panes.entry(k).or_insert_with(|| {
                        *gen_next += 1;
                        fastboot::FbPane::new(d, *gen_next)
                    });
                    if !p.present {
                        // back after it was gone: another generation
                        self.fb_next_gen += 1;
                        p.generation = self.fb_next_gen;
                        p.present = true;
                        p.vars = None;
                    }
                }
                for (k, p) in self.fb_panes.iter_mut() {
                    if !keys.contains(k) && p.present {
                        p.present = false;
                        p.ask = None;
                        self.fb_next_gen += 1;
                        p.generation = self.fb_next_gen;
                    }
                }
                let sel = self.selected_fb.clone();
                self.fb_panes
                    .retain(|k, p| p.present || p.busy() || Some(k) == sel.as_ref());
                self.fb_devices = list;
            }
            FbEvent::Vars { ref key, .. }
            | FbEvent::Checked { ref key, .. }
            | FbEvent::Done { ref key, .. } => {
                let key = key.clone();
                if let Some(p) = self.fb_panes.get_mut(&key) {
                    p.event(ev);
                }
            }
        }
    }

    /// Privacy mode is one switch for the program (SPEC 4.4: global,
    /// persisted; review 0.2.0 privacy M1): a switch made in any phone's
    /// pane (Messages, the Screen tab's strip) - or in the settings - is
    /// taken, and every phone's panes are given it, the selected one and
    /// the others alike.
    /// Privacy mode on or off from anywhere (Settings, the palette, a
    /// shortcut): every pane given it and the cache blocked or freed **at
    /// once**, before anything else of this frame runs - no worker or job
    /// reads or writes the cache between the click and the next frame
    /// (review cache-030, C1).
    pub fn set_privacy(&mut self, on: bool) {
        self.settings.privacy = on;
        self.privacy_given = on;
        self.cache
            .block(crate::cache::block_of(self.settings.cache, on));
        for s in self.sessions.values_mut() {
            s.messages.privacy = on;
            s.screen.privacy = on;
            s.apps.privacy = on;
        }
    }

    /// The cache blocked now if the settings say so (never freed here):
    /// what a switch changed in the settings during this frame's drawing
    /// holds from the next line on.
    fn tighten_cache(&self) {
        if let Some(b) = crate::cache::block_of(self.settings.cache, self.settings.privacy) {
            self.cache.block(Some(b));
        }
    }

    pub fn sync_privacy(&mut self) {
        let given = self.privacy_given;
        let mut now = self.settings.privacy;
        if now == given {
            for s in self.sessions.values() {
                if s.messages.privacy != given {
                    now = s.messages.privacy;
                    break;
                }
                if s.screen.privacy != given {
                    now = s.screen.privacy;
                    break;
                }
            }
        }
        self.settings.privacy = now;
        self.privacy_given = now;
        // (the terminals' recorders see it at once, whatever is shown)
        self.shell_privacy
            .store(now, std::sync::atomic::Ordering::Release);
        // (the cache: never in privacy mode, never while turned off - the
        // cache itself refuses every read, write and keyring call from this
        // frame on, whatever tab shows and whichever job runs: review
        // cache-030, H1. A lock-free store: no wait on the GUI thread)
        let block = crate::cache::block_of(self.settings.cache, now);
        self.cache.block(block);
        if self.settings.cache && !self.cache_panel.was_on {
            // (turned on again: a phone forgotten this run is kept again)
            self.cache.unforget_all();
        }
        self.cache_panel.was_on = self.settings.cache;
        let not_now = block.map(|b| b.text().to_owned());
        for s in self.sessions.values_mut() {
            s.messages.privacy = now;
            s.screen.privacy = now;
            s.apps.privacy = now;
            s.shell.privacy = now;
            s.messages.cache = Some(self.cache.clone());
            s.messages.cache_not_now = not_now.clone();
            // (every phone's worker told at once, not only the one shown)
            s.messages.cache_tell();
            s.backup.cache = Some(self.cache.clone());
        }
    }

    /// The selected phone's panes' choices into the settings; saved by a
    /// worker a second after the last change.
    fn keep_settings(&mut self) {
        if let Some(s) = self
            .selected
            .as_ref()
            .and_then(|k| self.sessions.get_mut(k))
        {
            let st = &mut self.settings;
            // (a development build accepted in one tab is accepted for this
            // phone in the other: per phone, per run, never saved)
            if s.screen.accept.is_some() && s.messages.accept.is_none() {
                s.messages.accept = s.screen.accept;
            } else if s.messages.accept.is_some() && s.screen.accept.is_none() {
                s.screen.accept = s.messages.accept;
            }
            st.use_companion = s.screen.use_companion;
            // (package names and flags only: nothing typed or read)
            st.enter_sends = s.screen.enter_sends.clone();
            st.right_click_long_press = s.screen.right_click_long_press;
            st.keep_awake = s.screen.keep_awake;
            st.audio_device = s.screen.audio.device.clone();
            st.audio_volume = s.screen.audio.volume;
            st.audio_keep_playing = s.screen.audio.keep_playing;
            st.h264 = s.screen.h264;
            // (the fast mode's consent, per phone: its hash, never the serial)
            if let Some(hash) = self
                .selected
                .as_ref()
                .and_then(|k| st.consent_key(&k.serial))
            {
                let has = st.fast_consent.contains(&hash);
                if s.screen.fast_ok && !has && st.fast_consent.len() < 64 {
                    st.fast_consent.push(hash);
                } else if !s.screen.fast_ok && has {
                    st.fast_consent.retain(|h| *h != hash);
                }
            }
            st.screen_off = s.screen.screen_off.auto;
            let folder = std::path::Path::new(s.tools.folder.trim());
            if folder.is_absolute() {
                st.bugreport_folder = Some(folder.to_path_buf());
            }
            st.bugreport_delete_copy = s.tools.delete_phone_copy;
            // (privacy mode: App::sync_privacy, never one phone's pane)
            st.preview = s.files.preview_on;
            st.conflict = match s.files.conflict {
                // (kept for this session only: 012-ui L3)
                buddy_device::files::Conflict::Skip | buddy_device::files::Conflict::Overwrite => {
                    "skip"
                }
                buddy_device::files::Conflict::Newer => "newer",
                buddy_device::files::Conflict::Rename => "rename",
            }
            .into();
            st.pc_folder = Some(s.files.local_path.clone());
            st.show_hidden = s.files.show_hidden;
            if let Some(p) = &s.apps.last_pc_dir {
                st.apk_pc_folder = Some(p.clone());
            }
            if let Some(p) = &s.apps.last_phone_dir
                && let Ok(t) = std::str::from_utf8(p)
            {
                st.apk_phone_folder = Some(t.to_owned());
            }
            st.apk_recent_pc = s
                .apps
                .recent_pc
                .iter()
                .filter_map(|p| p.to_str().map(str::to_owned))
                .collect();
            st.apk_recent_phone = s
                .apps
                .recent_phone
                .iter()
                .filter_map(|p| std::str::from_utf8(p).ok().map(str::to_owned))
                .collect();
        }
        // (the Hub reads these: a change is tried at once)
        self.adb_start.set(
            self.settings.adb_autostart && self.adb_configured,
            self.settings.adb.clone().filter(|p| p.is_absolute()),
        );
        // (a save that failed is made again, also when nothing changed
        // since: a Stop or a "Turn off" must not be lost with it)
        let failed = crate::settings::save_failed();
        if self.settings != self.saved || failed {
            if self.save_due.is_none() {
                let wait = Duration::from_secs(if self.settings != self.saved { 1 } else { 5 });
                self.save_due = Some(Instant::now() + wait);
                // (a frame at the due time, even when nothing else moves:
                // 012-ui L7)
                self.jobs.repaint_after(wait);
            }
            if self.save_due.is_some_and(|t| Instant::now() >= t) {
                self.save_due = None;
                self.saved = self.settings.clone();
                let s = self.settings.clone();
                let file = self.settings_file.clone();
                self.jobs.spawn("settings", move |_| {
                    crate::settings::note_save(&crate::settings::save_to(&file, &s));
                });
            }
        }
    }

    /// The settings written now when they changed since the last save (the
    /// window closes: a short write, no frame waits for it).
    pub fn flush_settings(&mut self) {
        if self.settings != self.saved || crate::settings::save_failed() {
            self.saved = self.settings.clone();
            // (on a worker: a home folder on a hung network mount never
            // holds the close for more than half a second -
            // 012-confirmation N-I2)
            let (file, settings) = (self.settings_file.clone(), self.settings.clone());
            let (tx, rx) = crossbeam_channel::bounded(1);
            let spawned = std::thread::Builder::new()
                .name("settings-save".into())
                .spawn(move || {
                    crate::settings::note_save(&crate::settings::save_to(&file, &settings));
                    let _ = tx.send(());
                });
            if spawned.is_ok() {
                let half = std::time::Duration::from_millis(500);
                let _ = rx.recv_timeout(half); // gui-ok: once, from on_exit after the last frame
            }
        }
    }

    /// Whether a change is being written (closing asks first).
    /// A change runs that quitting would cut off: fastboot, or the system
    /// CA overlay.
    /// An SMS restore runs on one of the phones.
    fn restore_running(&self) -> bool {
        self.sessions.values().any(|s| s.backup.restoring())
    }

    /// Files in the editor not saved, and saves running (0.3.0).
    fn unsaved_edits(&self) -> (usize, usize) {
        self.sessions
            .values()
            .map(|s| s.files.unsaved())
            .fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1))
    }

    /// The first editor with unsaved bytes (or a save running), shown:
    /// its phone selected, its Files tab, its editor.
    fn show_first_unsaved(&mut self) {
        let mut keys: Vec<DeviceKey> = self.selected.iter().cloned().collect();
        keys.extend(self.sessions.keys().cloned());
        for k in keys {
            if let Some(s) = self.sessions.get_mut(&k)
                && s.files.show_first_unsaved()
            {
                s.tab = Tab::Files;
                self.selected = Some(k);
                self.selected_fb = None;
                self.multi.open = false;
                self.appearance.settings_open = false;
                self.pc_modem_shown = false;
                self.pc_fetch_shown = false;
                return;
            }
        }
    }

    pub fn busy(&self) -> bool {
        let (dirty, saving) = self.unsaved_edits();
        self.fb_panes.values().any(|p| p.busy())
            || dirty > 0
            || saving > 0
            || crate::fileedit::saving() > 0
            || self.jobs.critical() > 0
            || self.restore_running()
            || self
                .boot
                .job
                .as_ref()
                .is_some_and(|j| j.stop.is_some() || j.cancel.is_some())
    }

    /// Quit (the File menu, Ctrl+Q / ⌘Q): the window closes - or, while a
    /// change is written that quitting would cut off, the question
    /// "quit-busy" comes first, as for the window's own close button.
    pub fn request_quit(&mut self, ctx: &egui::Context) {
        if self.busy() && !self.allow_quit {
            self.quit_ask = true;
        } else {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn quit_dialog(&mut self, ctx: &egui::Context) {
        if !self.quit_ask {
            return;
        }
        let mut answer = None;
        // (an app being replaced: its own words - what quitting leaves on
        // the phone, and where the backup is; review 0.2.2 release, R-2)
        let replaces = crate::install_check::replacing();
        let (dirty, saving) = self.unsaved_edits();
        let saving = saving.max(crate::fileedit::saving());
        // (every reason, each in its own words - an editor's never hides
        // another's: review 2 M8)
        let mut what: Vec<String> = Vec::new();
        if saving > 0 {
            what.push("A file is being saved to the phone. Quitting now stops the save: the file on the phone stays whole - the old version or the new one (a hidden temporary file beside it may be left).".to_owned());
        }
        if dirty > 0 {
            what.push(format!(
                "{dirty} file(s) in the editor have changes that are not saved. Quitting drops them."
            ));
        }
        // (each by the step it is at, every one of them: L-e, C-2)
        what.extend(
            replaces
                .iter()
                .map(crate::install_check::Replacing::quit_words),
        );
        // (a replace holds a guard of its own: said above, in its words)
        if self.jobs.critical() > replaces.len() {
            what.push("The system CA change is running on the phone. Quitting now lets it finish there on its own (it undoes itself on failure), but this program can no longer tell you how it ended: wait for its result.".to_owned());
        }
        let data_job = self.boot.job.as_ref().is_some_and(|j| {
            j.what.starts_with("put back the data") || j.what.starts_with("back up ")
        });
        let boot_job = self
            .boot
            .job
            .as_ref()
            .is_some_and(|j| j.stop.is_some() || j.cancel.is_some());
        if data_job {
            what.push("An app's data is being saved or put back. Quitting now stops it: a backup is then incomplete; a restore that had not yet swapped the app's folder leaves the app's data as it was. Wait for its result to be sure.".to_owned());
        }
        if self.restore_running() {
            what.push("Messages are being restored to the phone. Quitting now stops the restore part way: the phone keeps what was written, and the companion asks the phone's user to make their messaging app the default SMS app again.".to_owned());
        }
        if self.fb_panes.values().any(|p| p.busy()) || (boot_job && !data_job) {
            what.push("A fastboot change is running. Quitting now leaves it running on its own; its journal records how it ended.".to_owned());
        }
        if what.is_empty() {
            what.push("A change is being written. Quitting now may cut it off.".to_owned());
        }
        let heading_n;
        let others = what.len() > usize::from(saving > 0) + usize::from(dirty > 0);
        let heading = if saving > 0 {
            "A file is being saved"
        } else if !replaces.is_empty() {
            if replaces.len() == 1 {
                "An app is being replaced"
            } else {
                heading_n = format!("{} apps are being replaced", replaces.len());
                heading_n.as_str()
            }
        } else if dirty > 0 && !others {
            "Changes in the editor are not saved"
        } else {
            "A change is being written"
        };
        let keep_label = if saving > 0 || dirty > 0 {
            "Back to the editor"
        } else if !replaces.is_empty() {
            "Let it finish"
        } else {
            "Keep waiting"
        };
        // (the button says what quitting does: a save is stopped)
        let quit_label = if saving > 0 {
            "Quit, stop the save"
        } else if dirty > 0 && !others {
            "Quit without saving"
        } else if !replaces.is_empty() || dirty > 0 {
            "Quit anyway"
        } else {
            "Quit, let it finish"
        };
        let what = what.join("\n\n");
        let back_to_editor = saving > 0 || dirty > 0;
        egui::Modal::new(egui::Id::unique("quit-busy")).show(ctx, |ui| {
            ui.heading(heading);
            ui.label(what);
            ui.horizontal(|ui| {
                let keep = ui.button(keep_label);
                if ui.memory(|m| m.focused().is_none()) {
                    keep.request_focus();
                }
                if keep.clicked() {
                    answer = Some(false);
                }
                if ui.button(quit_label).clicked() {
                    answer = Some(true);
                }
            });
        });
        match answer {
            Some(true) => {
                self.quit_ask = false;
                self.allow_quit = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Some(false) => {
                self.quit_ask = false;
                // (the window stays: a "Restart now" behind this close is
                // taken back - review 9, L2)
                if self.update.restart.take().is_some() {
                    log::info!("update: the restart was taken back (keep waiting)");
                }
                // ("Back to the editor": the first file not saved, shown -
                // on a phone that is gone too)
                if back_to_editor {
                    self.show_first_unsaved();
                }
            }
            None => {}
        }
    }

    fn central(&mut self, ui: &mut Ui) {
        if self.appearance.settings_open {
            appearance::settings_page(ui, self);
            return;
        }
        if self.pc_fetch_shown {
            let jobs = self.jobs.clone();
            let phone = self.selected.as_ref().and_then(|k| {
                self.sessions
                    .get(k)
                    .and_then(|s| s.acting().map(|d| (k.clone(), d.clone())))
            });
            self.play.phone_held = phone.is_none()
                && self
                    .selected
                    .as_ref()
                    .and_then(|k| self.sessions.get(k))
                    .is_some_and(|s| s.ready().is_some());
            let state_file = self.settings_file.with_file_name("fetch-play.json");
            kit::page_header(ui, fetch::TITLE, "this computer · Google Play", |_| {});
            let out = self.play.ui(
                ui,
                &jobs,
                &state_file,
                phone.as_ref().map(|(k, d)| (k, d)),
                &self.home,
            );
            if out == Some(fetch::PageOut::GoApps) {
                nav::go(self, Tab::Apps);
            }
            return;
        }
        if self.pc_modem_shown {
            let jobs = self.jobs.clone();
            let home = self.home.clone();
            kit::page_header(ui, "Serial modems", "this computer", |_| {});
            self.pc_modem.set_privacy(self.settings.privacy);
            self.pc_modem.ui_pc(ui, &jobs, &home);
            return;
        }
        if let Some(k) = self.selected_fb.clone() {
            if let (Some(p), Some(fbt)) = (self.fb_panes.get_mut(&k), self.fastboot.clone()) {
                if self.nav.fb_info {
                    kit::page_header(ui, "Bootloader info", "fastboot getvar all", |_| {});
                    p.info_ui(ui, &self.jobs, &fbt);
                    return;
                }
                kit::page_header(ui, "Fastboot", "the bootloader's own mode", |_| {});
                self.boot.fastboot_section(ui, &self.jobs, &fbt, p);
                p.ui(ui, &self.jobs, &fbt);
                journals(ui, &self.journals);
                return;
            }
            self.selected_fb = None;
        }
        let Some(key) = self.selected.clone().filter(|_| !self.multi.open) else {
            nav::all_phones(self, ui);
            return;
        };
        let jobs = self.jobs.clone();
        let mut ask = None;
        // (the connected phones, named and coloured: an install's targets,
        // the Files tab's other pane)
        let phones = self.tags();
        let colour = self.colours.get(&key).copied().unwrap_or(0);
        let several = phones.len() > 1;
        let mut outs: Vec<files::FilesOut> = Vec::new();
        let up_row = self.settings.show_up_row;
        let journal = crate::switches::journal_path(&self.settings_file);
        let settings_file = self.settings_file.clone();
        // (one privacy switch for every phone: taken from the pane that
        // changed it, given to the one shown now)
        self.sync_privacy();
        let send_check_known = self.settings.send_check_known;
        let enter_sends = self.settings.enter_sends_sms;
        let phone_hash = crate::logfile::serial(&key.serial);
        // (over a connection that is not encrypted a tab with private data
        // asks first, once per phone and session - review net-1 N3)
        let gate = wifi::gate(self, &key.serial);
        let plain_ask = gate != wifi::Gate::Open;
        let plain_now = wifi::security(self, &key.serial).plain();
        let pinned = wifi::pinned_fingerprint(self, &key.serial);
        let companion_paired = wifi::companion_paired(self, &key.serial);
        let over_adb = self
            .sessions
            .get(&key)
            .is_some_and(|s| wifi::over_adb_mark(self, &key.serial, s.tab));
        let relay_words = relay::words_for(self, &key.serial);
        let relay_serial = relay::is_relay_serial(self, &key.serial);
        let sealed_page = wifi::security(self, &key.serial) == crate::linksec::Security::Sealed;
        let phone = relay::phone_of(self, &key.serial);
        let mut open_setup = false;
        let relay_up = relay::up_for(self, &key.serial);
        let Some(s) = self.sessions.get_mut(&key) else {
            return;
        };
        // the page's header: its title, the phone (and its colour among
        // several, never alone: the name beside it), the page's tools
        let context = nav::phone_name(&s.entry.model, &s.entry.serial);
        let ready = s.ready().is_some();
        let tab = s.tab;
        let mut msg_out = None;
        kit::page_header_dot(ui, tab.label(), &context, several.then_some(colour), |ui| {
            if ready && tab == Tab::Messages {
                msg_out = s.messages.header_tools(ui);
            }
        });
        if tab == Tab::Companion {
            open_setup |= relay::card(ui, &relay_words);
        }
        if sealed_page {
            ui.horizontal_wrapped(|ui| {
                kit::chip(ui, kit::Chip::Ok, crate::linksec::SEALED_CHIP)
                    .on_hover_text(crate::linksec::SEALED_HOVER);
                ui.label(RichText::new(&context).small().weak());
            });
        }
        if open_setup {
            self.relay.setup = Some(key.serial.clone());
        }
        if !s.present {
            if relay_serial {
                relay::down_page(self, ui, &key.serial);
                return;
            }
            let state = crate::nextstep::PhoneState::Gone {
                wireless: crate::wifi::is_wireless(&key.serial),
            };
            Self::state_banner(ui, kit::Banner::Bad, &state, &key.serial, &mut self.wifi);
            s.files.kept_editors_ui(ui, &jobs, &key);
        } else if !s.entry.state.usable() && s.entry.state != buddy_adb::DeviceState::Sideload {
            let state = crate::nextstep::PhoneState::Unusable(s.entry.state.label().to_owned());
            Self::state_banner(ui, kit::Banner::Warn, &state, &key.serial, &mut self.wifi);
        }
        if let Some(e) = &s.open_error {
            if kit::banner(
                ui,
                kit::Banner::Bad,
                &format!("Could not open the phone: {e}"),
                &["Try again"],
                false,
            )
            .is_some()
            {
                s.open_error = None;
            }
            return;
        }
        if s.present && s.entry.state == buddy_adb::DeviceState::Sideload {
            self.boot.sideload_view(ui, &jobs, &self.adb, &s.entry);
            return;
        }
        let Some(dev) = s.ready().cloned() else {
            if s.opening {
                kit::spinner(ui, None, "Opening the phone…");
            }
            return;
        };
        // (Messages go through the companion: the Messages worker's own
        // session proved the key and is sealed - this session's word, not
        // another's on the same transport - and needs no word from the
        // user for what it carries. What the tab still does over ADB itself
        // - the Google Messages database, the open-on-the-phone fallback -
        // is held by the workers' gate, crate::linkgate: review net-2 R4.3)
        let sealed = s.tab == Tab::Messages
            && gate == wifi::Gate::Plain
            && s.messages
                .handle
                .as_ref()
                .is_some_and(|h| h.sealed.load(std::sync::atomic::Ordering::SeqCst));
        // (the Companion tab stays open over an encrypted connection nobody
        // verified: pairing the key there IS the proof, and its channel
        // proves the key - a card in front of it would be a dead end)
        // (the same over a plaintext link, where it is the ONLY way to an
        // encrypted connection: pairing is protected by the committed number
        // - review net-8 R8-2)
        let pairing_way =
            matches!(gate, wifi::Gate::Unverified | wifi::Gate::Plain) && s.tab == Tab::Companion;
        // (what the proven key opens without an answer: the page that goes
        // through the companion's channel - review net-9 R9-2)
        let on_the_key = wifi::open_on_the_key(s.tab, companion_paired);
        if plain_ask && wifi::tab_is_private(s.tab) && !sealed && !pairing_way && !on_the_key {
            let claim = s
                .identity
                .as_ref()
                .map(|i| (s.entry.model.replace('_', " "), i.serialno.clone()));
            let tab = s.tab;
            let answer = wifi::plain_card(
                ui,
                tab,
                gate,
                claim.as_ref().map(|(m, s)| (m.as_str(), s.as_str())),
                pinned.as_deref(),
                wifi::CardFacts {
                    server_named: buddy_adb::wifi::guid_of_serial(&key.serial).is_some(),
                    companion_proved: companion_paired,
                    backup_waits: s.backup.waits_for_answer(),
                    beside: self.relay.is_beside(&key.serial),
                },
            );
            match answer {
                Some(wifi::CardAnswer::Continue) => wifi::acknowledge(self, &key.serial),
                Some(wifi::CardAnswer::PairKey) => {
                    if let Some(s) = self.sessions.get_mut(&key) {
                        s.tab = Tab::Companion;
                    }
                }
                Some(wifi::CardAnswer::Setup) => self.relay.setup = Some(key.serial.clone()),
                Some(wifi::CardAnswer::Sealed) => {
                    match phone.as_deref().and_then(|p| relay::sealed_key(self, p)) {
                        Some(k) => {
                            if let Some(s) = self.sessions.get_mut(&k) {
                                s.tab = tab;
                                self.selected = Some(k);
                            }
                        }
                        None => self.relay.setup = Some(key.serial.clone()),
                    }
                }
                None => {}
            }
            return;
        }
        if let Some(o) = msg_out {
            s.messages.header_action(o, &jobs, &key, &dev);
        }
        s.messages.send_check_known = send_check_known;
        s.messages.enter_sends = enter_sends;
        s.messages.phone_hash = phone_hash;
        let identity = s.identity.clone();
        // the companion missing or older: offered to install (SPEC 2.2: not
        // on a phone whose serial another device shares)
        let missing = match s.tab {
            Tab::Screen => s.screen.companion.clone(),
            Tab::Messages => s.messages.companion.clone(),
            _ => None,
        };
        if let Some(why) = missing {
            let twin = buddy_adb::devices::duplicate_serials(&self.devices).contains(&key.serial);
            let choice = companion::card(
                ui,
                companion::Card {
                    why: &why,
                    bundled: self.companion_bundle.as_deref(),
                    busy: self.companion_busy.contains(&key),
                    result: self.companion_results.get(&key),
                    twin,
                },
            );
            match choice {
                Some(companion::Choice::Install(from))
                    if !twin && !self.companion_busy.contains(&key) =>
                {
                    self.companion_busy.insert(key.clone());
                    self.companion_results.remove(&key);
                    ops::companion_install(&jobs, key.clone(), dev.clone(), from);
                }
                Some(companion::Choice::Again) => {
                    self.companion_results.remove(&key);
                    s.screen.companion = None;
                    s.messages.companion = None;
                    if s.screen.link.is_some() {
                        s.screen.stop();
                        s.screen.use_companion = true;
                        s.screen.start(&jobs, &key, &dev);
                    }
                    if s.messages.handle.is_some() {
                        s.messages.stop();
                        s.messages.start(&jobs, &key, &dev);
                    }
                }
                _ => {}
            }
        }
        // (a page that still runs over adb on a network connection says so,
        // the same on every such page - review net-8 R8-5)
        if over_adb {
            match wifi::over_adb_strip(ui, s.tab, companion_paired, plain_ask, sealed_page) {
                Some(wifi::CardAnswer::PairKey) => s.tab = Tab::Companion,
                Some(wifi::CardAnswer::Continue) => self.wifi.ack_requests.push(key.serial.clone()),
                Some(wifi::CardAnswer::Setup | wifi::CardAnswer::Sealed) | None => {}
            }
        }
        // (a page whose adb part is shut: its worker half and its buttons
        // follow the same answer - review net-9 R9-3)
        s.messages.adb_open = !plain_ask;
        s.messages.over_adb = over_adb;
        // (the radio is read only while the tab is shown)
        if s.tab != Tab::Modem {
            s.modem.pause();
        }
        let twin_now = buddy_adb::devices::duplicate_serials(&self.devices).contains(&key.serial);
        match s.tab {
            Tab::Screen => {
                s.unlock.buttons(ui, &jobs, &key, &dev);
                s.views.launcher(ui, &jobs, &key, &dev, &s.apps.list);
                s.screen.ui(ui, &jobs, &key, &dev, &s.files.local_path);
                if std::mem::take(&mut s.screen.goto_companion) {
                    s.tab = Tab::Companion;
                }
                // (its strip can turn privacy mode off: MR-M4 - taken by
                // App::sync_privacy for every phone)
            }
            Tab::Messages => s.messages.ui(ui, &jobs, &key, &dev, &mut self.settings),
            Tab::Clipboard => {
                let trust = s.screen.use_companion.then(|| s.trust());
                let cx = clipboard::PageCtx {
                    jobs: &jobs,
                    dev: &dev,
                    serial: &key.serial,
                    trust,
                    privacy: s.messages.privacy,
                    folder: &s.files.local_path,
                };
                if clipboard::page(ui, &mut s.clip, &mut self.clip, &cx).goto_companion {
                    s.tab = Tab::Companion;
                }
            }
            Tab::Network => s.network.ui(ui, &jobs, &key, &dev),
            Tab::Modem => {
                let trust = s
                    .screen
                    .use_companion
                    .then_some(buddy_companion::setup::Trust {
                        allow_unpinned: s.screen.allow_unpinned,
                        allow_debug: false,
                        accept: s.screen.accept,
                    });
                s.modem.set_privacy(s.messages.privacy);
                s.modem.auto_connect = self.settings.at_autoconnect;
                s.modem.auto_answer = self.settings.at_auto_answer(&key.serial);
                s.modem.ui(
                    ui,
                    &jobs,
                    &key,
                    &dev,
                    s.generation,
                    &s.files.local_path,
                    twin_now,
                    trust,
                );
                self.settings.at_autoconnect = s.modem.auto_connect;
                if let Some(a) = s.modem.auto_answer
                    && self.settings.at_auto_answer(&key.serial) != Some(a)
                {
                    self.settings.set_at_auto_answer(&key.serial, a);
                }
                if std::mem::take(&mut s.modem.want_serial) {
                    self.pc_modem_shown = true;
                    self.pc_fetch_shown = false;
                }
            }
            Tab::Certs => s.certs.ui(ui, &jobs, &key, &dev, &mut ask),
            Tab::Files => {
                s.files.up_row = up_row;
                s.files
                    .ui(ui, &jobs, &key, &dev, &mut ask, &phones, &mut outs)
            }
            Tab::Apps => {
                s.apps
                    .ui(ui, &jobs, &key, &dev, &s.files.local_path, &mut ask);
                if std::mem::take(&mut s.apps.want_fetch) {
                    self.pc_fetch_shown = true;
                    self.pc_modem_shown = false;
                }
                // "App shell (run-as)": the Shell tab, a terminal as that app
                if let Some(pkg) = s.apps.shell_for.take() {
                    s.shell.open_app = Some(pkg);
                    s.shell.mode = shell::Mode::Terminal;
                    s.tab = Tab::Shell;
                }
            }
            Tab::Logcat => s.logcat.ui(ui, &jobs, &key, &dev, &s.files.local_path),
            Tab::Shell => {
                let phone = nav::phone_name(&s.entry.model, &key.serial);
                let colour =
                    crate::theme::phone_colour(self.colours.get(&key).copied().unwrap_or(0));
                // the saved history's key: the phone's identity (as the
                // reconnect check has it) with this installation's salt
                if self.settings.shell_history_salt.is_empty() {
                    self.settings.shell_history_salt = crate::term_session::new_salt();
                }
                let history_key = crate::term_session::history_key(
                    &self.settings.shell_history_salt,
                    s.identity
                        .as_ref()
                        .map_or(key.serial.as_str(), |i| i.serialno.as_str()),
                    s.identity.as_ref().map_or("", |i| i.fingerprint.as_str()),
                    dev.android_id.as_deref(),
                );
                let mut cx = shell::Cx {
                    settings: &mut self.settings,
                    settings_file: &self.settings_file,
                    phone,
                    colour,
                    pc_folder: &s.files.local_path,
                    history_key,
                    privacy: self.shell_privacy.clone(),
                };
                s.shell.ui(ui, &jobs, &key, &dev, &mut cx)
            }
            Tab::Companion => {
                let trust = s.trust();
                let twin =
                    buddy_adb::devices::duplicate_serials(&self.devices).contains(&key.serial);
                let mut v = companion_view(
                    &s.screen,
                    &s.messages,
                    self.companion_bundle.as_deref(),
                    self.companion_busy.contains(&key),
                    self.companion_results.get(&key),
                    twin,
                    trust,
                );
                v.over_relay =
                    buddy_adb::gate::relay(&key.serial) == Some(buddy_adb::gate::Relay::Sealed);
                v.update_to = match self.companion_update.decision(&key) {
                    Some(crate::companion_update::Decision::Update { to, .. }) => Some(to),
                    _ => None,
                };
                // the companion's pinned key (review net-1 N4)
                let hw = s.identity.as_ref().map(|i| i.serialno.clone());
                v.pinned = hw
                    .as_ref()
                    .and_then(|h| self.settings.companion_pins.get(h))
                    .and_then(|p| buddy_companion::secure::PublicKey::from_pin_string(p))
                    .map(|k| k.fingerprint());
                v.authenticated = buddy_companion::secure::authenticated(&key.serial).is_some();
                v.plain = plain_now;
                v.adb_open = !plain_ask;
                v.key = crate::companion_key::get();
                crate::companion_key::ensure(&jobs);
                // companion updates from this computer (src/companion_update.rs)
                let idle =
                    companion_update::idle(s, self.companion_busy.contains(&key)) && !relay_up;
                match (!plain_ask)
                    .then(|| {
                        companion_update::section(
                            ui,
                            &self.companion_update,
                            &mut self.settings,
                            &key,
                            idle,
                        )
                    })
                    .flatten()
                {
                    Some(companion_update::Out::Check) => companion_update::start_check(
                        &mut self.companion_update,
                        &jobs,
                        &mut self.settings,
                        true,
                    ),
                    // (not only when idle: the click is the yes - the
                    // section's note; but never beside an install of the
                    // companion from this tab that still runs: two would
                    // race - review 0.2.2 release, L-9)
                    Some(companion_update::Out::Update) if !self.companion_busy.contains(&key) => {
                        companion_update::start_install(
                            &mut self.companion_update,
                            &jobs,
                            &key,
                            &dev,
                            false,
                        )
                    }
                    Some(companion_update::Out::Update) => {
                        s.notice = Some((
                            "The companion is being installed from this tab: update when that has ended.".into(),
                            true,
                        ));
                    }
                    _ => {}
                }
                ui.separator();
                match s.companion.ui(ui, &jobs, &key, &dev, &v, &mut ask) {
                    Some(companion_tab::Out::Install(from))
                        if !twin && !self.companion_busy.contains(&key) =>
                    {
                        self.companion_busy.insert(key.clone());
                        self.companion_results.remove(&key);
                        ops::companion_install(&jobs, key.clone(), dev.clone(), from);
                    }
                    Some(companion_tab::Out::AllowAdb) => {
                        self.wifi.ack_requests.push(key.serial.clone())
                    }
                    Some(companion_tab::Out::Accept(d)) => {
                        // (as the Screen tab's button: this build, this
                        // phone, this run - never saved)
                        s.screen.accept = Some(d);
                        s.messages.accept = Some(d);
                        s.companion.hello = None;
                        s.companion.stale = true;
                    }
                    _ => {}
                }
            }
            Tab::Info => {
                // the companion in one line, and the way to its tab
                let trust = s.trust();
                s.companion.ensure(&jobs, &key, &dev, trust);
                let v = companion_view(&s.screen, &s.messages, None, false, None, false, trust);
                let (line, warn) = s.companion.summary(&v);
                let mut go = false;
                ui.horizontal_wrapped(|ui| {
                    if warn {
                        ui.colored_label(crate::theme::palette(ui.ctx()).warn, line);
                    } else {
                        ui.label(line);
                    }
                    go = ui.link("Companion tab →").clicked();
                });
                s.unlock.buttons(ui, &jobs, &key, &dev);
                ui.separator();
                s.info
                    .ui(ui, &jobs, &key, &dev, &s.files.local_path, &mut ask);
                if go {
                    s.tab = Tab::Companion;
                }
            }
            Tab::Tools => s
                .tools
                .ui(ui, &jobs, &key, &dev, &journal, &s.files.local_path),
            Tab::Boot => self.boot.adb_tab(
                ui,
                &jobs,
                &key,
                &dev,
                &s.entry,
                &s.files.local_path,
                &mut ask,
            ),
            Tab::Backup => {
                let cx = backup::Ctx {
                    privacy: s.messages.privacy,
                    trust: backup::trust_of(&s.messages),
                    pc_folder: &s.files.local_path,
                };
                s.backup.ui(ui, &jobs, &key, &dev, cx)
            }
            Tab::Health => s.health.ui(ui, &jobs, &key, &dev, &settings_file, &mut ask),
        }
        if let Some(t) = self.boot.open_tab.take() {
            s.tab = t;
        }
        let _ = identity;
        // a folder of the Health tab's storage scan, opened in Files
        if let Some(p) = s.health.open_folder.take() {
            s.tab = Tab::Files;
            s.files.open_phone_folder(&jobs, &key, &dev, &p);
        }
        // (the unlock dialog, whichever tab opened it)
        let failed = self.unlock_failed.get(&key.serial).copied().unwrap_or(0);
        // (privacy mode hides a drawn pattern: review 0.2.0 privacy I3)
        s.unlock.privacy = s.messages.privacy;
        s.unlock.dialog(ui.ctx(), &jobs, &key, &dev, failed);
        if let Some(parts) = ask {
            self.open_ask(&key, parts);
        }
        for o in outs {
            match o {
                files::FilesOut::Install { target, src } => self.install_on(&key, &target, src),
            }
        }
    }

    /// A question about the phone `key` (gate B): its identity read now.
    /// (SPEC 2.2, review 2 N-L2: a phone whose serial another device
    /// shares gets no destructive action - a reboot is not one.)
    pub fn open_ask(&mut self, key: &DeviceKey, parts: (String, String, String, AskAction)) {
        let (title, body, confirm, action) = parts;
        // (the modes that have no network - the bootloader, fastbootd,
        // recovery, sideload - are reached by cable only: a phone on the
        // network leaves it there, and nothing could bring it back)
        if let AskAction::Reboot(t) = &action
            && !matches!(t, RebootTarget::System)
            && let Some(why) = crate::netlink::usb_only(&key.serial, "restarting into this mode")
        {
            if let Some(s) = self.sessions.get_mut(key) {
                s.notice = Some((why, true));
            }
            return;
        }
        let dups = buddy_adb::devices::duplicate_serials(&self.devices);
        let twin = dups.contains(&key.serial);
        // the further phones it acts on (a move between two phones, a
        // delete on the left pane's): each must be ready, none a twin - the
        // twin rules hold for every phone a change loses data on
        let others: Vec<DeviceKey> = match &action {
            AskAction::Move(job) => job.others(),
            AskAction::DeleteOther(o, _) => vec![o.key.clone()],
            _ => Vec::new(),
        };
        let mut more = Vec::new();
        for k in &others {
            let ready = self
                .sessions
                .get(k)
                .and_then(|o| Some((o.ready().cloned()?, o.generation)));
            let why = if dups.contains(&k.serial) {
                Some(
                    "Another device has that phone's serial: changes that lose data are off until only one is attached.".to_owned(),
                )
            } else if ready.is_none() {
                Some(format!("{} Nothing was done.", self.state_words(k)))
            } else {
                None
            };
            if let Some(why) = why {
                if let Some(s) = self.sessions.get_mut(key) {
                    s.notice = Some((why, true));
                }
                return;
            }
            let (dev, generation) = ready.expect("checked");
            let t = self.tags().into_iter().find(|t| &t.key == k);
            more.push((
                AskPhone {
                    key: k.clone(),
                    generation,
                    name: t.as_ref().map(|t| t.name()).unwrap_or_default(),
                    colour: t.map(|t| t.colour).unwrap_or(0),
                    identity: None,
                },
                dev,
            ));
        }
        let unready = self.state_words(key);
        let Some(s) = self.sessions.get_mut(key) else {
            return;
        };
        if twin && !matches!(action, AskAction::Reboot(_)) {
            s.notice = Some((
                "Another device has this phone's serial: changes that lose data are off until only one is attached.".into(),
                true,
            ));
            return;
        }
        let Some(dev) = s.acting().cloned() else {
            s.notice = Some((format!("{unready} Nothing was done."), true));
            return;
        };
        if s.identity.is_none() {
            return;
        }
        let typed_needed = match &action {
            AskAction::SystemCa(_) => true,
            AskAction::Boot(a) => a.typed(),
            _ => false,
        };
        self.ask_seq += 1;
        let seq = self.ask_seq;
        // the phone as it is now, not as it was when it was opened
        let needs_identity = !matches!(action, AskAction::Reboot(_));
        if needs_identity {
            ops::ask_identity(&self.jobs, key.clone(), dev, seq);
        }
        let generation = s.generation;
        for (m, d) in &more {
            ops::ask_identity(&self.jobs, m.key.clone(), d.clone(), seq);
        }
        self.ask = Some(Ask {
            key: key.clone(),
            generation,
            title,
            body,
            confirm,
            action,
            typed_needed,
            typed: String::new(),
            identity: None,
            seq,
            more: more.into_iter().map(|(m, _)| m).collect(),
            armed: false,
            arm_at: None,
            press_at: None,
            key_at: None,
            keyed_at: None,
        });
    }

    /// An action on every checked phone (the several-phones view): run at
    /// once, or - what loses data or interrupts - asked first, once, the
    /// question naming every phone and reading each one's identity. A
    /// phone whose serial another has gets nothing that loses data (its
    /// row says so); a phone not ready gets a row that says that.
    pub fn multi_run(&mut self, act: crate::multi::MultiAct) {
        let tags = self.tags();
        let picked: Vec<phones::PhoneTag> = tags
            .into_iter()
            .filter(|t| self.multi.checked.contains(&t.key))
            .collect();
        if picked.is_empty() {
            self.multi.note = Some("No phone is checked: check them in the list.".into());
            return;
        }
        // (a phone on a connection that is not encrypted has not been
        // accepted for this session: what is installed, copied or shown from
        // it would cross the network in the clear - review net-1 N3)
        let plain: std::collections::HashSet<String> = picked
            .iter()
            .filter(|t| wifi::needs_plain_ack(self, &t.key.serial))
            .map(|t| t.key.serial.clone())
            .collect();
        // (the rows that do not run, and why)
        let refused = |t: &phones::PhoneTag| -> Option<String> {
            // (a restart is allowed for a phone that waits for its answer:
            // it carries no private data)
            if let Some(m) = t.why_not_ready()
                && !(plain.contains(&t.key.serial)
                    && t.state == crate::nextstep::PhoneState::WaitingForAnswer
                    && matches!(act, crate::multi::MultiAct::Reboot(_)))
            {
                // (the state's words and its first instruction: a phone
                // that waits for its answer says where to give it)
                let step = m
                    .steps()
                    .into_iter()
                    .find_map(|s| match s {
                        crate::nextstep::Step::Say(t) => Some(t),
                        crate::nextstep::Step::Do(_) => None,
                    })
                    .unwrap_or_default();
                Some(format!("{} {step} Nothing was done.", m.text()))
            } else if t.twin && act.loses_data() {
                Some("same serial twice: nothing that loses data runs on it (twin rules)".into())
            } else {
                None
            }
        };
        if act.gated() {
            let go: Vec<&phones::PhoneTag> =
                picked.iter().filter(|t| refused(t).is_none()).collect();
            let Some(first) = go.first() else {
                self.multi.note =
                    Some("None of the checked phones can take this: nothing was done.".into());
                return;
            };
            let names: Vec<String> = picked.iter().map(|t| t.name()).collect();
            let body = format!(
                "{} on {} phone(s)? Each phone is checked again right before.{}\n\n{}",
                act.label(),
                go.len(),
                if go.len() < picked.len() {
                    format!(
                        " {} of the checked phones are left out (each one's row says why and what to do, or it is a twin).",
                        picked.len() - go.len()
                    )
                } else {
                    String::new()
                },
                names.join("\n")
            );
            self.ask_seq += 1;
            let seq = self.ask_seq;
            let mut more = Vec::new();
            for t in go.iter().skip(1) {
                let Some(s) = self.sessions.get(&t.key) else {
                    continue;
                };
                if let Some(d) = s.ready() {
                    ops::ask_identity(&self.jobs, t.key.clone(), d.clone(), seq);
                }
                more.push(AskPhone {
                    key: t.key.clone(),
                    generation: s.generation,
                    name: t.name(),
                    colour: t.colour,
                    identity: None,
                });
            }
            let Some(s) = self.sessions.get(&first.key) else {
                return;
            };
            if let Some(d) = s.ready() {
                ops::ask_identity(&self.jobs, first.key.clone(), d.clone(), seq);
            }
            self.ask = Some(Ask {
                key: first.key.clone(),
                generation: s.generation,
                title: format!("{} - several phones", act.label()),
                body,
                confirm: match act {
                    crate::multi::MultiAct::Reboot(_) => "Restart them".into(),
                    _ => "Go ahead".into(),
                },
                action: AskAction::Multi(act),
                typed_needed: false,
                typed: String::new(),
                identity: None,
                seq,
                more,
                armed: false,
                arm_at: None,
                press_at: None,
                key_at: None,
                keyed_at: None,
            });
            return;
        }
        let rows: Vec<_> = picked
            .iter()
            .map(|t| (t.key.clone(), t.colour, t.name(), refused(t).map(Err)))
            .collect();
        let (run, go) = self.multi.start_run(act.label(), rows);
        for (k, cancel) in go {
            if let Some(dev) = self.sessions.get(&k).and_then(|s| s.acting().cloned()) {
                crate::multi::start(&self.jobs, run, k, dev, None, act.clone(), cancel);
            }
        }
    }

    /// Installs APKs on the phone `target` (the Files tab's "Install on
    /// Android"): as that phone's Apps tab does - its "replace" and its
    /// "allow older version" (asked first, gate B).
    pub fn install_on(&mut self, from: &DeviceKey, target: &DeviceKey, src: ops::ApkSource) {
        let jobs = self.jobs.clone();
        let unready = self.state_words(target);
        let Some(t) = self.sessions.get_mut(target) else {
            return;
        };
        let Some(dev) = t.acting().cloned() else {
            if let Some(s) = self.sessions.get_mut(from) {
                s.notice = Some((format!("{unready} Nothing was installed."), true));
            }
            return;
        };
        let n = src.count();
        match t.apps.install_src(&jobs, target, &dev, src) {
            Some(parts) => self.open_ask(target, parts),
            None => {
                let name = if t.entry.model.is_empty() {
                    target.serial.clone()
                } else {
                    t.entry.model.replace('_', " ")
                };
                t.notice = Some((format!("Installing {n} APK(s)…"), false));
                if from != target
                    && let Some(s) = self.sessions.get_mut(from)
                {
                    s.notice = Some((
                        format!(
                            "Installing {n} APK(s) on {name}: its result is shown with that phone."
                        ),
                        false,
                    ));
                }
            }
        }
    }

    /// The picked apps read for an uninstall of several: its question, on
    /// the phone they were read on (another phone's apps are never in it).
    fn uninstall_plan_read(
        &mut self,
        key: DeviceKey,
        seq: u64,
        result: Result<crate::appbatch::UninstallPlan, String>,
    ) {
        let others = self
            .sessions
            .iter()
            .filter(|(k, o)| **k != key && o.device.is_some())
            .count();
        let Some(s) = self.sessions.get_mut(&key) else {
            return;
        };
        if !s.apps.plan_arrived(seq) {
            return;
        }
        let plan = match result {
            Ok(p) => p,
            Err(e) => {
                s.notice = Some((format!("Uninstall: {e}"), true));
                return;
            }
        };
        if self.ask.is_some() {
            s.notice = Some((
                "Another question is open: answer it, then uninstall again.".into(),
                true,
            ));
            return;
        }
        let phone = format!(
            "{} ({})",
            if s.entry.model.is_empty() {
                "the phone".to_owned()
            } else {
                s.entry.model.replace('_', " ")
            },
            s.entry.serial
        );
        let to = s.files.local_path.clone();
        self.open_ask(
            &key,
            apps::uninstall_many_question(plan, to, &phone, others),
        );
    }

    /// The next held install's question, when no question is open (0.2.2).
    /// One whose phone can't be asked now is said, never dropped unsaid.
    pub fn next_install_question(&mut self) {
        // (a phone's count starts again once none of its questions waits)
        let open = self.ask.as_ref().map(|a| a.key.clone());
        let queued = &self.install_questions;
        self.install_shown
            .retain(|k, _| open.as_ref() == Some(k) || queued.iter().any(|(q, _)| q == k));
        while self.ask.is_none() {
            let Some((key, held)) = self.install_questions.pop_front() else {
                return;
            };
            let waiting = self
                .install_questions
                .iter()
                .filter(|(k, _)| *k == key)
                .count();
            let Some(s) = self.sessions.get(&key) else {
                // (the phone is gone: nothing to say it on)
                log::info!("install: a held install dropped, its phone is gone");
                continue;
            };
            let pkg = held.package().to_owned();
            let to = s.files.local_path.clone();
            let before = s.notice.clone();
            // (which one of the run: "2 of 3" - the next question never
            // looks like the one just answered)
            let shown = self.install_shown.entry(key.clone()).or_insert(0);
            *shown += 1;
            let number = (*shown, *shown + waiting);
            self.open_ask(&key, apps::replace_question(held, to, waiting, number));
            if self.ask.is_none()
                && let Some(s) = self.sessions.get_mut(&key)
            {
                // (open_ask said why where it says: not ready, a twin)
                let why = s
                    .notice
                    .as_ref()
                    .filter(|n| n.1 && s.notice != before)
                    .map(|n| n.0.clone())
                    .unwrap_or_else(|| "the phone is not checked yet - install it again.".into());
                s.notice = Some((format!("{pkg} was not installed: {why}"), true));
            }
        }
    }

    /// The gate-B question: names the phone and the thing, Cancel first.
    fn ask_dialog(&mut self, ctx: &egui::Context) {
        let Some(ask) = &mut self.ask else { return };
        let Some(s) = self.sessions.get(&ask.key) else {
            self.ask = None;
            return;
        };
        let mut answer: Option<bool> = None;
        let phone = format!(
            "{} ({})",
            if s.entry.model.is_empty() {
                "phone"
            } else {
                &s.entry.model
            },
            s.entry.serial
        );
        let first_colour = self.colours.get(&ask.key).copied().unwrap_or(0);
        let pal = crate::theme::palette(ctx);
        // (the dangerous-action gate, DESIGN.md 3: a bad edge, the
        // consequences, the typed serial; every other question a dialog
        // of its own - Cancel has the focus where it can't be undone)
        let danger = ask.typed_needed;
        // (a held install's question, and an uninstall's of apps: its
        // confirm arms after a dwell - review 0.2.2 H-1)
        let dwell = matches!(
            ask.action,
            AskAction::ReplaceInstall(_) | AskAction::UninstallMany(_)
        );
        let destructive = match &ask.action {
            AskAction::Reboot(_) => false,
            AskAction::ReplaceInstall(r) => r.choice.destructive(),
            _ => true,
        };
        let mut skip_all = false;
        let frame = egui::Frame::new()
            .fill(pal.raised)
            .stroke(egui::Stroke::new(
                if danger { 2.0 } else { 1.0 },
                if danger { pal.bad } else { pal.rule_strong },
            ))
            .corner_radius(10)
            .inner_margin(egui::Margin::symmetric(24, 16));
        let modal = egui::Modal::new(egui::Id::unique("ask"))
            .backdrop_color(pal.scrim)
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_max_width(520.0);
                ui.horizontal(|ui| {
                    if danger {
                        kit::icon_sized(ui, kit::Icon::Alert, 20.0, pal.bad);
                    }
                    ui.label(
                        kit::medium(&ask.title)
                            .text_style(egui::TextStyle::Heading)
                            .color(pal.ink),
                    );
                });
                ui.add_space(4.0);
                if ask.more.is_empty() {
                    ui.horizontal(|ui| {
                        ui.label(kit::secondary(ui, "Phone:"));
                        ui.label(kit::measured(&phone));
                    });
                } else {
                    // every phone it acts on: its colour, name, serial and
                    // transport, and whether it was checked (no ambiguity)
                    ui.label(kit::secondary(ui, "Phones:"));
                    let line = |ui: &mut Ui, c: usize, text: String, checked: bool| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("●").color(crate::theme::phone_colour(c)));
                            ui.label(kit::measured(text));
                            ui.label(
                                RichText::new(if checked { "checked" } else { "checking…" })
                                    .small()
                                    .weak(),
                            );
                        });
                    };
                    let tid = |k: &DeviceKey| {
                        k.transport_id
                            .map(|t| t.to_string())
                            .unwrap_or_else(|| "-".into())
                    };
                    line(
                        ui,
                        first_colour,
                        format!("{phone} · transport {}", tid(&ask.key)),
                        ask.identity.is_some(),
                    );
                    for m in &ask.more {
                        line(
                            ui,
                            m.colour,
                            format!("{} ({}) · transport {}", m.name, m.key.serial, tid(&m.key)),
                            m.identity.is_some(),
                        );
                    }
                }
                ui.add_space(8.0);
                ui.add(egui::Label::new(RichText::new(&ask.body).color(pal.ink)).wrap());
                // (the question's own controls take nothing until its
                // confirm is armed: a stray press of a double click on the
                // question before never changes this one's choice, backup
                // or system-app tick - review 0.2.2 final, N-3)
                let gated = ask.armed || !dwell;
                if let AskAction::ReplaceInstall(r) = &mut ask.action {
                    ui.add_enabled_ui(gated, |ui| apps::replace_controls(ui, r));
                    ask.confirm = r.confirm().to_owned();
                }
                if let AskAction::UninstallMany(r) = &mut ask.action {
                    ui.add_enabled_ui(gated, |ui| apps::uninstall_many_controls(ui, r));
                    ask.confirm = r.confirm();
                    ask.title = r.title();
                }
                if ask.typed_needed {
                    ui.add_space(8.0);
                    gate_banner(ui, "Type the phone's serial to go ahead:");
                    ui.add_space(4.0);
                    let id = egui::Id::unique(("ask-typed", ask.seq));
                    // (paste is off in this field: the serial is typed, read
                    // off the phone or its box - never pasted from elsewhere)
                    if ui.memory(|m| m.has_focus(id)) {
                        ui.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Paste(_))));
                    }
                    let r = ui.add(
                        egui::TextEdit::singleline(&mut ask.typed)
                            .id(id)
                            .font(egui::TextStyle::Monospace)
                            .hint_text(&s.entry.serial)
                            .desired_width(320.0),
                    );
                    if ui.memory(|m| m.focused().is_none()) {
                        r.request_focus();
                    }
                    let wrong = !ask.typed.is_empty()
                        && ask.typed != s.entry.serial
                        && !s.entry.serial.starts_with(ask.typed.as_str());
                    if wrong {
                        ui.label(
                            RichText::new("That is not this phone's serial: nothing will be done.")
                                .color(pal.bad),
                        );
                    }
                }
                ui.add_space(12.0);
                let typed_ok = !ask.typed_needed || ask.typed == s.entry.serial;
                let checked = (ask.identity.is_some()
                    || matches!(ask.action, AskAction::Reboot(_)))
                    && ask.more.iter().all(|m| m.identity.is_some());
                if !checked {
                    kit::spinner(ui, None, "Checking the phone…");
                }
                // (a held install's confirm: armed after a dwell, for a
                // press that began after it - review 0.2.2 H-1)
                let (now, pressed, key_down, keyed) = ui.input(|i| {
                    let key = |repeat_too: bool| {
                        i.events.iter().any(|e| {
                            matches!(
                                e,
                                egui::Event::Key {
                                    key: egui::Key::Enter | egui::Key::Space,
                                    pressed: true,
                                    repeat,
                                    ..
                                } if repeat_too || !*repeat
                            )
                        })
                    };
                    // (the main button's press only: a press of another
                    // button after arming makes no click fresh - review
                    // 0.2.2 release, L-11)
                    (i.time, i.pointer.primary_pressed(), key(false), key(true))
                });
                if keyed {
                    ask.keyed_at = Some(now);
                }
                if pressed {
                    ask.press_at = Some(now);
                }
                if key_down {
                    ask.key_at = Some(now);
                }
                if checked && ask.arm_at.is_none() {
                    ask.arm_at = Some(now + if dwell { ARM_DWELL } else { 0.0 });
                }
                ask.armed = ask.arm_at.is_some_and(|t| now >= t);
                if !ask.armed && let Some(t) = ask.arm_at {
                    ui.ctx()
                        .request_repaint_after(Duration::from_secs_f64((t - now).max(0.0)));
                }
                // (the dwell holds for every input; on top of it a pointer's
                // click counts only for a press that began after arming, a
                // key's only for Enter or Space pressed after arming - a
                // key held through the dwell repeats, never answers; an
                // assistive technology's click on the armed button counts:
                // it has no press - review 0.2.2 final, N-1)
                let after = |t: Option<f64>| {
                    ask.arm_at.zip(t).is_some_and(|(arm, at)| at >= arm)
                };
                // (Enter or Space down lately, its repeats too: a click by
                // key - an AccessKit click comes with no key)
                let by_key = ask.keyed_at.is_some_and(|t| now - t <= KEY_CLICK);
                let (pointer_fresh, key_fresh) = (after(ask.press_at), after(ask.key_at));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let something = match &ask.action {
                        AskAction::UninstallMany(r) => r.count() > 0,
                        _ => true,
                    };
                    let on = typed_ok && checked && ask.armed && something;
                    let yes = if destructive {
                        kit::danger_button(ui, on, &ask.confirm)
                    } else {
                        kit::primary_button_enabled(ui, on, &ask.confirm)
                    };
                    // (an assistive technology's click: only its Click
                    // action aimed at this very button - L-11)
                    let by_access = ui.input(|i| {
                        i.events.iter().any(|e| {
                            matches!(
                                e,
                                egui::Event::AccessKitActionRequest(r)
                                    if r.action == egui::accesskit::Action::Click
                                        && r.target_node == yes.id.accesskit_id()
                            )
                        })
                    });
                    let fresh = !dwell
                        || if yes.clicked_by(egui::PointerButton::Primary) {
                            pointer_fresh
                        } else if by_key {
                            key_fresh
                        } else {
                            by_access
                        };
                    if yes.clicked() && on && fresh {
                        answer = Some(true);
                    }
                    let (cancel_label, waiting) = match &ask.action {
                        AskAction::ReplaceInstall(r) if r.held.same_file => ("Skip", r.waiting),
                        AskAction::ReplaceInstall(r) => ("Cancel", r.waiting),
                        _ => ("Cancel", 0),
                    };
                    let cancel = ui.button(cancel_label);
                    // (Cancel has the focus: Enter never confirms by accident)
                    if !ask.typed_needed
                        && !ui.memory(|m| m.has_focus(cancel.id))
                        && ui.memory(|m| m.focused().is_none())
                    {
                        cancel.request_focus();
                    }
                    if cancel.clicked() {
                        answer = Some(false);
                    }
                    if waiting > 0
                        && ui
                            .button(format!("Skip all {} waiting", waiting + 1))
                            .on_hover_text("Leaves every waiting install of an app that is installed already as it is")
                            .clicked()
                    {
                        answer = Some(false);
                        skip_all = true;
                    }
                });
            });
        if modal.should_close() && answer.is_none() {
            answer = Some(false);
        }
        match answer {
            Some(true) => {
                let ask = self.ask.take().unwrap();
                self.run_ask(ask);
            }
            Some(false) => self.ask_cancel(skip_all),
            None => {}
        }
    }

    /// The open question answered Cancel (or Skip); `skip_all`: the held
    /// installs waiting after it are skipped too (its "Skip all").
    pub fn ask_cancel(&mut self, skip_all: bool) {
        if let Some(Ask {
            key,
            action: AskAction::ReplaceInstall(r),
            ..
        }) = self.ask.take()
        {
            // (that phone's waiting ones only: another phone's are asked)
            let n = if skip_all {
                let before = self.install_questions.len();
                self.install_questions.retain(|(k, _)| *k != key);
                before - self.install_questions.len() + 1
            } else {
                1
            };
            if let Some(s) = self.sessions.get_mut(&key) {
                s.notice = Some((
                    if n == 1 {
                        format!(
                            "{} was left as it is: nothing was installed or uninstalled.",
                            r.held.package()
                        )
                    } else {
                        format!("{n} installs skipped: nothing was installed or uninstalled.")
                    },
                    false,
                ));
            }
        }
    }

    /// The open question answered yes (as its button; for the tests).
    pub fn ask_yes(&mut self) {
        if let Some(ask) = self.ask.take() {
            self.run_ask(ask);
        }
    }

    fn run_ask(&mut self, ask: Ask) {
        // every further phone the question named: the same generation, ready,
        // its identity read (checked again on the worker)
        let mut more: Vec<(AskPhone, Device, Identity)> = Vec::new();
        for m in &ask.more {
            let ok = self.sessions.get(&m.key).and_then(|o| {
                (o.generation == m.generation)
                    .then(|| o.acting().cloned())
                    .flatten()
            });
            match (ok, &m.identity) {
                (Some(d), Some(i)) => more.push((m.clone(), d, i.clone())),
                _ => {
                    if let Some(s) = self.sessions.get_mut(&ask.key) {
                        s.notice = Some((
                            format!(
                                "{} changed or is gone while asking: nothing was done.",
                                m.name
                            ),
                            true,
                        ));
                    }
                    self.multi.note =
                        Some("A phone changed while asking: nothing was done.".into());
                    return;
                }
            }
        }
        if let AskAction::Multi(act) = &ask.action {
            let Some((dev, generation)) = self
                .sessions
                .get(&ask.key)
                .and_then(|s| Some((s.acting().cloned()?, s.generation)))
            else {
                self.multi.note = Some("A phone is gone: nothing was done.".into());
                return;
            };
            let Some(id) = ask.identity.clone() else {
                return;
            };
            if generation != ask.generation {
                self.multi.note = Some("A phone changed while asking: nothing was done.".into());
                return;
            }
            let mut all = vec![(
                ask.key.clone(),
                self.colours.get(&ask.key).copied().unwrap_or(0),
                dev,
                id,
            )];
            for (m, d, i) in more {
                all.push((m.key, m.colour, d, i));
            }
            let tags = self.tags();
            let rows: Vec<_> = all
                .iter()
                .map(|(k, c, _, _)| {
                    let name = tags
                        .iter()
                        .find(|t| &t.key == k)
                        .map(|t| t.name())
                        .unwrap_or_else(|| k.serial.clone());
                    (k.clone(), *c, name, None)
                })
                .collect();
            let (run, go) = self.multi.start_run(act.label(), rows);
            for ((k, _, d, i), (_, cancel)) in all.into_iter().zip(go) {
                crate::multi::start(&self.jobs, run, k, d, Some(i), act.clone(), cancel);
            }
            return;
        }
        let Some(s) = self.sessions.get_mut(&ask.key) else {
            return;
        };
        // the phone must be the one asked about: same generation, open,
        // and its identity - read when the question opened - is checked
        // again on the worker
        let Some(dev) = s.acting().cloned() else {
            s.notice = Some((
                if s.ready().is_some() {
                    crate::linkgate::ACTION_REFUSED
                } else {
                    "The phone is gone: nothing was done."
                }
                .into(),
                true,
            ));
            return;
        };
        let identity = match (&ask.identity, &ask.action) {
            (Some(i), _) => i.clone(),
            (None, AskAction::Reboot(_)) => match s.identity.clone() {
                Some(i) => i,
                None => return,
            },
            (None, _) => {
                s.notice = Some((
                    "The phone was not checked yet: nothing was done.".into(),
                    true,
                ));
                return;
            }
        };
        if s.generation != ask.generation {
            s.notice = Some((
                "The phone changed while asking: nothing was done.".into(),
                true,
            ));
            return;
        }
        // (the companion is the encrypted connection itself: taken off over
        // it, the answer could never come back)
        if let AskAction::UninstallCompanion(package, _) | AskAction::Uninstall(package, _) =
            &ask.action
            && package.starts_with(buddy_companion::setup::PACKAGE)
            && crate::companion_update::over_own_relay(&dev)
        {
            s.notice = Some((crate::companion_update::UNINSTALL_OVER_RELAY.into(), true));
            return;
        }
        let (pane, change) = match ask.action {
            AskAction::Delete(paths) => {
                // (a row of the Files tab's job list, with its Cancel:
                // 012-ui L9)
                let jobs = self.jobs.clone();
                s.files.start_delete(
                    &jobs,
                    &ask.key,
                    ops::DeleteWhat::Phone {
                        dev: dev.clone(),
                        paths,
                        identity,
                    },
                );
                return;
            }
            AskAction::UninstallCompanion(package, user) => (
                Pane::Companion,
                ops::Change::Uninstall {
                    package,
                    user,
                    identity,
                },
            ),
            AskAction::Uninstall(package, user) => (
                Pane::Apps,
                ops::Change::Uninstall {
                    package,
                    user,
                    identity,
                },
            ),
            AskAction::ClearData(package) => {
                (Pane::Apps, ops::Change::ClearData { package, identity })
            }
            AskAction::Reboot(target) => {
                // (a restart over the network ends the connection: the loss
                // is then the restart, and is said so with the way back -
                // review net-3 N8)
                if crate::wifi::is_wireless(&ask.key.serial)
                    && matches!(target, RebootTarget::System)
                {
                    self.wifi
                        .rebooting
                        .insert(ask.key.serial.clone(), std::time::Instant::now());
                }
                (Pane::Info, ops::Change::Reboot { target })
            }
            AskAction::InstallDowngrade(src) => {
                // (one job, a row per app where several - as every install)
                let opts = buddy_device::packages::InstallOptions {
                    replace: true,
                    downgrade: true,
                    grant: false,
                };
                s.notice = Some(("Installing…".into(), false));
                let jobs = self.jobs.clone();
                s.apps
                    .start_install(&jobs, &ask.key, &dev, src, opts, Some(identity));
                return;
            }
            AskAction::UninstallMany(r) => {
                let jobs = self.jobs.clone();
                // (one at a time: a second answer - a double click that
                // got through - does nothing)
                if s.apps
                    .start_uninstall_many(&jobs, &ask.key, &dev, identity, &r)
                {
                    s.notice = Some((
                        match r.count() {
                            1 => "Uninstalling 1 app… (its row shows the progress)".to_owned(),
                            n => format!("Uninstalling {n} apps… (their rows show the progress)"),
                        },
                        false,
                    ));
                } else {
                    s.notice = Some((
                        "An uninstall runs on this phone already: nothing more was started.".into(),
                        true,
                    ));
                }
                return;
            }
            AskAction::ReplaceInstall(r) => {
                let backup = (r.choice == crate::install_check::Choice::UninstallFirst && r.backup)
                    .then_some(r.backup_to);
                (
                    Pane::Apps,
                    ops::Change::ReplaceInstall {
                        held: r.held,
                        choice: r.choice,
                        backup,
                        identity,
                    },
                )
            }
            AskAction::Move(mut job) => {
                // (each other phone's end with the identity read when asked:
                // the job checks it again before it starts and before
                // anything is removed)
                let id_of = |k: &DeviceKey| {
                    more.iter()
                        .find(|(m, _, _)| &m.key == k)
                        .map(|(_, _, i)| i.clone())
                };
                if let crate::fileops::Srcs::Other(o, _) = &mut job.srcs {
                    o.identity = id_of(&o.key);
                }
                if let crate::fileops::Dest::Other(o, _) = &mut job.dest {
                    o.identity = id_of(&o.key);
                }
                s.notice = Some(("Moving… (the job list shows its progress)".into(), false));
                let jobs = self.jobs.clone();
                s.files
                    .start_job(&jobs, &ask.key, Some(&dev), job, Some(identity));
                return;
            }
            AskAction::DeleteOther(o, paths) => {
                let Some((_, d, i)) = more.into_iter().find(|(m, _, _)| m.key == o.key) else {
                    return;
                };
                let jobs = self.jobs.clone();
                s.files.start_delete_on(
                    &jobs,
                    &ask.key,
                    ops::DeleteWhat::Phone {
                        dev: d,
                        paths,
                        identity: i,
                    },
                    Some(&o.key),
                );
                return;
            }
            AskAction::Multi(_) => return,
            AskAction::SystemCa(der) => {
                if ask.typed_needed && ask.typed != s.entry.serial {
                    s.notice = Some((
                        "The serial typed is not this phone's: nothing was done.".into(),
                        true,
                    ));
                    return;
                }
                (Pane::Certs, ops::Change::SystemCa { der, identity })
            }
            AskAction::Boot(a) => {
                if ask.typed_needed && ask.typed != s.entry.serial {
                    s.notice = Some((
                        "The serial typed is not this phone's: nothing was done.".into(),
                        true,
                    ));
                    return;
                }
                let jobs = self.jobs.clone();
                self.boot.run_action(&jobs, dev, identity, a);
                return;
            }
            AskAction::HealthCache(what) => {
                s.notice = Some(("Working…".into(), false));
                crate::health::cache_change(&self.jobs, ask.key, dev, what, identity);
                return;
            }
        };
        s.notice = Some(("Working…".into(), false));
        ops::change(&self.jobs, ask.key, dev, pane, change);
    }

    /// Stops the Hub and every stream (the window closes).
    pub fn shutdown(&mut self) {
        self.hub_cancel.cancel();
        // (a download ends with the window: its tool and staging folder go now)
        self.play.cancel();
        crate::fetchapk::abort_all();
        for s in self.sessions.values_mut() {
            s.stop_streams();
        }
        wifi::close(self, &self.ctx.clone());
        self.relay.quit();
        self.pc_modem.stop();
        // (never waits: queued jobs end, running ones are cancelled - their
        // sockets shut at once; main joins the runtime after the window)
        self.jobs.begin_shutdown();
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.shutdown();
        // (the answers this window said go with it)
        buddy_adb::gate::forget_owner(self.gate_owner);
    }
}

/// The keyboard's shortcuts (F1, the keyboard sheet), as this
/// platform names its keys.
pub const SHORTCUTS: &[(&str, &str)] = &[
    ("Ctrl+Q", "Quit (asked first while a change is written)"),
    (
        "Ctrl+0 / Ctrl++ / Ctrl+-",
        "The UI's scale: 100 %, larger, smaller",
    ),
    ("Tab", "Files: the other pane"),
    (
        "Arrows, Page Up/Down",
        "Files: move in the list (Shift: select)",
    ),
    (
        "Home / End",
        "Files: the first row (the \"..\" row) / the last",
    ),
    ("Enter", "Files: open the folder or file (\"..\": up)"),
    ("Backspace, Alt+Up", "Files: up one folder"),
    ("Alt+Left / Alt+Right", "Files: back / forward"),
    (
        "Middle mouse button, mouse Back / Forward",
        "Files and the APK browser: back / forward (the pane under the pointer)",
    ),
    ("F5 / F6", "Files: copy / move to the other side"),
    ("F2 / F7", "Files: rename / new folder"),
    (
        "F4 / Shift+F4",
        "Files: edit the phone's file / a new file on the phone",
    ),
    (
        "Ctrl+S / Ctrl+F / Ctrl+G",
        "File editor: save / find / go to an offset",
    ),
    ("Del, F8", "Files: delete (asked first)"),
    ("Ctrl+A / Ctrl+R", "Files: select all / refresh"),
    ("Ctrl+C / Ctrl+X / Ctrl+V", "Files: copy / cut / paste"),
    ("Alt+Enter", "Files: properties"),
    ("Ctrl+Shift+C", "Files: copy the path"),
    ("Ctrl+I", "Files: install the APK on this phone"),
    (
        "a … z, 0 … 9",
        "Files and the APK browser: jump to the first name that starts with what is typed (again: the next one)",
    ),
    (
        "Ctrl+F",
        "Files and the APK browser: the filter (* and ? are wildcards)",
    ),
    (
        "Enter in the filter",
        "Files: search the subfolders (the APK browser: find APKs in them)",
    ),
    (
        "Esc",
        "Files: close a search's results, else empty the filter",
    ),
    ("Tab in a path field", "Files: complete a folder's name"),
];

/// The shortcuts as a list (the Help menu's), and where the hidden files
/// are shown.
pub fn shortcuts(ui: &mut Ui) {
    egui::Grid::new("shortcuts")
        .num_columns(2)
        .striped(true)
        .show(ui, |ui| {
            for (keys, what) in SHORTCUTS {
                ui.label(RichText::new(files::shortcut(keys)).monospace());
                ui.label(*what);
                ui.end_row();
            }
        });
    ui.separator();
    ui.label(
        RichText::new(
            "Hidden files (names with a dot first): the \"Hidden files\" box above the Files tab's panes. The \"..\" row: Settings → File manager. The jump to a name takes only keys without Ctrl, ⌘ or Alt: every shortcut keeps its meaning.",
        )
        .weak(),
    );
}

/// Earlier fastboot changes, as their journals say (an unfinished one
/// says so: it never told how it ended).
pub fn journals(ui: &mut Ui, j: &[crate::fb::JournalInfo]) {
    if j.is_empty() {
        return;
    }
    ui.separator();
    ui.strong("Earlier fastboot changes");
    for x in j.iter().take(10) {
        let (text, color) = match x.outcome {
            Some(0) => ("done".to_owned(), crate::theme::palette(ui.ctx()).ok),
            Some(rc) => (
                format!("failed ({rc})"),
                crate::theme::palette(ui.ctx()).bad,
            ),
            None => (
                "never said how it ended: check the phone".to_owned(),
                crate::theme::palette(ui.ctx()).warn,
            ),
        };
        ui.horizontal(|ui| {
            ui.colored_label(color, text);
            ui.label(RichText::new(&x.title).monospace().small())
                .on_hover_text(x.path.display().to_string());
        });
    }
}

/// What the Companion tab (and the Device info's line) are given of the
/// window's state.
#[allow(clippy::too_many_arguments)]
fn companion_view<'a>(
    screen: &'a screen::ScreenPane,
    messages: &'a messages::MessagesPane,
    bundled: Option<&'a std::path::Path>,
    busy: bool,
    result: Option<&'a Result<String, String>>,
    twin: bool,
    trust: buddy_companion::setup::Trust,
) -> companion_tab::View<'a> {
    companion_tab::View {
        over_relay: false,
        bundled,
        busy,
        result,
        twin,
        trust,
        link: screen
            .link
            .as_ref()
            .map(|_| (screen.state, screen.detail.as_str(), screen.info.as_ref())),
        messages: messages
            .handle
            .as_ref()
            .map(|_| (messages.connected, messages.detail.as_str())),
        update_to: None,
        pinned: None,
        authenticated: false,
        plain: false,
        adb_open: true,
        key: None,
    }
}

/// The settings into a new phone's panes.
fn apply_settings(s: &mut Session, st: &crate::settings::Settings, key: &DeviceKey) {
    s.screen.fast_ok = st
        .consent_key(&key.serial)
        .is_some_and(|h| st.fast_consent.contains(&h));
    s.screen.use_companion = st.use_companion;
    s.screen.enter_sends = st.enter_sends.clone();
    s.screen.right_click_long_press = st.right_click_long_press;
    s.screen.keep_awake = st.keep_awake;
    s.screen.audio.device = st.audio_device.clone();
    s.screen.audio.volume = if st.audio_volume.is_finite() {
        st.audio_volume.clamp(0.0, 2.0)
    } else {
        1.0
    };
    s.screen.audio.keep_playing = st.audio_keep_playing;
    s.screen.h264 = st.h264;
    s.screen.screen_off.auto = st.screen_off;
    if let Some(p) = st.bugreport_folder.as_ref().filter(|p| p.is_absolute()) {
        s.tools.folder = p.display().to_string();
    }
    s.tools.delete_phone_copy = st.bugreport_delete_copy;
    s.messages.privacy = st.privacy;
    s.screen.privacy = st.privacy;
    s.files.preview_on = st.preview;
    s.files.show_hidden = st.show_hidden;
    s.files.up_row = st.show_up_row;
    s.apps.last_pc_dir = st.apk_pc_folder.clone().filter(|p| p.is_absolute());
    s.apps.last_phone_dir = st
        .apk_phone_folder
        .clone()
        .filter(|p| p.starts_with('/'))
        .map(String::into_bytes);
    s.apps.recent_pc = st
        .apk_recent_pc
        .iter()
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .collect();
    s.apps.recent_phone = st
        .apk_recent_phone
        .iter()
        .filter(|p| p.starts_with('/'))
        .map(|p| p.clone().into_bytes())
        .collect();
    // ("overwrite" is never a start's default: chosen once for one copy,
    // it replaced files days later without a question - 012-ui L3)
    s.files.conflict = match st.conflict.as_str() {
        "newer" => buddy_device::files::Conflict::Newer,
        "rename" => buddy_device::files::Conflict::Rename,
        _ => buddy_device::files::Conflict::Skip,
    };
}

/// The window's size to keep, in logical pixels - what the next start's
/// window is made with, before the UI scale is applied. egui's inner rect
/// is in points with the zoom (the UI scale) in them: kept as it was, the
/// window shrank by the scale at every start (012-ui M3). None for a size
/// too small to be a real one.
pub fn window_to_save(inner: egui::Rect, zoom: f32) -> Option<[f32; 2]> {
    let z = if zoom.is_finite() && zoom > 0.0 {
        zoom
    } else {
        1.0
    };
    let size = [(inner.width() * z).round(), (inner.height() * z).round()];
    (size[0] >= 400.0 && size[1] >= 300.0).then_some(size)
}

/// A spinner, but only once something has taken longer than
/// [`SPINNER_DELAY`] (and a repaint asked for until then).
pub fn delayed_spinner(ui: &mut Ui, since: Option<Instant>) {
    if let Some(t) = since {
        if t.elapsed() >= SPINNER_DELAY {
            let p = crate::theme::palette(ui.ctx());
            // (the phone working: cool; a still mark under reduce motion)
            if crate::theme::reduce_motion(ui.ctx()) {
                kit::icon(ui, kit::Icon::Clock, p.cool);
            } else {
                ui.add(egui::Spinner::new().size(14.0).color(p.cool));
            }
        } else {
            ui.ctx().request_repaint_after(SPINNER_DELAY);
        }
    }
}

/// Gate A's line (the typed serial): the theme's danger surface, the same
/// unmistakable red in every theme.
pub fn gate_banner(ui: &mut Ui, text: &str) {
    let pal = crate::theme::palette(ui.ctx());
    // (the dangerous-action gate's header: bad soft with a bad edge and
    // the alert glyph - never the colour alone)
    egui::Frame::new()
        .fill(pal.bad_soft)
        .stroke(egui::Stroke::new(1.0, pal.bad))
        .inner_margin(egui::Margin::symmetric(12, 8))
        .corner_radius(kit::radius(ui))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                kit::icon(ui, kit::Icon::Alert, pal.bad);
                ui.label(kit::medium(text).color(pal.ink));
            });
        });
}

/// An error in a line: the alert glyph and the text in the bad colour.
pub fn error_label(ui: &mut Ui, text: &str) {
    let p = crate::theme::palette(ui.ctx());
    ui.horizontal_wrapped(|ui| {
        kit::icon(ui, kit::Icon::Alert, p.bad);
        ui.colored_label(p.bad, text);
    });
}

/// The type of a question's parts, as the panes hand them up.
pub type AskOut = Option<(String, String, String, AskAction)>;

/// eframe's side of the app.
pub struct Window {
    pub app: App,
}

impl eframe::App for Window {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.app.logic(ctx);
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.app.ui(ui);
    }

    fn on_exit(&mut self) {
        // (the window closes: the stall watchdog stops - src/diag.rs)
        crate::diag::gui_closed();
        // the window really closes: "Restart now" starts the new program
        // once main is done with this one
        if let Some(exe) = self.app.update.restart.take() {
            crate::update::request_restart(exe);
        }
        // a setting changed in the last second is written now: the window
        // is gone, nothing is drawn any more (012-ui L7)
        self.app.flush_settings();
        self.app.shutdown();
    }
}
