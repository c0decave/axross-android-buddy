//! No dead ends (review net-3 N7-N10, the user's rule): every state the
//! window can show as a failure or a wait in connecting, pairing, the
//! doctor, the gates, the key, the companion, Fetch APK and the USB-only
//! modes is a [`Msg`], and every [`Msg`] has next steps: a button
//! ([`Act`]) or an instruction (words that say what to do). The steps are
//! the result of an exhaustive `match` - a new message does not compile
//! without them - and a test lists every message ([`Msg::all`], held
//! complete by [`Msg::index`]) and checks each has at least one real step
//! (`tests/no_dead_ends.rs`). The window shows messages only through
//! this module; a scan test keeps a bare error line from creeping back.
//!
//! Sans I/O: words in, steps out.

/// What to do after a phone restarted that was reached over the network
/// (the restart's confirmation says it before, the message after).
pub const AFTER_RESTART_HINT: &str = "When the phone is up again, switch Wireless debugging on again in Developer options (Android turns it off on some restarts; its port is new) and press Connect for the phone in Known phones. A phone reached with adb tcpip is on USB only after a restart: connect the cable and switch it again.";

/// Said when input reaches the phone in time again after [`Msg::InputLate`].
pub const INPUT_IN_TIME: &str = "input reaches the phone in time again";

/// What a button does (the window runs it: `ui::wifi::run_act`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// The connection doctor, on the last address or phone.
    Doctor,
    /// The same connect again.
    Retry,
    /// "This phone is Android 10 or older": the user's word for a version
    /// that could not be read, then the same connect again.
    ConfirmOld,
    /// The Known phones tab.
    KnownPhones,
    /// The pairing-code tab.
    PairCode,
    /// The older-way tab (cable once).
    OlderWay,
    /// The companion's key: pair (again), with the numbers.
    PairKey,
    /// The companion tab.
    CompanionTab,
    /// Stop waiting for the phone.
    CancelPairing,
    /// Read again.
    Recheck,
    /// A fetch again.
    FetchAgain,
    /// Fetch APK: download the pinned apkeep (after the question).
    InstallTool,
    /// Fetch APK: the sign-in fields.
    SignIn,
    /// Fetch APK: the terms box.
    ReadTerms,
    /// The Apps tab's Export APK (a system with no apkeep build).
    ExportFromPhone,
    /// Fetch APK: pin the signer that was shown and fetch again.
    AcceptSigner,
    /// Go to the phone's own page (the card that asks is there).
    OpenPhonePage,
}

impl Act {
    pub fn label(self) -> &'static str {
        match self {
            Act::Doctor => "Connection doctor",
            Act::Retry => "Try again",
            Act::ConfirmOld => "This phone is Android 10 or older - connect",
            Act::KnownPhones => "Known phones",
            Act::PairCode => "Pair with a code",
            Act::OlderWay => "Switch by cable (older way)",
            Act::PairKey => "Pair the key again",
            Act::CompanionTab => "Open the Companion tab",
            Act::CancelPairing => "Cancel",
            Act::Recheck => "Check again",
            Act::FetchAgain => "Fetch again",
            Act::InstallTool => "Install tool…",
            Act::SignIn => "Sign in…",
            Act::ReadTerms => "Read the terms",
            Act::ExportFromPhone => "Export from phone",
            Act::AcceptSigner => "Accept this signer and fetch again",
            Act::OpenPhonePage => "Open its page",
        }
    }
}

/// The step after a failure of Fetch APK: which button the page offers, or
/// the sentence that names the way out ([`Msg::Play`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Next {
    /// "Install tool...": the pinned apkeep is not there.
    InstallTool,
    /// "Sign in...": no account, or Google refused the token.
    SignIn,
    /// The terms box must be ticked first.
    AcceptTerms,
    /// "Export from phone": the Apps tab's Export APK, for a system that
    /// has no apkeep build.
    ExportFromPhone,
    /// The signer is shown and "Accept this signer and fetch again" offered.
    AcceptSigner,
    /// "Fetch again" (a network error, a time-out, a cancel).
    Retry,
    /// Change something the page names (the package, the folder).
    Fix(String),
    /// Something outside buddy the user does (update the system, accept
    /// Google's terms in a browser): the sentence says what.
    Outside(String),
}

/// One next step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    Do(Act),
    /// Words that say what to do (exact).
    Say(String),
}

fn say(t: &str) -> Step {
    Step::Say(t.to_owned())
}

/// Every failure or wait the window words. The text where one is carried is
/// what the worker said (its words come first, the steps after).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Msg {
    // -- connect and pair (the Wi-Fi window's status line) -------------------
    ConnectFailed(String),
    /// An input is missing or wrong: the words are the instruction.
    InputNeeded(String),
    /// A plain adb port refused (Android 11+ has TLS, [`crate::tlsplan::guard`]).
    PlainRefused(String),
    /// The Android version could not be read and the transport is plain.
    SdkUnknown(String),
    /// Something else answered where a known phone was expected.
    NotThePhone(String),
    /// Connected, but not in the server's list in time.
    NotListed(String),
    /// A worker ended by an internal error.
    Internal(String),
    PairFailed(String),
    DisconnectFailed(String),
    BackToUsbFailed(String),
    TcpipFailed(String),
    /// The phone was restarted over the network and is gone.
    RestartedOverNetwork,
    // -- the doctor ------------------------------------------------------
    ServerRestartFailed(String),
    /// The adb server could not be started, in words (`Disabled`, ...).
    ServerStartDisabled,
    ServerStartNotFound,
    // -- the gates --------------------------------------------------------
    GatePlain,
    GateUnverified,
    // -- the companion's key and pairing ----------------------------------
    /// The phone does not know this program's key (it forgot it).
    PhoneForgotKey,
    /// The phone still holds a key for a computer this program does not.
    PhoneHoldsKey,
    PairBusy,
    PairBadCommit,
    PairPhoneSaidNo,
    PairTimedOut,
    PairNumbersDiffer,
    /// A pairing waits for the phone's user.
    PairWaitingForPhone,
    NotAuthenticated(String),
    KeyFileFailed(String),
    CompanionFailed(String),
    // -- Fetch APK ----------------------------------------------------------
    /// A failure of Fetch APK ([`crate::fetchapk::Failure`]): what
    /// happened, and the step.
    Play {
        what: String,
        next: Next,
    },
    /// The connected phone's device profile could not be read (the error).
    ProfileNotRead(String),
    // -- the state of a phone, wherever the window shows it (review net-4) ---
    /// The phone's connection has a question to answer first (the gate).
    PhoneWaitsForAnswer,
    /// The phone is being opened.
    PhoneOpening,
    /// The phone is not in the list any more.
    PhoneGone {
        wireless: bool,
    },
    /// The phone is listed, but cannot be used (offline, unauthorized, ...):
    /// the state's name.
    PhoneUnusable(String),
    /// Opening the phone failed (its error's words).
    PhoneOpenFailed(String),
    /// A tab that still runs over adb on a network connection: adb's
    /// encryption is not confirmed (review net-8 R8-5). `companion_proved`:
    /// the companion's key proved itself, so its own channel is sealed - this
    /// tab just does not use it yet.
    OverAdb {
        companion_proved: bool,
    },
    // -- the modes that have no network --------------------------------------
    UsbOnly(String),
    /// The fast mode and its views: input reaches the phone too late, the
    /// helper does not do it.
    InputLate,
    // -- the encrypted connection (the sealed relay) --------------------------
    /// Where the encrypted connection stands, as its setup and its cards
    /// word it (`ui::relay::words`): why, and what to do (empty: it is on).
    Relay {
        what: String,
        next: String,
    },
    /// The network connection that only carries the encrypted one.
    RelayCarrier,
    /// The encrypted connection's own transport while it is not up.
    RelayDown,
}

impl Msg {
    /// A failure of Fetch APK.
    pub fn new(what: impl Into<String>, next: Next) -> Msg {
        Msg::Play {
            what: what.into(),
            next,
        }
    }

    /// Whether the message names a real next step: a button, or words
    /// long enough to say something (the no-dead-ends tests).
    pub fn has_next(&self) -> bool {
        self.steps().iter().any(|s| match s {
            Step::Do(_) => true,
            Step::Say(t) => t.trim().len() >= 14,
        })
    }

    /// Every kind once, so a test can walk them: [`Msg::index`] is an
    /// exhaustive match, so a new variant stops the build until it has an
    /// index - and the test fails until it is listed here.
    pub fn all() -> Vec<Msg> {
        let s = || "x".to_owned();
        vec![
            Msg::ConnectFailed(s()),
            Msg::InputNeeded(
                "Enter the phone's IP address and port, e.g. 192.168.1.20:41234".into(),
            ),
            Msg::PlainRefused(s()),
            Msg::SdkUnknown(s()),
            Msg::NotThePhone(s()),
            Msg::NotListed(s()),
            Msg::Internal(s()),
            Msg::PairFailed(s()),
            Msg::DisconnectFailed(s()),
            Msg::BackToUsbFailed(s()),
            Msg::TcpipFailed(s()),
            Msg::RestartedOverNetwork,
            Msg::ServerRestartFailed(s()),
            Msg::ServerStartDisabled,
            Msg::ServerStartNotFound,
            Msg::GatePlain,
            Msg::GateUnverified,
            Msg::PhoneForgotKey,
            Msg::PhoneHoldsKey,
            Msg::PairBusy,
            Msg::PairBadCommit,
            Msg::PairPhoneSaidNo,
            Msg::PairTimedOut,
            Msg::PairNumbersDiffer,
            Msg::PairWaitingForPhone,
            Msg::NotAuthenticated(s()),
            Msg::KeyFileFailed(s()),
            Msg::CompanionFailed(s()),
            Msg::new("x", Next::InstallTool),
            Msg::new("x", Next::SignIn),
            Msg::new("x", Next::AcceptTerms),
            Msg::new("x", Next::ExportFromPhone),
            Msg::new("x", Next::AcceptSigner),
            Msg::new("x", Next::Retry),
            Msg::new(
                "x",
                Next::Fix("choose another folder that you can write to".into()),
            ),
            Msg::new(
                "x",
                Next::Outside("update this system, then start the program again".into()),
            ),
            Msg::ProfileNotRead(s()),
            Msg::UsbOnly(s()),
            Msg::PhoneWaitsForAnswer,
            Msg::PhoneOpening,
            Msg::PhoneGone { wireless: true },
            Msg::PhoneUnusable(s()),
            Msg::PhoneOpenFailed(s()),
            Msg::OverAdb {
                companion_proved: false,
            },
            Msg::InputLate,
            Msg::RelayCarrier,
            Msg::RelayDown,
            Msg::Relay {
                what: s(),
                next: "Press Start again on this page when you want it back.".into(),
            },
        ]
    }

    /// The number of kinds, and each one's place: the test checks
    /// `all()` holds every place once.
    pub const COUNT: usize = 48;

    pub fn index(&self) -> usize {
        match self {
            Msg::ConnectFailed(_) => 0,
            Msg::PlainRefused(_) => 1,
            Msg::SdkUnknown(_) => 2,
            Msg::NotThePhone(_) => 3,
            Msg::NotListed(_) => 4,
            Msg::Internal(_) => 5,
            Msg::PairFailed(_) => 6,
            Msg::DisconnectFailed(_) => 7,
            Msg::BackToUsbFailed(_) => 8,
            Msg::TcpipFailed(_) => 9,
            Msg::RestartedOverNetwork => 10,
            Msg::ServerRestartFailed(_) => 11,
            Msg::ServerStartDisabled => 12,
            Msg::ServerStartNotFound => 13,
            Msg::GatePlain => 14,
            Msg::GateUnverified => 15,
            Msg::PhoneForgotKey => 16,
            Msg::PhoneHoldsKey => 17,
            Msg::PairBusy => 18,
            Msg::PairBadCommit => 19,
            Msg::PairPhoneSaidNo => 20,
            Msg::PairTimedOut => 21,
            Msg::PairNumbersDiffer => 22,
            Msg::PairWaitingForPhone => 23,
            Msg::NotAuthenticated(_) => 24,
            Msg::KeyFileFailed(_) => 25,
            Msg::CompanionFailed(_) => 26,
            Msg::UsbOnly(_) => 27,
            Msg::InputNeeded(_) => 28,
            Msg::PhoneWaitsForAnswer => 29,
            Msg::PhoneOpening => 30,
            Msg::PhoneGone { .. } => 31,
            Msg::PhoneUnusable(_) => 32,
            Msg::PhoneOpenFailed(_) => 33,
            Msg::OverAdb { .. } => 34,
            Msg::InputLate => 35,
            Msg::ProfileNotRead(_) => 36,
            Msg::Play { next, .. } => match next {
                Next::InstallTool => 37,
                Next::SignIn => 38,
                Next::AcceptTerms => 39,
                Next::ExportFromPhone => 40,
                Next::AcceptSigner => 41,
                Next::Retry => 42,
                Next::Fix(_) => 43,
                Next::Outside(_) => 44,
            },
            Msg::RelayCarrier => 45,
            Msg::RelayDown => 46,
            Msg::Relay { .. } => 47,
        }
    }

    /// Whether this is a failure (red) or a wait/state (plain).
    pub fn is_error(&self) -> bool {
        !matches!(
            self,
            Msg::PairWaitingForPhone
                | Msg::RestartedOverNetwork
                | Msg::PhoneWaitsForAnswer
                | Msg::PhoneOpening
                | Msg::Relay { .. }
                | Msg::OverAdb { .. }
        )
    }

    /// The words: what the worker said, or this program's own.
    pub fn text(&self) -> String {
        match self {
            Msg::ConnectFailed(t)
            | Msg::PlainRefused(t)
            | Msg::SdkUnknown(t)
            | Msg::NotThePhone(t)
            | Msg::NotListed(t)
            | Msg::Internal(t)
            | Msg::PairFailed(t)
            | Msg::DisconnectFailed(t)
            | Msg::BackToUsbFailed(t)
            | Msg::TcpipFailed(t)
            | Msg::ServerRestartFailed(t)
            | Msg::NotAuthenticated(t)
            | Msg::KeyFileFailed(t)
            | Msg::CompanionFailed(t)
            | Msg::InputNeeded(t)
            | Msg::UsbOnly(t) => t.clone(),
            Msg::PhoneWaitsForAnswer => "This phone waits for your answer about its connection: no files, messages, settings or screen are read from it or sent to it until you give it. Before that, these cross the link in the clear, readable by anyone on it: the phone's serial number, Android ID, build fingerprint, model and Android version, a speed test, and the companion's own checks. The card needs them to say which phone this is; the full list is in docs/PHONE-NETWORK.md.".into(),
            Msg::PhoneOpening => "The phone is being opened.".into(),
            Msg::InputLate => "Taps and keys reach the phone too late: what is more than a moment old there is not done.".into(),
            Msg::OverAdb { .. } => crate::linksec::OVER_ADB_MARK.into(),
            Msg::RelayCarrier => crate::linksec::CARRIER_TEXT.into(),
            Msg::RelayDown => "The encrypted connection to this phone is not up: nothing is sent to it.".into(),
            Msg::PhoneGone { wireless: true } => "The phone is disconnected: its pages come back when it is connected again (a phone on Wi-Fi, Bluetooth or a hotspot does not come back by itself).".into(),
            Msg::PhoneGone { wireless: false } => "The phone is disconnected: its pages come back when it does.".into(),
            Msg::PhoneUnusable(state) => format!("The phone is {state}."),
            Msg::PhoneOpenFailed(why) => format!("The phone could not be opened: {why}"),
            Msg::RestartedOverNetwork => "The phone is restarting: its connection ended.".into(),
            Msg::ServerStartDisabled => "The adb server is not running, and starting it by itself is switched off in the settings.".into(),
            Msg::ServerStartNotFound => "The adb server is not running, and the adb program was not found.".into(),
            Msg::GatePlain => crate::linksec::PLAIN_TITLE.into(),
            Msg::GateUnverified => crate::linksec::UNVERIFIED_TITLE.into(),
            Msg::PhoneForgotKey => "The phone does not know this program's key any more: it forgot the pairing.".into(),
            Msg::PhoneHoldsKey => "The phone is paired with a computer's key this program does not hold (the key was forgotten here, or it is another computer's).".into(),
            Msg::PairBusy => "The phone is busy with another pairing, or has stopped listening for ten minutes after three pairings that did not end in two yes.".into(),
            Msg::PairBadCommit => "The phone did not accept the pairing's commitment: something between this computer and the phone changed it.".into(),
            Msg::PairPhoneSaidNo => "The phone's user said no (or did not answer in time): nothing was paired.".into(),
            Msg::PairTimedOut => "The phone did not answer in a minute: nothing was paired.".into(),
            Msg::PairNumbersDiffer => "You said the numbers differ: nothing was paired.".into(),
            Msg::PairWaitingForPhone => "Waiting for the phone: tap Yes there.".into(),
            Msg::Play { what, .. } | Msg::Relay { what, .. } => what.clone(),
            Msg::ProfileNotRead(why) => format!("The phone's profile could not be read ({why})."),
        }
    }

    /// What to do next. Never empty (the match has no wildcard: a new kind
    /// must say).
    /// The words and, after them, the steps said in words (for a line
    /// where there is no room for buttons).
    pub fn with_next(&self) -> String {
        let mut out = self.text();
        for s in self.steps() {
            if let Step::Say(t) = s {
                out.push(' ');
                out.push_str(&t);
            }
        }
        out
    }

    pub fn steps(&self) -> Vec<Step> {
        use Act::*;
        match self {
            Msg::ConnectFailed(_) => vec![
                Step::Do(Doctor),
                Step::Do(Retry),
                say(
                    "Check that the phone and this computer are on the same network, that Wireless debugging is switched on (Developer options), and that the phone is awake.",
                ),
            ],
            Msg::InputNeeded(t) => vec![Step::Say(t.clone())],
            Msg::PlainRefused(_) => vec![
                Step::Do(Doctor),
                say(
                    "Wireless debugging is the way for an Android 11+ phone: switch it on in Developer options, pair (QR or code) and connect. The connection doctor says what stops it here, and offers the older way only when it shows Wireless debugging cannot run for this phone on this link.",
                ),
            ],
            Msg::SdkUnknown(_) => vec![
                Step::Do(ConfirmOld),
                Step::Do(OlderWay),
                Step::Do(Retry),
                say(
                    "Connect the phone by cable once so its Android version can be read, or say it is Android 10 or older in the older-way tab. That is your word, shown as such: a phone that hides its version can use it to get the plaintext way, so say it only for a phone you know.",
                ),
            ],
            Msg::NotThePhone(_) => vec![
                Step::Do(KnownPhones),
                Step::Do(Doctor),
                say(
                    "If it is your phone: in Known phones, Forget the entry and connect again (a phone that was reset has a new Android ID). If it is not: leave it - it was disconnected.",
                ),
            ],
            Msg::NotListed(_) => vec![
                Step::Do(Retry),
                Step::Do(Doctor),
                say(
                    "Unlock the phone and keep Wireless debugging's screen open, then try again; a connection the adb server cannot list is usually a phone that went to sleep or a port that changed.",
                ),
            ],
            Msg::Internal(_) => vec![
                Step::Do(Retry),
                Step::Do(Doctor),
                say(
                    "Nothing was changed by the failed step. If it keeps happening, the log (Help → Diagnostics) says why.",
                ),
            ],
            Msg::PairFailed(_) => vec![
                Step::Do(Doctor),
                Step::Do(PairCode),
                say(
                    "A pairing code works once and expires: on the phone open Wireless debugging → Pair device with pairing code again (it shows a new code and a new port), then type both here.",
                ),
            ],
            Msg::DisconnectFailed(_) => vec![
                Step::Do(Doctor),
                say(
                    "If the phone is gone from the list already there is nothing to do. Otherwise start the adb server again (connection doctor) and try again.",
                ),
            ],
            Msg::BackToUsbFailed(_) => vec![
                Step::Do(Retry),
                say(
                    "The phone must be reachable for the switch: connect it by cable and press Back to USB there, or restart the phone (adb tcpip ends with a restart).",
                ),
            ],
            Msg::TcpipFailed(_) => vec![
                Step::Do(Doctor),
                Step::Do(Recheck),
                say(
                    "Check that the phone is on the cable, allows USB debugging for this computer, and is on the same network as this computer; then press the switch again.",
                ),
            ],
            Msg::RestartedOverNetwork => vec![
                Step::Do(KnownPhones),
                Step::Do(Doctor),
                Step::Say(AFTER_RESTART_HINT.to_owned()),
            ],
            Msg::ServerRestartFailed(_) => vec![
                Step::Do(Recheck),
                say(
                    "Run `adb start-server` in a terminal and check that nothing else uses port 5037; then press Check again.",
                ),
            ],
            Msg::ServerStartDisabled => vec![
                Step::Do(Recheck),
                say(
                    "Switch on \"start the adb server by itself\" in the settings, or run `adb start-server` in a terminal; then press Check again.",
                ),
            ],
            Msg::ServerStartNotFound => vec![
                Step::Do(Recheck),
                say(
                    "Install Android's platform-tools and put adb on the PATH, set the adb program's path in the settings, or run `adb start-server` yourself in a terminal; then press Check again.",
                ),
            ],
            // (the card has its own button: "Continue anyway" / "Continue without verification" - this phone, this session; the words say the rest)
            Msg::GatePlain => vec![say(
                "Press Pair the companion's key: this program and the phone show the same number, compare them - the companion's secure channel is the only encrypted and verified connection on this link, and it comes up from the Companion tab (which stays open here; pairing is protected by the number). Or connect by cable (nothing to encrypt), or put the phone on Wi-Fi and use Wireless debugging (designed to be encrypted; buddy cannot confirm it). Only if none of these is possible, press Continue anyway: everything the tab shows then crosses the network in the clear (this phone, this session).",
            )],
            Msg::GateUnverified => vec![say(
                "Press Pair the companion's key: this program and the phone show the same number, compare them - that is the proof. Or connect by cable. Only if neither is possible, press Continue without verification (this session): buddy cannot confirm this adb connection is encrypted, and nothing shows who answered.",
            )],
            Msg::PhoneForgotKey => vec![
                Step::Do(PairKey),
                say(
                    "Pair again: a number is shown here and on the phone; compare, then confirm on both. Over a cable is safest. Until then nothing is sent to this phone's companion.",
                ),
            ],
            Msg::PhoneHoldsKey => vec![
                say(
                    "On the phone: open the Axross companion app and tap \"Forget the paired computer\"; then pair here.",
                ),
                Step::Do(PairKey),
            ],
            Msg::PairBusy => vec![
                say(
                    "Wait a moment, or force-stop and reopen the companion app on the phone; then pair again.",
                ),
                Step::Do(PairKey),
            ],
            Msg::PairBadCommit => vec![
                say(
                    "Do not pair on this connection: use a cable, or Wireless debugging, and pair again.",
                ),
                Step::Do(PairKey),
            ],
            Msg::PairPhoneSaidNo => vec![
                Step::Do(PairKey),
                say(
                    "Pair again when you are ready: compare the numbers on both screens, then tap Yes on the phone.",
                ),
            ],
            Msg::PairTimedOut => vec![
                Step::Do(PairKey),
                say(
                    "Wake the phone and open the Axross companion app (the pairing notification is private on a locked screen), then pair again and tap Yes within a minute.",
                ),
            ],
            Msg::PairNumbersDiffer => vec![
                say(
                    "If the numbers differ, someone may be between this computer and the phone: use a cable or Wireless debugging and pair again.",
                ),
                Step::Do(PairKey),
            ],
            Msg::PairWaitingForPhone => vec![
                say(
                    "Tap Yes on the phone now: open the Axross companion app (the notification is private on a locked screen) and compare the number. It stops by itself in a minute.",
                ),
                Step::Do(CancelPairing),
            ],
            Msg::NotAuthenticated(_) => vec![
                Step::Do(PairKey),
                say(
                    "The phone's companion did not prove its key, so nothing was sent. If the companion was reinstalled or its pairing forgotten: on the phone forget the paired computer in the companion app, then pair again here.",
                ),
            ],
            Msg::KeyFileFailed(_) => vec![
                Step::Do(Recheck),
                say(
                    "Try again, or make a new key (the old file is kept aside); every phone paired with the old key must then be paired again.",
                ),
            ],
            Msg::CompanionFailed(_) => vec![
                Step::Do(CompanionTab),
                Step::Do(Recheck),
                say(
                    "Check that the companion app is installed and running on the phone (Companion tab: Install or update), and that the connection to the phone is up.",
                ),
            ],
            Msg::PhoneWaitsForAnswer => vec![
                Step::Do(OpenPhonePage),
                say(
                    "Open the phone's page and answer its question there (Continue anyway, or Continue without verification, or Pair the companion's key); the phone is used by this view after that. On the phone itself nothing needs to be tapped for this.",
                ),
            ],
            Msg::OverAdb {
                companion_proved: true,
            } => vec![say(
                "The companion's channel is encrypted and verified, but this page does not use it: what it shows or sends goes over the adb connection, whose encryption buddy cannot confirm. Next: for private data set up the encrypted connection (Companion tab, with companion 0.5.0 or newer), which carries every page through the companion, or use a cable.",
            )],
            Msg::OverAdb {
                companion_proved: false,
            } => vec![
                Step::Do(PairKey),
                say(
                    "What this page shows or sends goes over the adb connection, whose encryption buddy cannot confirm. Next: pair the companion's key (Companion tab) for the pages that use its encrypted and verified channel, and use a cable for what only adb carries (files, the shell, backups, installs).",
                ),
            ],
            Msg::PhoneOpening => vec![
                Step::Do(Doctor),
                say(
                    "Wait a moment: the phone's details are read now. If it does not open within a minute, unlock the phone and keep it awake, then use the connection doctor.",
                ),
            ],
            Msg::PhoneGone { wireless: true } => vec![
                Step::Do(KnownPhones),
                Step::Do(Doctor),
                say(
                    "Press Connect for the phone in Known phones. If it does not come back: on the phone switch Wireless debugging off and on again (its port changes), or connect the cable once; the connection doctor says what stops it.",
                ),
            ],
            Msg::PhoneGone { wireless: false } => vec![say(
                "Plug the phone in again (try another cable or port), unlock it, and allow USB debugging for this computer if it asks.",
            )],
            Msg::PhoneUnusable(_) => vec![
                Step::Do(Doctor),
                Step::Do(KnownPhones),
                say(
                    "Unlock the phone and tap Allow on the debugging question (Always allow from this computer). A phone on Wi-Fi or Bluetooth: press Connect in Known phones, or pair again; on a cable: unplug and plug in again, or restart the adb server in the connection doctor.",
                ),
            ],
            Msg::PhoneOpenFailed(_) => vec![
                Step::Do(Doctor),
                say(
                    "Press Try again on the phone's page. If it fails again: unlock the phone and keep it awake, check that the connection is still there (a phone on Wi-Fi or Bluetooth: Known phones, Connect), then use the connection doctor.",
                ),
            ],
            Msg::Play { next, .. } => {
                let button = |a, t: &str| vec![Step::Do(a), say(t)];
                match next {
                    Next::InstallTool => button(
                        InstallTool,
                        "Next: press Install tool... and confirm the download.",
                    ),
                    Next::SignIn => button(
                        SignIn,
                        "Next: press Sign in... and paste the account's token.",
                    ),
                    Next::AcceptTerms => {
                        button(ReadTerms, "Next: read the terms below and tick the box.")
                    }
                    Next::ExportFromPhone => button(
                        ExportFromPhone,
                        "Next: Export an app that is installed on a phone (Apps tab, Export APK).",
                    ),
                    Next::AcceptSigner => button(
                        AcceptSigner,
                        "Next: compare the fingerprint, then accept the signer.",
                    ),
                    Next::Retry => {
                        button(FetchAgain, "Next: press Fetch again (nothing was kept).")
                    }
                    Next::Fix(t) | Next::Outside(t) => vec![Step::Say(format!("Next: {t}"))],
                }
            }
            Msg::ProfileNotRead(_) => vec![say(
                "Next: choose the profile under Device profile; or check that the phone is still connected and select it again.",
            )],
            Msg::Relay { next, .. } => {
                if next.is_empty() {
                    Vec::new()
                } else {
                    vec![Step::Say(next.clone())]
                }
            }
            Msg::RelayCarrier => vec![say(
                "Choose the same phone's other entry in the phone list, the one marked \"encrypted channel\".",
            )],
            Msg::RelayDown => vec![say(
                "Open \"Encrypted connection\" on this page: it says what is missing. Or choose the phone's network entry in the list: it asks before anything goes over it in the clear.",
            )],
            Msg::UsbOnly(_) => vec![say(
                "Connect the phone by cable first (this action needs USB: the bootloader, fastboot and recovery have no network), then do it again.",
            )],
            Msg::InputLate => vec![say(
                "Wait a few seconds and do it again. If it stays, stop it and start it again, or use a cable or a better network.",
            )],
        }
    }
}

/// Classifies a connect/pair worker's error string into the catalog (the
/// workers' words stay as they are; the markers they start with decide
/// the steps).
pub fn classify_connect(text: &str) -> Msg {
    if text.starts_with(crate::tlsplan::PLAIN_REFUSED) {
        Msg::PlainRefused(text.to_owned())
    } else if text.starts_with(crate::tlsplan::SDK_UNKNOWN) {
        Msg::SdkUnknown(text.to_owned())
    } else if crate::wifi::is_impostor(text) {
        Msg::NotThePhone(text.to_owned())
    } else if text.contains("did not come up in the ADB server's list") {
        Msg::NotListed(text.to_owned())
    } else if text.contains("internal error") {
        Msg::Internal(text.to_owned())
    } else {
        Msg::ConnectFailed(text.to_owned())
    }
}

/// Words for what the server's start-up outcome was.
pub fn server_outcome(o: &crate::adbstart::Outcome) -> Msg {
    use crate::adbstart::Outcome;
    match o {
        Outcome::Disabled => Msg::ServerStartDisabled,
        Outcome::NotFound => Msg::ServerStartNotFound,
        Outcome::Busy => Msg::ServerRestartFailed(
            "something listens on the adb server's port but does not answer like adb".into(),
        ),
        Outcome::Failed(m) => Msg::ServerRestartFailed(format!("the server did not start: {m}")),
        Outcome::Cancelled => Msg::ServerRestartFailed("the restart was cancelled".into()),
        Outcome::Running(v) | Outcome::Started(v) => Msg::ServerRestartFailed(format!(
            "the server answers (protocol {v}) but was not restarted"
        )),
    }
}

/// A pairing's refusal by the phone, as a message (the code the companion
/// answered).
pub fn pair_refusal(code: Option<&str>, other: &str) -> Msg {
    match code {
        Some("denied") => Msg::PhoneHoldsKey,
        Some("busy") => Msg::PairBusy,
        Some("bad_commit") => Msg::PairBadCommit,
        _ => Msg::PairFailed(other.to_owned()),
    }
}

/// The gate's states as messages (None: nothing is asked).
pub fn gate_msg(g: crate::ui::wifi::Gate) -> Option<Msg> {
    use crate::ui::wifi::Gate;
    match g {
        Gate::Open => None,
        Gate::Plain => Some(Msg::GatePlain),
        Gate::Unverified => Some(Msg::GateUnverified),
        Gate::Carrier => Some(Msg::RelayCarrier),
        Gate::RelayDown => Some(Msg::RelayDown),
    }
}

/// Where a phone stands, as every surface that shows a phone sees it
/// (the page's banner, the several-phones view, the Files tab's other
/// pane, the phone list): ONE enumeration, so a state never reaches a
/// screen without its words and steps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PhoneState {
    Ready,
    /// Open, and its connection waits for the user's answer ([`gate_msg`]).
    WaitingForAnswer,
    Opening,
    /// Not in the adb server's list.
    Gone {
        wireless: bool,
    },
    /// In the list, in a state no service can be opened in.
    Unusable(String),
    /// Opening it failed (the error's words): not "being opened" for ever.
    OpenFailed(String),
    /// It only carries the encrypted connection to the same phone.
    Carrier,
    /// The encrypted connection's transport while it is not up.
    RelayDown,
}

/// One kind per [`PhoneState`] variant, for the tests: [`PhoneState::kind`]
/// and [`PhoneKind::samples`] are matches WITHOUT a wildcard, so a new
/// state does not compile until it has a kind and a sample - and
/// `no_dead_ends` walks every sample (review net-5 R5-6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhoneKind {
    Ready,
    WaitingForAnswer,
    Opening,
    Gone,
    Unusable,
    OpenFailed,
    Carrier,
    RelayDown,
}

impl PhoneKind {
    /// Every kind (the position is checked against [`PhoneKind::index`]).
    pub const ALL: [PhoneKind; 8] = [
        PhoneKind::Ready,
        PhoneKind::WaitingForAnswer,
        PhoneKind::Opening,
        PhoneKind::Gone,
        PhoneKind::Unusable,
        PhoneKind::OpenFailed,
        PhoneKind::Carrier,
        PhoneKind::RelayDown,
    ];

    pub const fn index(self) -> usize {
        match self {
            PhoneKind::Ready => 0,
            PhoneKind::WaitingForAnswer => 1,
            PhoneKind::Opening => 2,
            PhoneKind::Gone => 3,
            PhoneKind::Unusable => 4,
            PhoneKind::OpenFailed => 5,
            PhoneKind::Carrier => 6,
            PhoneKind::RelayDown => 7,
        }
    }

    /// The states of this kind to walk (exhaustive: no wildcard).
    pub fn samples(self) -> Vec<PhoneState> {
        match self {
            PhoneKind::Ready => vec![PhoneState::Ready],
            PhoneKind::WaitingForAnswer => vec![PhoneState::WaitingForAnswer],
            PhoneKind::Opening => vec![PhoneState::Opening],
            PhoneKind::Gone => vec![
                PhoneState::Gone { wireless: true },
                PhoneState::Gone { wireless: false },
            ],
            PhoneKind::Unusable => vec![PhoneState::Unusable("offline".into())],
            PhoneKind::OpenFailed => vec![PhoneState::OpenFailed("no answer".into())],
            PhoneKind::Carrier => vec![PhoneState::Carrier],
            PhoneKind::RelayDown => vec![PhoneState::RelayDown],
        }
    }
}

// (the list is in the order of the indexes, and as long as the last one)
const _: () = {
    let mut i = 0;
    while i < PhoneKind::ALL.len() {
        assert!(PhoneKind::ALL[i].index() == i);
        i += 1;
    }
    assert!(PhoneKind::ALL.len() == PhoneKind::RelayDown.index() + 1);
};

impl PhoneState {
    /// This state's kind (exhaustive).
    pub fn kind(&self) -> PhoneKind {
        match self {
            PhoneState::Ready => PhoneKind::Ready,
            PhoneState::WaitingForAnswer => PhoneKind::WaitingForAnswer,
            PhoneState::Opening => PhoneKind::Opening,
            PhoneState::Gone { .. } => PhoneKind::Gone,
            PhoneState::Unusable(_) => PhoneKind::Unusable,
            PhoneState::OpenFailed(_) => PhoneKind::OpenFailed,
            PhoneState::Carrier => PhoneKind::Carrier,
            PhoneState::RelayDown => PhoneKind::RelayDown,
        }
    }

    /// The state in a word or two, for a row or a switcher line where the
    /// steps are on the page (exhaustive).
    pub fn short(&self) -> String {
        match self {
            PhoneState::Ready => "ready".into(),
            PhoneState::WaitingForAnswer => "waits for your answer".into(),
            PhoneState::Opening => "opening".into(),
            PhoneState::Gone { .. } => "disconnected".into(),
            PhoneState::Unusable(s) => s.clone(),
            PhoneState::OpenFailed(_) => "could not be opened".into(),
            PhoneState::Carrier => "carries the encrypted connection".into(),
            PhoneState::RelayDown => "encrypted connection not up".into(),
        }
    }

    /// What to show where the phone is not usable (None: it is).
    pub fn msg(&self) -> Option<Msg> {
        match self {
            PhoneState::Ready => None,
            PhoneState::WaitingForAnswer => Some(Msg::PhoneWaitsForAnswer),
            PhoneState::Opening => Some(Msg::PhoneOpening),
            PhoneState::Gone { wireless } => Some(Msg::PhoneGone {
                wireless: *wireless,
            }),
            PhoneState::Unusable(s) => Some(Msg::PhoneUnusable(s.clone())),
            PhoneState::OpenFailed(s) => Some(Msg::PhoneOpenFailed(s.clone())),
            PhoneState::Carrier => Some(Msg::RelayCarrier),
            PhoneState::RelayDown => Some(Msg::RelayDown),
        }
    }

    /// Every state, a sample each, for the tests: built from
    /// [`PhoneKind::ALL`] and [`PhoneKind::samples`] (exhaustive).
    pub fn samples() -> Vec<PhoneState> {
        PhoneKind::ALL.iter().flat_map(|k| k.samples()).collect()
    }
}

/// What a known phone's row says of its connection (Known phones). The
/// row has its own buttons (Connect, Forget, Doctor); the words come from
/// here, so no screen words a connection's state on its own (review net-5
/// R5-6).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowState {
    Connected,
    /// Listed by the adb server in a state it cannot be used in.
    Listed(String),
    /// Announced on the network at this address.
    OnNetwork(String),
    /// Out of the list; it is reconnected by itself.
    Lost,
    /// Not seen at all.
    NotSeen,
}

impl RowState {
    pub fn words(&self) -> String {
        match self {
            RowState::Connected => "connected over Wi-Fi".into(),
            RowState::Listed(state) => format!("listed: {state}"),
            RowState::OnNetwork(addr) => format!("on the network at {addr}"),
            RowState::Lost => "lost - reconnecting".into(),
            RowState::NotSeen => "not seen on the network".into(),
        }
    }

    /// Every state once, for the tests.
    pub fn samples() -> Vec<RowState> {
        vec![
            RowState::Connected,
            RowState::Listed("offline".into()),
            RowState::OnNetwork("192.168.1.2:37000".into()),
            RowState::Lost,
            RowState::NotSeen,
        ]
    }
}

/// A companion session error as the message it is (exhaustive).
pub fn companion_error_msg(e: &buddy_companion::Error) -> Msg {
    use buddy_companion::Error;
    match e {
        Error::NotAuthenticated(m) if m.contains("does not know this program's key") => {
            Msg::PhoneForgotKey
        }
        Error::NotAuthenticated(m) => Msg::NotAuthenticated(m.clone()),
        Error::Remote { code, message, .. }
            if code == "denied" && message.contains("paired with a computer's key") =>
        {
            Msg::PhoneHoldsKey
        }
        Error::Remote { .. }
        | Error::Adb(_)
        | Error::Impostor
        | Error::UnknownToken
        | Error::Closed(_)
        | Error::Timeout
        | Error::Protocol(_)
        | Error::NotWritten(_) => Msg::CompanionFailed(e.to_string()),
    }
}

/// A key-file failure as the message it is (exhaustive).
pub fn key_msg(what: &str, kind: crate::companion_key::Kind) -> Msg {
    use crate::companion_key::Kind;
    match kind {
        Kind::Unreadable | Kind::Corrupt | Kind::NotWritable => {
            Msg::KeyFileFailed(crate::companion_key::failure_text(what, kind))
        }
    }
}

/// A connect error of the adb server as the message it is (exhaustive).
pub fn connect_error_msg(e: &buddy_adb::wifi::ConnectError) -> Msg {
    use buddy_adb::wifi::ConnectError;
    match e {
        ConnectError::Unreachable(_) | ConnectError::Failed(_) | ConnectError::Adb(_) => {
            Msg::ConnectFailed(e.to_string())
        }
        ConnectError::NotPaired(_) => Msg::PairFailed(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_message_has_a_step_that_says_something() {
        let all = Msg::all();
        let mut seen = [false; Msg::COUNT];
        for m in &all {
            seen[m.index()] = true;
        }
        assert!(seen.iter().all(|s| *s), "all() misses a message kind");
        assert_eq!(all.len(), Msg::COUNT, "a kind is listed twice");
        for m in all {
            let steps = m.steps();
            assert!(!steps.is_empty(), "{m:?}");
            assert!(
                steps.iter().all(|s| match s {
                    Step::Say(t) => t.len() > 40,
                    Step::Do(a) => !a.label().is_empty(),
                }),
                "{m:?}"
            );
            assert!(!m.text().is_empty(), "{m:?}");
        }
    }

    #[test]
    fn worker_words_are_sorted_into_kinds() {
        assert!(matches!(
            classify_connect(&format!("{}x", crate::tlsplan::PLAIN_REFUSED)),
            Msg::PlainRefused(_)
        ));
        assert!(matches!(
            classify_connect(&format!("{}x", crate::tlsplan::SDK_UNKNOWN)),
            Msg::SdkUnknown(_)
        ));
        assert!(matches!(
            classify_connect(&format!("{}x", crate::wifi::NOT_THE_PHONE)),
            Msg::NotThePhone(_)
        ));
        assert!(matches!(
            classify_connect("the connect ended by an internal error"),
            Msg::Internal(_)
        ));
        assert!(matches!(
            classify_connect("failed to connect: refused"),
            Msg::ConnectFailed(_)
        ));
    }
}
