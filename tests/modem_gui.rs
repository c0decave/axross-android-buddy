//! The Modem tab against the fake phone and its fake modem: the AT channel
//! through the relay, the gate (read-only runs, sensitive is hidden until
//! revealed, active/dangerous/unknown ask unless Research Mode, destructive
//! always asks, identity writers are never sent), the journal, masking,
//! the support matrix - and the tab drawn by kittest, within the frame
//! budget while unsolicited codes flood in.
#![cfg(unix)]

mod common;
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::ui::Tab;
use axross_android_buddy::ui::modem::{Link, ModemPane, Side, View};
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeModem, FakeServer, Phone};
use buddy_modem::support::Verdict;

fn state_dir() -> std::path::PathBuf {
    static ONCE: std::sync::Once = std::sync::Once::new();
    let d = std::env::var_os("TMPDIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join(format!("buddy-modem-state-{}", std::process::id()));
    ONCE.call_once(|| {
        // SAFETY: once, before this binary's workers read them
        unsafe {
            std::env::set_var("BUDDY_STATE_DIR", d.join("state"));
            std::env::set_var("BUDDY_CONFIG_DIR", d.join("config"));
        }
    });
    d
}

struct Gui {
    ctx: egui::Context,
    app: App,
}

impl Gui {
    fn new(f: &FakeServer) -> Gui {
        state_dir();
        let ctx = egui::Context::default();
        let app = App::new(
            &ctx,
            Adb::new(Server::new(f.addr).unwrap()),
            std::env::temp_dir(),
        );
        let mut g = Gui { ctx, app };
        for _ in 0..3 {
            g.frame();
        }
        g
    }

    /// One frame; what it took (CPU, blocked, the wait for a CPU).
    fn frame(&mut self) -> common::Frame {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        };
        let clock = common::FrameClock::start();
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        let took = clock.stop();
        out.textures_delta.clear();
        std::thread::sleep(Duration::from_millis(10));
        took
    }

    fn until(&mut self, limit: Duration, what: &str, mut done: impl FnMut(&App) -> bool) {
        let t = Instant::now();
        while !done(&self.app) {
            assert!(t.elapsed() < limit, "not within {limit:?}: {what}");
            self.frame();
        }
    }

    fn pane(&mut self) -> &mut ModemPane {
        let k = self.app.selected.clone().unwrap();
        &mut self.app.sessions.get_mut(&k).unwrap().modem
    }

    fn serial(&self) -> String {
        self.app.selected.clone().unwrap().serial
    }
}

/// A Pixel 7 with root and a modem behind /dev/umts_router.
fn pixel(m: FakeModem) -> Phone {
    let mut p = Phone::new("Pixel_7").with_modem(m);
    p.props.insert("ro.product.device".into(), "panther".into());
    p.props.insert(
        "gsm.version.baseband".into(),
        "g5300q-241205-250127-B-12973597".into(),
    );
    p
}

/// The phone open, the Modem tab shown, the catalog loaded, the AT channel
/// connected.
fn connected(f: &FakeServer, m: FakeModem) -> Gui {
    f.add_phone("PIXEL7SER", pixel(m));
    let mut g = Gui::new(f);
    g.until(Duration::from_secs(10), "opened", |a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    let k = g.app.selected.clone().unwrap();
    g.app.sessions.get_mut(&k).unwrap().tab = Tab::Modem;
    g.until(Duration::from_secs(20), "catalog and matrix", |a| {
        let m = &a.sessions[a.selected.as_ref().unwrap()].modem;
        m.catalog.is_some() && m.support.is_some()
    });
    assert!(matches!(
        g.pane().support.as_ref().unwrap().as_ref().unwrap().verdict,
        Verdict::Supported
    ));
    let (jobs, dev) = {
        let s = &g.app.sessions[&k];
        (g.app.jobs.clone(), s.device.clone().unwrap())
    };
    g.pane().view = View::Terminal;
    g.pane().connect(
        &jobs,
        Some(k.clone()),
        axross_android_buddy::modem::Kind::Phone(dev),
    );
    g.until(Duration::from_secs(10), "AT channel ready", |a| {
        matches!(
            a.sessions[a.selected.as_ref().unwrap()].modem.link,
            Link::Ready(_)
        )
    });
    g
}

fn answered(g: &mut Gui, command: &str) {
    let c = command.to_owned();
    g.until(Duration::from_secs(10), command, move |a| {
        a.sessions[a.selected.as_ref().unwrap()]
            .modem
            .entries
            .iter()
            .any(|e| e.command == c && e.response.is_some())
    });
}

fn last_text(g: &mut Gui, command: &str) -> String {
    let p = g.pane();
    let i = p
        .entries
        .iter()
        .rposition(|e| e.command == command)
        .unwrap();
    p.entry_text(i)
}

#[test]
fn read_only_runs_and_sensitive_is_hidden_until_revealed() {
    let f = FakeServer::start();
    let m = FakeModem::pixel();
    let mut g = connected(&f, m.clone());
    g.pane().submit("AT+CSQ", "typed", false, false);
    answered(&mut g, "AT+CSQ");
    assert!(last_text(&mut g, "AT+CSQ").contains("+CSQ: 18,99"));
    assert!(g.pane().ask.is_none(), "read-only never asks");
    // sensitive: sent, its answer hidden
    g.pane().submit("AT+CGSN", "typed", false, false);
    answered(&mut g, "AT+CGSN");
    let hidden = last_text(&mut g, "AT+CGSN");
    assert!(!hidden.contains(buddy_fake::modem::IMEI), "{hidden}");
    assert!(hidden.contains("hidden"));
    let i = g
        .pane()
        .entries
        .iter()
        .rposition(|e| e.command == "AT+CGSN")
        .unwrap();
    g.pane().entries[i].revealed = true;
    assert!(last_text(&mut g, "AT+CGSN").contains(buddy_fake::modem::IMEI));
    // a profile: the privacy one runs (sensitive), everything hidden
    g.pane().submit_many(
        &buddy_modem::catalog::profile("privacy")
            .iter()
            .map(|c| (c.to_string(), None))
            .collect::<Vec<_>>(),
        "profile privacy",
        false,
        false,
    );
    answered(&mut g, "AT+GOOGVERIFYIMEISHA");
    let all = g.pane().export_jsonl(false);
    for secret in [buddy_fake::modem::IMEI, buddy_fake::modem::IMSI, "3b4c3b4c"] {
        assert!(!all.contains(secret), "masked export holds {secret}");
    }
    assert!(
        g.pane()
            .export_jsonl(true)
            .contains(buddy_fake::modem::IMEI)
    );
    // the response's debug print has no content either
    let e = g
        .pane()
        .entries
        .iter()
        .find(|e| e.command == "AT+CGSN")
        .unwrap();
    assert!(!format!("{:?}", e.response).contains("3569"));
    assert!(m.got().contains(&"AT+CGSN".to_owned()));
}

#[test]
fn identity_writers_are_never_sent_in_any_mode() {
    let f = FakeServer::start();
    let m = FakeModem::pixel();
    let mut g = connected(&f, m.clone());
    for research in [false, true] {
        g.pane().research = research;
        for c in [
            "AT+SNWRITE=0123456789",
            "AT+EGMR=1,7,\"356938035643809\"",
            "AT+GOOGSETNV=\"CAL.Common.Imei\",\"1\"",
            "AT^PHYNUM=IMEI,356938035643809",
            "AT+GOOGSETFTM=1",
            "AT+CSQ;+SNWRITE=1",
            // the lead's hard limits in the forms a gate could miss
            "AT+GOOGSETNV?",
            "AT+GOOGSETNV=?",
            "AT + GOOGSETNV = \"x\",\"1\"",
            "ATE0+GOOGSETNV=1",
            "AT+CSQ+GOOGSETNV=1",
            "AT+GOOGSETFTM",
            "at+googsetftm=0",
            "ATZ+GOOGSETFTM=1",
            "ATE0+EGMR=1,7,\"1\"",
        ] {
            g.pane().submit(c, "typed", false, false);
            assert!(g.pane().ask.is_none(), "{c}: refused, not asked");
            let p = g.pane();
            let e = p.entries.iter().rev().find(|e| e.command == c).unwrap();
            assert!(e.lines[0].starts_with("not offered"), "{c}");
            assert_eq!(e.job, 0, "{c} never queued");
        }
    }
    for _ in 0..30 {
        g.frame();
    }
    let got = m.got();
    assert!(
        got.iter().all(|c| {
            let u = c.to_ascii_uppercase().replace(' ', "");
            !u.contains("SNWRITE")
                && !u.contains("EGMR")
                && !u.contains("SETNV")
                && !u.contains("PHYNUM")
                && !u.contains("SETFTM")
        }),
        "{got:?}"
    );
}

#[test]
fn destructive_always_asks_even_in_research_mode_and_is_journaled() {
    let f = FakeServer::start();
    let m = FakeModem::pixel();
    let mut g = connected(&f, m.clone());
    g.pane().research = true;
    g.pane().submit("AT+NVFLUSH", "typed", false, false);
    assert!(g.pane().ask.is_some(), "destructive asks in Research Mode");
    for _ in 0..20 {
        g.frame();
    }
    assert!(
        !m.got().contains(&"AT+NVFLUSH".to_owned()),
        "not before the answer"
    );
    // the wrong serial: nothing
    g.until(Duration::from_secs(10), "identity read", |a| {
        a.sessions[a.selected.as_ref().unwrap()]
            .modem
            .ask
            .as_ref()
            .is_some_and(|q| q.identity.is_some())
    });
    g.pane().ask.as_mut().unwrap().typed = "WRONG".into();
    g.pane().ask_yes();
    assert!(g.pane().ask.is_none());
    for _ in 0..20 {
        g.frame();
    }
    assert!(!m.got().contains(&"AT+NVFLUSH".to_owned()));
    // asked again, the right serial: sent, journaled
    g.pane().submit("AT+NVFLUSH", "typed", false, false);
    g.until(Duration::from_secs(10), "identity read", |a| {
        a.sessions[a.selected.as_ref().unwrap()]
            .modem
            .ask
            .as_ref()
            .is_some_and(|q| q.identity.is_some())
    });
    let serial = g.serial();
    g.pane().ask.as_mut().unwrap().typed = serial.clone();
    g.pane().ask_yes();
    answered(&mut g, "AT+NVFLUSH");
    assert!(m.got().contains(&"AT+NVFLUSH".to_owned()));
    let dir = axross_android_buddy::modem::journal_dir();
    let journals: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| std::fs::read_to_string(e.ok()?.path()).ok())
        .collect();
    let j = journals
        .iter()
        .find(|t| t.contains("AT+NVFLUSH"))
        .expect("a journal");
    assert!(j.starts_with("BUDDY-JOURNAL "));
    assert!(j.contains(&serial) || j.contains("umts_router"));
    assert!(j.contains("destructive research"));
    assert!(buddy_fastboot::run::journal::outcome(j) == Some(0), "{j}");
}

#[test]
fn active_asks_without_research_and_runs_with_it() {
    let f = FakeServer::start();
    let m = FakeModem::pixel();
    let mut g = connected(&f, m.clone());
    g.pane().submit("AT+CFUN=0", "typed", false, false);
    assert!(g.pane().ask.is_some());
    g.pane().ask = None; // cancelled
    // twins: nothing that asks
    g.pane().submit("AT+CFUN=0", "typed", true, false);
    assert!(g.pane().ask.is_none());
    for _ in 0..20 {
        g.frame();
    }
    assert!(!m.got().contains(&"AT+CFUN=0".to_owned()));
    // Research Mode: it runs at once, and is journaled
    g.pane().research = true;
    g.pane().submit("AT+CFUN=0", "typed", false, false);
    assert!(g.pane().ask.is_none());
    answered(&mut g, "AT+CFUN=0");
    assert!(m.got().contains(&"AT+CFUN=0".to_owned()));
    // a USSD code always asks, Research Mode or not
    g.pane()
        .submit("AT+CUSD=1,\"*100#\",15", "USSD", false, true);
    assert!(g.pane().ask.is_some());
}

#[test]
fn research_mode_is_per_session_and_never_saved() {
    let p = ModemPane::new(axross_android_buddy::ui::modem::Side::Phone);
    assert!(!p.research, "off at every start");
    let f = FakeServer::start();
    let mut g = connected(&f, FakeModem::pixel());
    g.pane().research = true;
    for _ in 0..5 {
        g.frame();
    }
    let saved = serde_json::to_string(&g.app.settings).unwrap();
    assert!(!saved.to_lowercase().contains("research"), "{saved}");
    let mut back = ModemPane::new(axross_android_buddy::ui::modem::Side::Phone);
    back.carry_view(g.pane());
    assert!(!back.research, "a phone that came back starts without it");
}

#[test]
fn a_phone_outside_the_matrix_is_told_so() {
    let f = FakeServer::start();
    let mut p = Phone::new("Galaxy");
    p.props.insert("ro.product.device".into(), "a54x".into());
    f.add_phone("GALAXY", p);
    let mut g = Gui::new(&f);
    g.until(Duration::from_secs(10), "opened", |a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    let k = g.app.selected.clone().unwrap();
    g.app.sessions.get_mut(&k).unwrap().tab = Tab::Modem;
    g.until(Duration::from_secs(20), "matrix", |a| {
        a.sessions[a.selected.as_ref().unwrap()]
            .modem
            .support
            .is_some()
    });
    let v = g.pane().support.clone().unwrap().unwrap().verdict;
    assert!(matches!(v, Verdict::Unsupported(w) if w.contains("not a Pixel the table knows")));
}

/// The phone opened, the Modem tab shown, until its model is known.
fn detected(p: Phone) -> (FakeServer, Gui) {
    let f = FakeServer::start();
    f.add_phone("MODEL", p);
    let mut g = Gui::new(&f);
    g.until(Duration::from_secs(10), "opened", |a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    let k = g.app.selected.clone().unwrap();
    g.app.sessions.get_mut(&k).unwrap().tab = Tab::Modem;
    g.until(Duration::from_secs(20), "the model", |a| {
        let m = &a.sessions[a.selected.as_ref().unwrap()].modem;
        m.support.is_some() && m.root.is_some()
    });
    (f, g)
}

/// Each Pixel generation through the fake, as the phones give their
/// properties: the model, its modem and the transport the table picks.
#[test]
fn pixel_models_choose_their_transport() {
    use buddy_modem::support::RootHint;
    #[derive(Debug)]
    enum Want {
        Supported,
        Unverified,
        Unsupported(&'static str),
    }
    for (device, soc, baseband, node, want, modem) in [
        (
            "oriole",
            "GS101",
            "g5123b-145971-250103-B-12866815",
            true,
            Want::Supported,
            "Exynos 5123",
        ),
        (
            "husky",
            "Tensor G3",
            "g5300q-260818-261007-B-16536936",
            true,
            Want::Supported,
            "Exynos 5300",
        ),
        (
            "caiman",
            "Tensor G4",
            "g5400c-250101-250201-B-13000000",
            true,
            Want::Unverified,
            "Exynos 5400",
        ),
        (
            "caiman",
            "Tensor G4",
            "g5400c-250101-250201-B-13000000",
            false,
            Want::Unsupported("not there"),
            "Exynos 5400",
        ),
        (
            "mustang",
            "Tensor G5",
            "",
            true,
            Want::Unsupported("MediaTek"),
            "MediaTek",
        ),
        (
            "redfin",
            "SM7250",
            "g7250-00195-220602-B-8730193",
            false,
            Want::Unsupported("Qualcomm"),
            "Qualcomm",
        ),
        (
            "tangorpro",
            "GS201",
            "",
            false,
            Want::Unsupported("no cellular modem"),
            "none",
        ),
    ] {
        let mut p = Phone::new("Pixel");
        if node {
            p = p.with_modem(FakeModem::pixel());
        }
        p.props.insert("ro.product.device".into(), device.into());
        p.props.insert("ro.soc.model".into(), soc.into());
        p.props
            .insert("gsm.version.baseband".into(), baseband.into());
        let (_f, mut g) = detected(p);
        let s = g.pane().support.clone().unwrap().unwrap();
        assert!(s.modem.contains(modem), "{device}: {}", s.modem);
        match (&want, &s.verdict) {
            (Want::Supported, Verdict::Supported) | (Want::Unverified, Verdict::Unverified(_)) => {
                assert_eq!(s.transport, Some("/dev/umts_router"), "{device}");
            }
            (Want::Unsupported(why), Verdict::Unsupported(w)) => {
                assert!(w.contains(why), "{device}: {w}");
                assert_eq!(s.transport, None, "{device}");
            }
            _ => panic!("{device}: {want:?}, got {:?}", s.verdict),
        }
        assert!(s.pixel.is_some(), "{device} is a Pixel");
        let root = g.pane().root;
        assert_eq!(
            root,
            Some(if node {
                RootHint::SuInstalled
            } else {
                RootHint::None
            }),
            "{device}"
        );
    }
}

/// Privacy mode masks phone numbers and cell ids too - in Research Mode,
/// and Reveal does not lift it.
#[test]
fn privacy_mode_masks_numbers_and_cells() {
    let f = FakeServer::start();
    let mut m = FakeModem::pixel();
    m.answers.push((
        "AT+CNUM".into(),
        buddy_fake::Reply::ok(&["+CNUM: \"\",\"+4915112345678\",145"]),
    ));
    let mut g = connected(&f, m);
    let k = g.app.selected.clone().unwrap();
    g.app.sessions.get_mut(&k).unwrap().messages.privacy = true;
    g.frame();
    assert!(g.pane().privacy, "the session's switch reaches the tab");
    g.pane().research = true;
    for c in [
        "AT+CSQ",
        "AT+CREG?",
        "AT+CNUM",
        "AT+CGSN",
        "AT+CMGS=\"+4915112345678\"",
    ] {
        g.pane().submit(c, "typed", false, false);
    }
    answered(&mut g, "AT+CNUM");
    answered(&mut g, "AT+CREG?");
    answered(&mut g, "AT+CGSN");
    let i = g
        .pane()
        .entries
        .iter()
        .rposition(|e| e.command == "AT+CGSN")
        .unwrap();
    g.pane().entries[i].revealed = true;
    for _ in 0..3 {
        g.frame();
    }
    let all: String = (0..g.pane().entries.len())
        .map(|i| g.pane().entry_text(i))
        .collect();
    for secret in ["4915112345678", "0000A1B2", "00C3", buddy_fake::modem::IMEI] {
        assert!(!all.contains(secret), "privacy mode shows {secret}: {all}");
    }
    assert!(
        all.contains("+CSQ: 18,99"),
        "what is not private stays: {all}"
    );
    // off again: Research Mode shows them
    g.app.sessions.get_mut(&k).unwrap().messages.privacy = false;
    g.frame();
    let i = g
        .pane()
        .entries
        .iter()
        .rposition(|e| e.command == "AT+CNUM")
        .unwrap();
    assert!(g.pane().entry_text(i).contains("+4915112345678"));
}

#[test]
fn a_flood_of_unsolicited_codes_stays_within_the_frame_budget() {
    let f = FakeServer::start();
    let mut m = FakeModem::pixel();
    m.urc = Some((1, "+CREG: 1,\"00C3\",\"0000A1B2\",7".into()));
    let mut g = connected(&f, m);
    let t = Instant::now();
    // (the freeze rule: no frame computes long or blocks - the wall time
    // of a frame on a busy machine says nothing of that)
    while t.elapsed() < Duration::from_secs(4) {
        g.frame()
            .check("a flood of codes", Duration::from_millis(100));
    }
    assert!(g.pane().entries.len() > 3, "the codes came in");
}

// --- kittest: the tab as the user sees it ---

mod kittest {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT as _, Queryable};

    type State = Option<App>;

    /// A frame's CPU time on the GUI thread (its blocked time is held to
    /// common::BLOCKED_MAX; a busy machine's wait for a CPU is neither).
    const STEP_CPU: Duration = Duration::from_millis(60);

    /// One frame, within the time budget.
    fn step(h: &mut Harness<'static, State>) {
        let clock = crate::common::FrameClock::start();
        h.step();
        clock.stop().check("a frame", STEP_CPU);
    }

    /// The guard still fires: a frame that sleeps (a blocked GUI thread,
    /// a wait on a worker or a lock) fails, a busy machine does not.
    #[test]
    #[should_panic(expected = "a frame was blocked")]
    fn a_stalled_frame_is_caught() {
        let f = FakeServer::start();
        let mut h = harness(f.addr);
        h.step();
        h.step();
        let clock = crate::common::FrameClock::start();
        std::thread::sleep(Duration::from_millis(300));
        h.step();
        clock.stop().check("a frame", STEP_CPU);
    }

    fn harness(addr: std::net::SocketAddr) -> Harness<'static, State> {
        harness_auto(addr, false)
    }

    fn harness_auto(addr: std::net::SocketAddr, auto: bool) -> Harness<'static, State> {
        Harness::builder()
            .with_size([1300.0, 900.0])
            .allow_missing_glyphs()
            .build_ui_state(
                move |ui, app: &mut State| {
                    let app = app.get_or_insert_with(|| {
                        App::with_settings(
                            ui.ctx(),
                            Adb::new(Server::new(addr).unwrap()),
                            std::env::temp_dir(),
                            axross_android_buddy::settings::Settings {
                                at_autoconnect: auto,
                                ..Default::default()
                            },
                        )
                    });
                    app.logic(ui.ctx());
                    app.ui(ui);
                },
                None,
            )
    }

    /// Frames (each within the budget) until `done`.
    fn until(
        h: &mut Harness<'static, State>,
        limit: Duration,
        what: &str,
        done: impl Fn(&Harness<'static, State>) -> bool,
    ) {
        let t = Instant::now();
        // (the first frames build the window: fonts, the first layout)
        h.step();
        h.step();
        while !done(h) {
            step(h);
            std::thread::sleep(Duration::from_millis(15));
            assert!(t.elapsed() < limit, "not within {limit:?}: {what}");
        }
    }

    /// Without root: the Radio view works and says so, Connect is off and
    /// says why - within the frame budget.
    #[test]
    fn without_root_the_tab_says_what_works() {
        state_dir();
        let f = FakeServer::start();
        let mut p = Phone::new("Pixel_8");
        p.props.insert("ro.product.device".into(), "shiba".into());
        p.props
            .insert("gsm.version.baseband".into(), "g5300q-1".into());
        p.dumpsys
            .insert("telephony.registry".into(), super::REGISTRY.into());
        f.add_phone("NOROOT", p);
        let mut h = harness(f.addr);
        until(&mut h, Duration::from_secs(10), "opened", |h| {
            h.state().as_ref().is_some_and(|a| {
                a.sessions
                    .values()
                    .next()
                    .is_some_and(|s| s.device.is_some())
            })
        });
        h.get_by_label("Modem/AT").click();
        until(
            &mut h,
            Duration::from_secs(20),
            "the radio and the root hint",
            |h| {
                let m = &h
                    .state()
                    .as_ref()
                    .unwrap()
                    .sessions
                    .values()
                    .next()
                    .unwrap()
                    .modem;
                m.root.is_some() && m.info.is_some()
            },
        );
        step(&mut h);
        assert!(h.query_by_label_contains("Why AT needs root").is_some());
        assert!(
            h.query_all_by_label_contains("Why AT needs root")
                .next()
                .is_some()
        );
        assert!(h.query_by_label_contains("Test Network").is_some());
        let connect = h.get_by_label("Connect the AT channel (root)");
        assert!(
            connect.accesskit_node().is_disabled(),
            "no root: Connect is off"
        );
    }

    #[test]
    fn the_tab_shows_the_gate_and_the_research_banner() {
        state_dir();
        let f = FakeServer::start();
        f.add_phone("KT7", pixel(FakeModem::pixel()));
        let mut h = harness(f.addr);
        until(&mut h, Duration::from_secs(10), "opened", |h| {
            h.state().as_ref().is_some_and(|a| {
                a.sessions
                    .values()
                    .next()
                    .is_some_and(|s| s.device.is_some())
            })
        });
        h.get_by_label("Modem/AT").click();
        let t = Instant::now();
        loop {
            step(&mut h);
            std::thread::sleep(Duration::from_millis(15));
            if h.query_by_label("Connect the AT channel (root)").is_some()
                && h.state()
                    .as_ref()
                    .unwrap()
                    .sessions
                    .values()
                    .next()
                    .unwrap()
                    .modem
                    .support
                    .is_some()
            {
                break;
            }
            assert!(t.elapsed() < Duration::from_secs(20), "the tab");
        }
        assert!(
            h.query_by_label_contains("supported: AT through /dev/umts_router (root)")
                .is_some()
        );
        // the model and its modem, and the Pixel table
        h.get_by_label("Model and modem").click();
        step(&mut h);
        step(&mut h);
        assert!(
            h.query_all_by_label_contains("Exynos 5300")
                .next()
                .is_some()
        );
        assert!(
            h.query_by_label_contains("/dev/umts_router as root")
                .is_some()
        );
        h.get_by_label("Pixel models").click();
        step(&mut h);
        step(&mut h);
        assert!(h.query_by_label("Pixel 10 Pro (blazer)").is_some());
        // (closed again: the table pushes the rest down)
        h.get_by_label("Model and modem").click();
        step(&mut h);
        step(&mut h);
        // Research Mode: the banner says what it does
        assert!(h.query_by_label_contains("RESEARCH MODE is on").is_none());
        h.get_by_label("Research Mode (this session)").click();
        step(&mut h);
        step(&mut h);
        assert!(h.query_by_label_contains("RESEARCH MODE is on").is_some());
        // the catalog: every command, with its class and evidence
        h.get_by_label("Catalog").click();
        let t = Instant::now();
        loop {
            step(&mut h);
            std::thread::sleep(Duration::from_millis(15));
            if h.query_by_label("1269 of 1269 commands").is_some() {
                break;
            }
            assert!(t.elapsed() < Duration::from_secs(20), "the catalog listed");
        }
    }
    fn modem<'a>(h: &'a Harness<'static, State>) -> &'a ModemPane {
        &h.state()
            .as_ref()
            .unwrap()
            .sessions
            .values()
            .next()
            .unwrap()
            .modem
    }

    fn modem_mut<'a>(h: &'a mut Harness<'static, State>) -> &'a mut ModemPane {
        &mut h
            .state_mut()
            .as_mut()
            .unwrap()
            .sessions
            .values_mut()
            .next()
            .unwrap()
            .modem
    }

    fn open_modem(f: &FakeServer, auto: bool) -> Harness<'static, State> {
        state_dir();
        let mut h = harness_auto(f.addr, auto);
        until(&mut h, Duration::from_secs(10), "opened", |h| {
            h.state().as_ref().is_some_and(|a| {
                a.sessions
                    .values()
                    .next()
                    .is_some_and(|s| s.device.is_some())
            })
        });
        h.get_by_label("Modem/AT").click();
        h
    }

    fn connected_auto(f: &FakeServer) -> Harness<'static, State> {
        connected_auto_with(f, FakeModem::pixel())
    }

    fn connected_auto_with(f: &FakeServer, m: FakeModem) -> Harness<'static, State> {
        f.add_phone("AUTO7", pixel(m));
        let mut h = open_modem(f, true);
        // (the one-time notice first: su may ask on the phone)
        until(&mut h, Duration::from_secs(20), "the notice", |h| {
            h.query_by_label("Connect by itself").is_some()
        });
        h.get_by_label("Connect by itself").click();
        until(&mut h, Duration::from_secs(30), "auto-connected", |h| {
            matches!(modem(h).link, Link::Ready(_)) && modem(h).catalog.is_some()
        });
        h
    }

    fn select(h: &mut Harness<'static, State>, name: &str) {
        let n = name.to_owned();
        let i = modem(h)
            .catalog
            .as_ref()
            .unwrap()
            .entries
            .iter()
            .position(|e| e.name == n)
            .unwrap();
        let m = modem_mut(h);
        m.view = View::Catalog;
        m.selected = Some(i);
        step(h);
        step(h);
    }

    #[test]
    fn a_rooted_phone_connects_the_at_channel_by_itself() {
        let f = FakeServer::start();
        let h = connected_auto(&f);
        assert!(modem(&h).root.is_some());
    }

    #[test]
    fn no_automatic_connect_without_root_or_when_switched_off_or_after_disconnect() {
        // no root: nothing connects, the card says why, serial is offered
        let f = FakeServer::start();
        let mut p = pixel(FakeModem::pixel());
        p.su = false;
        f.add_phone("NOROOT2", p);
        let mut h = open_modem(&f, true);
        until(&mut h, Duration::from_secs(20), "root hint", |h| {
            modem(h).root.is_some() && modem(h).catalog.is_some()
        });
        for _ in 0..40 {
            step(&mut h);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(modem(&h).link, Link::Idle);
        assert!(h.query_by_label_contains("Why AT needs root").is_some());
        assert!(h.query_by_label_contains("SELinux").is_some());
        h.get_by_label("Serial modem on this computer").click();
        step(&mut h);
        step(&mut h);
        assert!(h.state().as_ref().unwrap().pc_modem_shown);
        // switched off: a rooted phone stays idle
        let f2 = FakeServer::start();
        f2.add_phone("OFF7", pixel(FakeModem::pixel()));
        let mut h = open_modem(&f2, false);
        until(&mut h, Duration::from_secs(20), "root hint", |h| {
            modem(h).root.is_some() && modem(h).support.is_some()
        });
        for _ in 0..40 {
            step(&mut h);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(modem(&h).link, Link::Idle);
        // a Disconnect is not undone by itself
        let f3 = FakeServer::start();
        let mut h = connected_auto(&f3);
        modem_mut(&mut h).disconnect();
        for _ in 0..40 {
            step(&mut h);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(matches!(modem(&h).link, Link::Ended(_)));
        assert!(modem(&h).session.is_none());
    }

    #[test]
    fn the_first_auto_connect_asks_and_a_no_is_honoured() {
        let f = FakeServer::start();
        f.add_phone("ASK1", pixel(FakeModem::pixel()));
        let mut h = open_modem(&f, true);
        until(&mut h, Duration::from_secs(20), "the notice", |h| {
            h.query_by_label("Not by itself").is_some()
        });
        // asked, not connected, nothing answered yet
        for _ in 0..30 {
            step(&mut h);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(modem(&h).link, Link::Idle);
        let serial = h.state().as_ref().unwrap().selected.clone().unwrap().serial;
        assert_eq!(
            h.state().as_ref().unwrap().settings.at_auto_answer(&serial),
            None
        );
        h.get_by_label("Not by itself").click();
        for _ in 0..30 {
            step(&mut h);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(modem(&h).link, Link::Idle, "a no is honoured");
        assert!(h.query_by_label("Not by itself").is_none(), "asked once");
        let a = h.state().as_ref().unwrap();
        assert_eq!(a.settings.at_auto_answer(&serial), Some(false));
        assert!(!format!("{:?}", a.settings.at_auto_no).contains("ASK1"));
    }

    #[test]
    fn a_yes_is_kept_per_phone_and_no_auto_connect_on_the_pc_side() {
        let f = FakeServer::start();
        f.add_phone("PCSIDE1", pixel(FakeModem::pixel()));
        let mut h = open_modem(&f, true);
        until(&mut h, Duration::from_secs(20), "root hint", |h| {
            modem(h).root.is_some() && modem(h).support.is_some()
        });
        let serial = h.state().as_ref().unwrap().selected.clone().unwrap().serial;
        h.state_mut()
            .as_mut()
            .unwrap()
            .settings
            .set_at_auto_answer(&serial, true);
        // (the pane looks at the PC's serial modem: the phone is left alone)
        modem_mut(&mut h).side = Side::Pc;
        for _ in 0..40 {
            step(&mut h);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(modem(&h).link, Link::Idle);
        assert!(modem(&h).session.is_none());
    }

    #[test]
    fn history_is_bounded_masked_and_keeps_refused_lines_gated() {
        let f = FakeServer::start();
        let modem_phone = FakeModem::pixel();
        let mut h = connected_auto_with(&f, modem_phone.clone());
        for i in 0..700 {
            modem_mut(&mut h).remember(&format!("AT+CSQ{i}"));
        }
        assert_eq!(modem(&h).history_cmds().len(), 500);
        assert_eq!(
            modem(&h).history_cmds().last().map(String::as_str),
            Some("AT+CSQ699")
        );
        // an identifier in a line keeps it out of the history
        modem_mut(&mut h).remember("AT+CGSN=352099001761481");
        assert!(
            !modem(&h)
                .history_cmds()
                .iter()
                .any(|c| c.contains("352099001761481"))
        );
        // a refused line is recalled and refused again: nothing is sent
        let before = modem_phone.got().len();
        modem_mut(&mut h).submit("AT+GOOGSETNV=1,2", "typed", false, false);
        let recalled = "AT+GOOGSETNV=1,2".to_owned();
        modem_mut(&mut h).submit(&recalled, "typed", false, false);
        for _ in 0..10 {
            step(&mut h);
        }
        assert!(
            modem(&h)
                .entries
                .iter()
                .all(|e| e.job == 0 || !e.command.contains("GOOGSETNV"))
        );
        // nothing reached the modem, and the gate (not a dead link) refused
        let got = modem_phone.got();
        assert_eq!(got.len(), before, "a refused line was sent: {got:?}");
        assert!(!got.iter().any(|c| c.contains("GOOGSETNV")));
        assert!(
            matches!(modem(&h).link, Link::Ready(_)),
            "the link is alive"
        );
    }

    #[test]
    fn a_category_run_with_a_template_line_sends_the_rest_only() {
        let f = FakeServer::start();
        let mut h = connected_auto(&f);
        let lines = vec![
            ("AT+CGDCONT=<cid>,<type>".to_owned(), None),
            ("AT+CSQ".to_owned(), None),
        ];
        modem_mut(&mut h).submit_many(&lines, "category", false, false);
        until(&mut h, Duration::from_secs(10), "CSQ answered", |h| {
            modem(h)
                .entries
                .iter()
                .any(|e| e.command == "AT+CSQ" && e.response.is_some())
        });
        let m = modem(&h);
        assert!(
            m.entries
                .iter()
                .all(|e| e.job == 0 || !e.command.contains("<cid>")),
            "the template line was sent"
        );
        assert!(!m.history_cmds().iter().any(|c| c.contains("<cid>")));
    }

    #[test]
    fn catalog_run_lands_in_the_transcript_and_the_history_masked() {
        let f = FakeServer::start();
        let mut h = connected_auto(&f);
        select(&mut h, "AT+CSQ");
        h.get_by_label("Run").click();
        until(&mut h, Duration::from_secs(10), "answer", |h| {
            modem(h)
                .entries
                .iter()
                .any(|e| e.command == "AT+CSQ" && e.response.is_some())
        });
        assert_eq!(modem(&h).view, View::Terminal);
        assert_eq!(
            modem(&h).history_cmds().last().map(String::as_str),
            Some("AT+CSQ")
        );
        // a sensitive one: its answer stays masked in the transcript
        select(&mut h, "AT+CGSN");
        h.get_by_label("Run").click();
        until(&mut h, Duration::from_secs(10), "answer", |h| {
            modem(h)
                .entries
                .iter()
                .any(|e| e.command == "AT+CGSN" && e.response.is_some())
        });
        let m = modem(&h);
        let i = m
            .entries
            .iter()
            .rposition(|e| e.command == "AT+CGSN")
            .unwrap();
        assert!(!m.entry_text(i).contains(buddy_fake::modem::IMEI));
        assert!(m.history_cmds().contains(&"AT+CGSN".to_owned()));
    }

    #[test]
    fn a_template_goes_in_with_placeholders_and_is_never_sent_as_it_is() {
        let f = FakeServer::start();
        let mut h = connected_auto(&f);
        select(&mut h, "AT+CGDCONT");
        assert!(
            h.get_by_label("Run").accesskit_node().is_disabled(),
            "no invocation: Run is off"
        );
        h.get_by_label("Template into the terminal").click();
        step(&mut h);
        step(&mut h);
        let m = modem(&h);
        assert_eq!(m.view, View::Terminal);
        assert!(m.input.starts_with("AT+CGDCONT=<cid>"), "{}", m.input);
        assert!(buddy_modem::catalog::has_placeholders(&m.input));
        // sending it as it is: refused with a note, nothing queued
        let line = m.input.clone();
        let before = m.entries.len();
        modem_mut(&mut h).submit(&line, "typed", false, false);
        let m = modem(&h);
        assert!(m.entries.len() > before);
        assert!(m.entries.iter().all(|e| e.job == 0 || e.command != line));
    }

    #[test]
    fn refused_entries_stay_refused() {
        let f = FakeServer::start();
        let mut h = connected_auto(&f);
        select(&mut h, "AT+GOOGSETNV");
        assert!(h.get_by_label("Run").accesskit_node().is_disabled());
        let b = h
            .query_all_by_label_contains("into the terminal")
            .next()
            .unwrap();
        assert!(b.accesskit_node().is_disabled());
        // not by hand either
        modem_mut(&mut h).submit("AT+GOOGSETNV=1,2", "typed", false, false);
        for _ in 0..10 {
            step(&mut h);
        }
        assert!(
            modem(&h)
                .entries
                .iter()
                .all(|e| e.job == 0 || !e.command.contains("GOOGSETNV"))
        );
    }
}

/// `dumpsys telephony.registry` of an Android 14 Pixel on LTE (AOSP's
/// toStrings, cut to what the Radio view reads).
const REGISTRY: &str = "last known state:
  Phone Id=0
  mServiceState={mVoiceRegState=0(IN_SERVICE), mDataRegState=0(IN_SERVICE), mChannelNumber=1300, mOperatorAlphaLong=Test Network, mOperatorAlphaShort=Test, getRilVoiceRadioTechnology=14(LTE), getRilDataRadioTechnology=14(LTE), isUsingCarrierAggregation=false, mNetworkRegistrationInfos=[NetworkRegistrationInfo{ domain=PS transportType=WWAN registrationState=HOME roamingType=NOT_ROAMING accessNetworkTechnology=LTE rejectCause=0 emergencyEnabled=false availableServices=[DATA] cellIdentity=CellIdentityLte:{ mCi=*** mPci=*** mTac=*** mEarfcn=1300 mBands=[3] mBandwidth=20000 mMcc=001 mMnc=01 mAlphaLong=Test Network mAlphaShort=Test mAdditionalPlmns={} mCsgInfo=null} nrState=NONE rRplmn=00101 isUsingCarrierAggregation=false}], mNrFrequencyRange=0}
  mSignalStrength=SignalStrength:{mCdma=CellSignalStrengthCdma: cdmaDbm=2147483647 cdmaEcio=2147483647 evdoDbm=2147483647 evdoEcio=2147483647 evdoSnr=2147483647 level=0,mGsm=CellSignalStrengthGsm: rssi=2147483647 ber=2147483647 mTa=2147483647 mLevel=0,mWcdma=CellSignalStrengthWcdma: ss=2147483647 ber=2147483647 rscp=2147483647 ecno=2147483647 level=0,mTdscdma=CellSignalStrengthTdscdma: rssi=2147483647 ber=2147483647 rscp=2147483647 level=0,mLte=CellSignalStrengthLte: rssi=-65 rsrp=-96 rsrq=-11 rssnr=14 cqiTableIndex=2147483647 cqi=2147483647 ta=2147483647 level=3 parametersUseForLevel=0,mNr=CellSignalStrengthNr:{ csiRsrp = 2147483647 csiRsrq = 2147483647 csiCqiTableIndex = 2147483647 csiCqiReport = [] ssRsrp = 2147483647 ssRsrq = 2147483647 ssSinr = 2147483647 level = 0 parametersUseForLevel = 0 timingAdvance = 2147483647 },primary=CellSignalStrengthLte,voice RAT=13,data RAT=13}
  mCellInfo=[CellInfoLte:{mRegistered=YES mTimeStamp=1234567890ns mCellConnectionStatus=1 CellIdentityLte:{ mCi=26893313 mPci=287 mTac=48003 mEarfcn=1300 mBands=[3] mBandwidth=20000 mMcc=001 mMnc=01 mAlphaLong=Test Network mAlphaShort=Test mAdditionalPlmns={} mCsgInfo=null} CellSignalStrengthLte: rssi=-65 rsrp=-96 rsrq=-11 rssnr=14 cqiTableIndex=2147483647 cqi=2147483647 ta=2147483647 level=3 parametersUseForLevel=0}, CellInfoLte:{mRegistered=NO mTimeStamp=1234567890ns mCellConnectionStatus=0 CellIdentityLte:{ mCi=2147483647 mPci=101 mTac=2147483647 mEarfcn=6300 mBands=[] mBandwidth=2147483647 mMcc=null mMnc=null mAlphaLong= mAlphaShort= mAdditionalPlmns={} mCsgInfo=null} CellSignalStrengthLte: rssi=2147483647 rsrp=-110 rsrq=-14 rssnr=2147483647 cqiTableIndex=2147483647 cqi=2147483647 ta=2147483647 level=1 parametersUseForLevel=0}]
  mTelephonyDisplayInfo=TelephonyDisplayInfo {network=LTE, overrideNetwork=NONE, isRoaming=false}
";

#[test]
fn the_radio_without_root_and_its_signal_history() {
    let f = FakeServer::start();
    let mut p = pixel(FakeModem::pixel());
    p.su = false;
    p.dumpsys
        .insert("telephony.registry".into(), REGISTRY.into());
    p.props
        .insert("gsm.operator.alpha".into(), "Test Network".into());
    p.props
        .insert("gsm.operator.numeric".into(), "00101".into());
    p.props.insert("gsm.network.type".into(), "LTE".into());
    p.props.insert("gsm.sim.state".into(), "READY".into());
    f.add_phone("RADIO", p);
    let mut g = Gui::new(&f);
    g.until(Duration::from_secs(10), "opened", |a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    let k = g.app.selected.clone().unwrap();
    g.app.sessions.get_mut(&k).unwrap().tab = Tab::Modem;
    g.until(Duration::from_secs(20), "two samples", |a| {
        a.sessions[a.selected.as_ref().unwrap()].modem.history.len() >= 2
    });
    let info = g.pane().info.clone().unwrap();
    let sim = &info.sims[0];
    assert_eq!(sim.operator.as_deref(), Some("Test Network"));
    assert_eq!(sim.signal.rsrp, Some(-96));
    assert_eq!(sim.signal.sinr, Some(14));
    assert!(
        info.cells
            .iter()
            .any(|c| c.registered && c.pci == Some(287) && c.arfcn == Some(1300))
    );
    assert!(
        info.cells
            .iter()
            .any(|c| !c.registered && c.pci == Some(101))
    );
    assert!(g.pane().reading());
    // another tab: the reads stop
    g.app.sessions.get_mut(&k).unwrap().tab = Tab::Files;
    g.frame();
    assert!(!g.pane().reading());
}

/// A devinfo image: an IMEI and the boot mode among its PS tags.
fn devinfo_image() -> Vec<u8> {
    let mut img = vec![0u8; 8192];
    img[..4].copy_from_slice(b"DEVI");
    let mut off = 128;
    for (name, value) in [("imei1", "356938035643809"), ("bootmode", "normal")] {
        let mut n = name.as_bytes().to_vec();
        n.push(0);
        let len = n.len() + value.len();
        img[off..off + 4].copy_from_slice(b"DIUS");
        img[off + 4..off + 8].copy_from_slice(&(len as u32).to_le_bytes());
        img[off + 8..off + 12].copy_from_slice(&(n.len() as u32).to_le_bytes());
        img[off + 12..off + 12 + n.len()].copy_from_slice(&n);
        img[off + 12 + n.len()..off + 12 + len].copy_from_slice(value.as_bytes());
        off += 12 + len;
    }
    let pad = 4096 - off - 12;
    img[off..off + 4].copy_from_slice(b"DIFR");
    img[off + 4..off + 8].copy_from_slice(&(pad as u32).to_le_bytes());
    img
}

#[test]
fn devinfo_is_read_masked_and_never_written() {
    let f = FakeServer::start();
    let mut p = pixel(FakeModem::pixel());
    p.devinfo = Some(devinfo_image());
    let id = f.add_phone("DEVINFO", p);
    let mut g = Gui::new(&f);
    g.until(Duration::from_secs(10), "opened", |a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    let k = g.app.selected.clone().unwrap();
    let (jobs, dev) = (
        g.app.jobs.clone(),
        g.app.sessions[&k].device.clone().unwrap(),
    );
    axross_android_buddy::modem::devinfo(&jobs, k.clone(), dev);
    g.until(Duration::from_secs(10), "devinfo", |a| {
        a.sessions[a.selected.as_ref().unwrap()]
            .modem
            .devinfo
            .is_some()
    });
    let r = g.pane().devinfo.clone().unwrap().unwrap();
    let shown = buddy_modem::devinfo::to_txt(&buddy_modem::devinfo::masked(&r));
    assert!(!shown.contains("356938035643809"), "{shown}");
    assert!(shown.contains("bootmode"));
    assert!(
        buddy_modem::devinfo::to_txt(&r).contains("356938035643809"),
        "an export is unmasked"
    );
    // only read: no write, no dd of=, no boot mode change
    let ph = f.phone(id);
    for c in &ph.lock().unwrap().commands {
        assert!(
            !c.contains("of=") && !c.contains("setpsval") && !c.contains("bootmode"),
            "{c}"
        );
    }
}

#[test]
fn the_companions_telephony_info_is_merged() {
    let f = FakeServer::start();
    let c = buddy_fake::FakeCompanion {
        telephony_info: Some(serde_json::json!({
            "subscriptions": [{
                "sub_id": 1, "slot_index": 0, "operator_name": "Companion Net",
                "operator_numeric": "00101", "sim_state": "ready", "roaming": false,
                "data_network_type": "lte", "voice_network_type": "lte",
                "override_network_type": null,
                "signal": {"level": 4, "lte": {"rsrp": -80, "rsrq": -9, "rssnr": 20, "rssi": -60},
                           "nr": null, "gsm": null, "wcdma": null}
            }],
            "cells": null, "cells_reason": "no_location_permission"
        })),
        ..buddy_fake::FakeCompanion::default()
    };
    let mut p = pixel(FakeModem::pixel()).with_companion(c);
    p.dumpsys
        .insert("telephony.registry".into(), REGISTRY.into());
    f.add_phone("COMP", p);
    let mut g = Gui::new(&f);
    g.until(Duration::from_secs(10), "opened", |a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    let k = g.app.selected.clone().unwrap();
    {
        let s = g.app.sessions.get_mut(&k).unwrap();
        s.screen.use_companion = true;
        s.screen.allow_unpinned = true;
        s.tab = Tab::Modem;
    }
    g.until(Duration::from_secs(30), "the companion's values", |a| {
        a.sessions[a.selected.as_ref().unwrap()]
            .modem
            .info
            .as_ref()
            .is_some_and(|i| i.sources.iter().any(|s| s.contains("companion")))
    });
    let info = g.pane().info.clone().unwrap();
    assert_eq!(
        info.sims[0].signal.rsrp,
        Some(-80),
        "the companion's value wins"
    );
    // the cells still come from dumpsys
    assert!(info.cells.iter().any(|c| c.pci == Some(287)));
}
