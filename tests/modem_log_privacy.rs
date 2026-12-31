//! The Modem tab at trace level (the most the program logs): planted
//! identifiers - an IMEI, IMSI and ICCID the fake modem answers, a phone
//! number in an answer and in a journaled command, cell ids and area codes
//! in an answer and in `dumpsys telephony.registry` - go through the
//! terminal, the radio view and the journal of modem changes, and none of
//! them is in any file the program wrote after (the log, the journal, the
//! settings). The log is the user's alone (0600).
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::ui::Tab;
use axross_android_buddy::ui::modem::{Link, View};
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeModem, FakeServer, Phone, Reply};

const NUMBER: &str = "+15550001234";
const NUMBER_DIGITS: &str = "5550001234";
/// A cell's area code and id in a registration answer.
const LAC: &str = "7E5A";
const CELL: &str = "0BADCE11";
/// A cell id and area code in the registry dump.
const REG_CI: &str = "987654321";
const REG_TAC: &str = "60917";

fn frame(ctx: &egui::Context, app: &mut App) {
    let raw = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 800.0),
        )),
        ..Default::default()
    };
    let mut out = ctx.run_ui(raw, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
    std::thread::sleep(Duration::from_millis(10));
}

fn until(ctx: &egui::Context, app: &mut App, what: &str, done: impl Fn(&App) -> bool) {
    let t = Instant::now();
    while !done(app) {
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "not within 20 s: {what}"
        );
        frame(ctx, app);
    }
}

fn walk(d: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(d) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk(&p, out);
        } else {
            out.push(p);
        }
    }
}

#[test]
fn the_modem_tab_logs_no_identifier_number_or_cell() {
    let base = buddy_fake::scratch::shared(format!("buddy-modem-log-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let logs = base.join("logs");
    std::fs::create_dir_all(base.join("pc")).unwrap();
    // SAFETY: set before any worker of this binary reads them (one test)
    unsafe {
        std::env::set_var("BUDDY_STATE_DIR", base.join("state"));
        std::env::set_var("BUDDY_CONFIG_DIR", base.join("config"));
    }
    axross_android_buddy::logfile::init(axross_android_buddy::logfile::Options {
        level: log::LevelFilter::Trace,
        stderr: false,
        paths: false,
        dir: Some(logs.clone()),
    })
    .unwrap();

    let f = FakeServer::start();
    let mut m = FakeModem::pixel();
    m.answers.insert(
        0,
        (
            "AT+CNUM".into(),
            Reply::ok(&[&format!("+CNUM: \"\",\"{NUMBER}\",145")]),
        ),
    );
    m.answers.insert(
        0,
        (
            "AT+CREG?".into(),
            Reply::ok(&[&format!("+CREG: 2,1,\"{LAC}\",\"{CELL}\",7")]),
        ),
    );
    m.answers
        .insert(0, (format!("AT+CCFC=0,3,\"{NUMBER}\""), Reply::ok(&[])));
    m.urc = Some((300, format!("+CREG: 1,\"{LAC}\",\"{CELL}\",7")));
    let mut p = Phone::new("Pixel_7").with_modem(m.clone());
    p.props.insert("ro.product.device".into(), "panther".into());
    p.props.insert(
        "gsm.version.baseband".into(),
        "g5300q-241205-250127-B-12973597".into(),
    );
    p.dumpsys.insert(
        "telephony.registry".into(),
        format!(
            "last known state:\n  Phone Id=0\n  mCellInfo=[CellInfoLte:{{mRegistered=YES mTimeStamp=1ns mCellConnectionStatus=1 CellIdentityLte:{{ mCi={REG_CI} mPci=287 mTac={REG_TAC} mEarfcn=1300 mBands=[3] mBandwidth=20000 mMcc=001 mMnc=01 mAlphaLong=Test Network mAlphaShort=Test mAdditionalPlmns={{}} mCsgInfo=null}} CellSignalStrengthLte: rssi=-65 rsrp=-96 rsrq=-11 rssnr=14 cqiTableIndex=2147483647 cqi=2147483647 ta=2147483647 level=3 parametersUseForLevel=0}}]\n"
        ),
    );
    f.add_phone("MODEMLOG", p);

    let ctx = egui::Context::default();
    let mut app = App::new(
        &ctx,
        Adb::new(Server::new(f.addr).unwrap()),
        base.join("pc"),
    );
    until(&ctx, &mut app, "opened", |a| {
        a.sessions
            .values()
            .next()
            .is_some_and(|s| s.device.is_some())
    });
    let key = app.selected.clone().unwrap();
    // the radio, without root: the registry's cell read
    app.sessions.get_mut(&key).unwrap().tab = Tab::Modem;
    until(&ctx, &mut app, "the radio and the catalog", |a| {
        let m = &a.sessions[&key].modem;
        m.catalog.is_some()
            && m.support.is_some()
            && m.info.as_ref().is_some_and(|i| !i.cells.is_empty())
    });
    // the AT terminal, Research Mode on (everything unmasked on screen)
    let (jobs, dev) = (app.jobs.clone(), app.sessions[&key].device.clone().unwrap());
    {
        let m = &mut app.sessions.get_mut(&key).unwrap().modem;
        m.view = View::Terminal;
        m.research = true;
        m.connect(
            &jobs,
            Some(key.clone()),
            axross_android_buddy::modem::Kind::Phone(dev),
        );
    }
    until(&ctx, &mut app, "the AT channel", |a| {
        matches!(a.sessions[&key].modem.link, Link::Ready(_))
    });
    let ccfc = format!("AT+CCFC=0,3,\"{NUMBER}\"");
    {
        let m = &mut app.sessions.get_mut(&key).unwrap().modem;
        for c in [
            "AT+CGSN",
            "AT+CIMI",
            "AT+ICCID?",
            "AT+CNUM",
            "AT+CREG?",
            "AT+GOOGGETIMEISHA",
            // active: journaled (Research Mode runs it without asking)
            ccfc.as_str(),
            // refused: never sent, said in the window
            "AT+GOOGSETNV=\"CAL.Common.Imei\",\"356938035643809\"",
        ] {
            m.submit(c, "typed", false, false);
        }
    }
    until(&ctx, &mut app, "the answers", |a| {
        let e = &a.sessions[&key].modem.entries;
        e.iter().any(|e| e.command == ccfc && e.response.is_some())
            && e.iter()
                .any(|e| e.command == "AT+CNUM" && e.response.is_some())
    });
    for _ in 0..40 {
        frame(&ctx, &mut app);
    }
    // (it ran: the screen, unmasked in Research Mode, has what the files
    // must not)
    let shown: String = {
        let m = &app.sessions[&key].modem;
        (0..m.entries.len()).map(|i| m.entry_text(i)).collect()
    };
    assert!(shown.contains(NUMBER) && shown.contains(CELL), "{shown}");
    assert!(shown.contains(buddy_fake::modem::IMEI));
    app.sessions.get_mut(&key).unwrap().modem.disconnect();
    for _ in 0..10 {
        frame(&ctx, &mut app);
    }
    drop(app);
    f.close_streams(None);

    let file = logs.join(axross_android_buddy::logfile::FILE_NAME);
    let t = Instant::now();
    loop {
        let t2 = std::fs::read_to_string(&file).unwrap_or_default();
        if t2.contains("modem: AT channel ready") && t2.contains("modem: a command ended") {
            break;
        }
        assert!(
            t.elapsed() < Duration::from_secs(10),
            "the log lacks the modem's lines:\n{t2}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut files = Vec::new();
    walk(&base, &mut files);
    let journal = files
        .iter()
        .find(|p| {
            std::fs::read_to_string(p)
                .unwrap_or_default()
                .contains("AT+CCFC")
        })
        .expect("the active command was journaled");
    assert!(journal.starts_with(base.join("state")), "{journal:?}");
    for p in &files {
        let Ok(text) = std::fs::read_to_string(p) else {
            continue;
        };
        for secret in [
            buddy_fake::modem::IMEI,
            buddy_fake::modem::IMSI,
            buddy_fake::modem::ICCID,
            "89001012345678",
            &"3b4c".repeat(16),
            NUMBER,
            NUMBER_DIGITS,
            LAC,
            CELL,
            REG_CI,
            REG_TAC,
        ] {
            assert!(
                !text.contains(secret),
                "{secret:?} is in {p:?}:\n{}",
                text.lines()
                    .filter(|l| l.contains(secret))
                    .collect::<Vec<_>>()
                    .join("\n")
            );
        }
    }
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("TRACE"), "{text}");
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "the log file's mode");
    let _ = std::fs::remove_dir_all(&base);
}
