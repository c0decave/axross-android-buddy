//! 0.2.0 in the real window, against two and three fake phones: the Files
//! tab's left pane showing another phone (a copy with F5 and a move with F6
//! from phone to phone - the move asked once, naming both phones), each
//! phone's colour and name in the panes and the job rows, and the
//! several-phones view (an install, a push and a restart on three phones
//! with one of them failing, a twin under the twin rules). Every frame is
//! timed: the GUI never waits for a phone, however slow it answers.
#![cfg(unix)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::jobs::DeviceKey;
use axross_android_buddy::multi::MultiAct;
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, RebootTarget, Server};
use buddy_device::files::Conflict;
use buddy_fake::{FakeServer, Node, Phone};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

type State = Option<App>;

/// A frame's CPU time on the GUI thread at most (a debug build, the
/// software renderer's tree; a blocking call would be the phone's delay).
const FRAME_CPU: Duration = Duration::from_millis(300);
/// ... and its wall time (a loaded machine's scheduling included); the
/// phones here answer in no less than 400 ms a request.
const FRAME_WALL: Duration = Duration::from_millis(1500);

fn thread_cpu() -> Duration {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: a valid timespec to write into, a clock id libc defines
    let r = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
    assert_eq!(r, 0);
    Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32)
}

fn tmpdir(name: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let d = base.join(format!("buddy-mpgui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn harness(addr: std::net::SocketAddr, home: PathBuf) -> Harness<'static, State> {
    Harness::builder()
        .with_size([1400.0, 900.0])
        .allow_missing_glyphs()
        .build_ui_state(
            move |ui, app: &mut State| {
                let app = app.get_or_insert_with(|| {
                    let mut a = App::with_settings(
                        ui.ctx(),
                        Adb::new(Server::new(addr).unwrap()),
                        home.clone(),
                        Default::default(),
                    );
                    a.settings_file = home.join(".buddy-settings.json");
                    a
                });
                app.logic(ui.ctx());
                app.ui(ui);
            },
            None,
        )
}

fn app<'a>(h: &'a Harness<'_, State>) -> &'a App {
    h.state().as_ref().unwrap()
}

fn app_mut<'a>(h: &'a mut Harness<'_, State>) -> &'a mut App {
    h.state_mut().as_mut().unwrap()
}

/// One frame, timed: its CPU time on this thread and its wall time.
fn step(h: &mut Harness<'_, State>) {
    let (c, t) = (thread_cpu(), Instant::now());
    h.step();
    let (cpu, wall) = (thread_cpu() - c, t.elapsed());
    assert!(cpu < FRAME_CPU, "a frame took {cpu:?} of CPU");
    assert!(wall < FRAME_WALL, "a frame took {wall:?}: the GUI waited");
}

fn until(
    h: &mut Harness<'_, State>,
    what: &str,
    mut done: impl FnMut(&Harness<'_, State>) -> bool,
) {
    let t = Instant::now();
    while !done(h) {
        assert!(
            t.elapsed() < Duration::from_secs(40),
            "not within 40 s: {what}"
        );
        step(h);
        std::thread::sleep(Duration::from_millis(10));
    }
    step(h);
}

fn key(serial: &str, id: u64) -> DeviceKey {
    DeviceKey {
        serial: serial.into(),
        transport_id: Some(id),
    }
}

fn file(f: &FakeServer, id: u64, path: &[u8]) -> Option<Vec<u8>> {
    match f.phone(id).lock().unwrap().files.get(path) {
        Some(Node::File { data, .. }) => Some(data.clone()),
        _ => None,
    }
}

fn has(h: &Harness<'_, State>, label: &str) -> bool {
    h.query_all_by_label_contains(label).next().is_some()
}

#[test]
fn files_go_from_phone_to_phone_in_the_files_tab_and_the_gui_never_waits() {
    let f = FakeServer::start();
    let ida = f.add_phone("PHONEA", Phone::new("Pixel"));
    let mut pb = Phone::new("Galaxy");
    pb.files.insert(
        b"/sdcard/Download/b-note.txt".to_vec(),
        Node::file(b"a note on B"),
    );
    pb.files.insert(
        b"/sdcard/Download/b-move.txt".to_vec(),
        Node::file(b"moved from B"),
    );
    let idb = f.add_phone("PHONEB", pb);
    // (phone B answers slowly: a frame that waited for it would show)
    let home = tmpdir("p2p");
    let mut h = harness(f.addr, home);
    let (ka, kb) = (key("PHONEA", ida), key("PHONEB", idb));
    until(&mut h, "two phones listed", |h| app(h).devices.len() == 2);
    app_mut(&mut h).selected = Some(ka.clone());
    until(&mut h, "A opened", |h| {
        app(h)
            .sessions
            .get(&ka)
            .is_some_and(|s| s.ready().is_some())
    });
    app_mut(&mut h).sessions.get_mut(&ka).unwrap().tab = Tab::Files;
    step(&mut h);
    // the left pane's picker: "This computer" or another phone
    assert!(has(&h, "This computer"), "the left pane's source picker");
    f.phone(idb).lock().unwrap().sync_delay_us = 400_000;
    f.phone(idb).lock().unwrap().shell_delay_ms = 400;
    let tb = app(&h).tags().into_iter().find(|t| t.key == kb).unwrap();
    assert!(tb.name().starts_with("Galaxy · #"), "{}", tb.name());
    app_mut(&mut h)
        .sessions
        .get_mut(&ka)
        .unwrap()
        .files
        .show_left(Some(&tb));
    // B is opened for the pane (it was not selected), and listed slowly
    for _ in 0..5 {
        step(&mut h);
    }
    until(&mut h, "B opened for the left pane", |h| {
        app(h)
            .sessions
            .get(&kb)
            .is_some_and(|s| s.ready().is_some())
    });
    {
        let a = app_mut(&mut h);
        let jobs = a.jobs.clone();
        let s = a.sessions.get_mut(&ka).unwrap();
        s.files.open_other_folder(&jobs, &ka, b"/sdcard/Download");
    }
    until(&mut h, "B's folder listed in the left pane", |h| {
        app(h).sessions[&ka]
            .files
            .peer
            .as_ref()
            .is_some_and(|p| p.listing.items.iter().any(|e| e.name == b"b-note.txt"))
    });
    // (the other phone's pane has the ".." row too - merged from 0.2.0's
    // ".." row and this pane - and not at its root)
    step(&mut h);
    assert!(
        app(&h).sessions[&ka]
            .files
            .peer
            .as_ref()
            .is_some_and(|p| p.listing.up),
        "no \"..\" row in the other phone's pane"
    );
    assert!(has(&h, "Galaxy · #"), "the left pane names phone B");
    assert!(
        has(&h, "Copy to Pixel · #"),
        "the toolbar names both phones"
    );
    // F5 on the left pane: B's file to A's folder
    let i = app(&h).sessions[&ka]
        .files
        .peer
        .as_ref()
        .unwrap()
        .listing
        .index_of(b"b-note.txt")
        .unwrap();
    app_mut(&mut h)
        .sessions
        .get_mut(&ka)
        .unwrap()
        .files
        .select(false, i);
    step(&mut h);
    h.key_press(egui::Key::F5);
    step(&mut h);
    until(&mut h, "the copy from B to A ends", |h| {
        app(h).sessions[&ka]
            .files
            .transfers
            .iter()
            .any(|t| t.result.is_some())
    });
    let row = app(&h).sessions[&ka].files.transfers.last().unwrap();
    assert!(
        matches!(&row.result, Some(Ok(r)) if r.files == 1 && r.hashed == 1),
        "{:?}",
        row.result
    );
    assert!(row.label.contains("from Galaxy"), "{}", row.label);
    assert_eq!(
        row.marks.len(),
        2,
        "the row marks both phones: {:?}",
        row.marks
    );
    assert_eq!(
        file(&f, ida, b"/sdcard/b-note.txt").as_deref(),
        Some(&b"a note on B"[..])
    );
    // F6: a move between two phones is asked, naming both
    until(&mut h, "B's folder listed again", |h| {
        app(h).sessions[&ka].files.peer.as_ref().is_some_and(|p| {
            p.listing.loading_since.is_none()
                && p.listing.items.iter().any(|e| e.name == b"b-move.txt")
        })
    });
    let i = app(&h).sessions[&ka]
        .files
        .peer
        .as_ref()
        .unwrap()
        .listing
        .index_of(b"b-move.txt")
        .unwrap();
    app_mut(&mut h)
        .sessions
        .get_mut(&ka)
        .unwrap()
        .files
        .select(false, i);
    step(&mut h);
    h.key_press(egui::Key::F6);
    step(&mut h);
    assert!(
        app(&h).ask.is_some(),
        "a move between phones is asked first"
    );
    assert_eq!(app(&h).ask.as_ref().unwrap().more.len(), 1);
    until(&mut h, "both phones checked in the question", |h| {
        let a = app(h).ask.as_ref().unwrap();
        a.identity.is_some() && a.more.iter().all(|m| m.identity.is_some())
    });
    assert!(has(&h, "Phones:"), "the question lists the phones");
    assert!(has(&h, "PHONEB"), "B by its serial in the question");
    app_mut(&mut h).ask_yes();
    until(&mut h, "the move ends", |h| {
        app(h).sessions[&ka]
            .files
            .transfers
            .iter()
            .filter(|t| t.result.is_some())
            .count()
            == 2
    });
    let row = app(&h).sessions[&ka].files.transfers.last().unwrap();
    assert!(
        matches!(&row.result, Some(Ok(r)) if r.files == 1 && r.deleted == 1 && r.hashed == 1),
        "{:?}",
        row.result
    );
    assert!(file(&f, idb, b"/sdcard/Download/b-move.txt").is_none());
    assert_eq!(
        file(&f, ida, b"/sdcard/b-move.txt").as_deref(),
        Some(&b"moved from B"[..])
    );
    // back to this computer
    app_mut(&mut h)
        .sessions
        .get_mut(&ka)
        .unwrap()
        .files
        .show_left(None);
    step(&mut h);
    assert!(app(&h).sessions[&ka].files.peer.is_none());
}

#[test]
fn a_phone_unplugged_under_a_left_pane_job_cancels_it_and_the_gui_goes_on() {
    let f = FakeServer::start();
    let ida = f.add_phone("PHONEA", Phone::new("Pixel"));
    let mut pb = Phone::new("Galaxy");
    pb.files.insert(
        b"/sdcard/Download/big.bin".to_vec(),
        Node::file(&vec![3u8; 600_000]),
    );
    pb.stall_recv_at = Some((1, 3000));
    let idb = f.add_phone("PHONEB", pb);
    let mut h = harness(f.addr, tmpdir("unplug"));
    let (ka, kb) = (key("PHONEA", ida), key("PHONEB", idb));
    until(&mut h, "two phones", |h| app(h).devices.len() == 2);
    app_mut(&mut h).selected = Some(ka.clone());
    until(&mut h, "A opened", |h| {
        app(h)
            .sessions
            .get(&ka)
            .is_some_and(|s| s.ready().is_some())
    });
    let tb = app(&h).tags().into_iter().find(|t| t.key == kb).unwrap();
    {
        let files = &mut app_mut(&mut h).sessions.get_mut(&ka).unwrap().files;
        // (no preview: its read of the file would take the stall)
        files.preview_on = false;
        files.show_left(Some(&tb));
    }
    until(&mut h, "B opened", |h| {
        app(h)
            .sessions
            .get(&kb)
            .is_some_and(|s| s.ready().is_some())
    });
    {
        let a = app_mut(&mut h);
        let jobs = a.jobs.clone();
        a.sessions
            .get_mut(&ka)
            .unwrap()
            .files
            .open_other_folder(&jobs, &ka, b"/sdcard/Download");
    }
    until(&mut h, "listed", |h| {
        app(h).sessions[&ka]
            .files
            .peer
            .as_ref()
            .is_some_and(|p| p.listing.index_of(b"big.bin").is_some())
    });
    let i = app(&h).sessions[&ka]
        .files
        .peer
        .as_ref()
        .unwrap()
        .listing
        .index_of(b"big.bin")
        .unwrap();
    app_mut(&mut h)
        .sessions
        .get_mut(&ka)
        .unwrap()
        .files
        .select(false, i);
    step(&mut h);
    h.key_press(egui::Key::F5);
    step(&mut h);
    until(&mut h, "B's file is being sent", |_| {
        f.phone(idb).lock().unwrap().stall_recv_at.is_none()
    });
    f.unplug(idb);
    until(&mut h, "the job ends", |h| {
        app(h).sessions[&ka]
            .files
            .transfers
            .iter()
            .all(|t| t.result.is_some())
    });
    let row = app(&h).sessions[&ka].files.transfers.last().unwrap();
    assert!(matches!(row.result, Some(Err(_))), "{:?}", row.result);
    assert!(
        file(&f, ida, b"/sdcard/big.bin").is_none(),
        "no half file on A"
    );
    // the left pane says B is gone; the window goes on
    for _ in 0..5 {
        step(&mut h);
    }
    assert!(
        app(&h).sessions[&ka]
            .files
            .peer
            .as_ref()
            .unwrap()
            .dev
            .is_none()
    );
    assert!(has(&h, "The phone is disconnected"));
}

/// Three phones for the several-phones view; C fails its install and has
/// no Download folder.
fn three() -> (FakeServer, [(DeviceKey, u64); 3]) {
    let f = FakeServer::start();
    let mut ids = Vec::new();
    for (serial, model) in [
        ("PHONEA", "Pixel"),
        ("PHONEB", "Galaxy"),
        ("PHONEC", "Moto"),
    ] {
        let mut p = Phone::new(model);
        p.files.insert(b"/sdcard/Download".to_vec(), Node::dir());
        if serial == "PHONEC" {
            p.install_fails = Some("INSTALL_FAILED_INSUFFICIENT_STORAGE".into());
            p.files.retain(|k, _| !k.starts_with(b"/sdcard/Download"));
        }
        let id = f.add_phone(serial, p);
        ids.push((key(serial, id), id));
    }
    let ids: [(DeviceKey, u64); 3] = ids.try_into().unwrap();
    (f, ids)
}

fn run_done(h: &Harness<'_, State>) -> bool {
    app(h)
        .multi
        .runs
        .last()
        .is_some_and(|r| r.rows.iter().all(|w| w.result.is_some()))
}

fn results(h: &Harness<'_, State>) -> Vec<(String, bool)> {
    app(h)
        .multi
        .runs
        .last()
        .unwrap()
        .rows
        .iter()
        .map(|w| (w.key.serial.clone(), matches!(w.result, Some(Ok(_)))))
        .collect()
}

#[test]
fn several_phones_install_push_and_restart_with_one_failing() {
    let (f, [(ka, ida), (kb, idb), (kc, idc)]) = three();
    let home = tmpdir("multi");
    let apk = home.join("app.apk");
    std::fs::write(&apk, b"PK\x03\x04an app").unwrap();
    let note = home.join("note.txt");
    std::fs::write(&note, b"to every phone").unwrap();
    let mut h = harness(f.addr, home.clone());
    until(&mut h, "three phones", |h| app(h).devices.len() == 3);
    // checked in the list: the boxes, then the view
    assert!(has(&h, "Act on this phone with others"));
    {
        let a = app_mut(&mut h);
        for k in [&ka, &kb, &kc] {
            a.multi.checked.insert(k.clone());
        }
    }
    step(&mut h);
    assert!(has(&h, "Act on 3 checked phone(s)"));
    app_mut(&mut h).multi.open = true;
    until(&mut h, "every checked phone opened", |h| {
        app(h).tags().iter().all(|t| t.dev.is_some())
    });
    assert!(has(&h, "Several phones"));
    assert!(has(&h, "Acting on 3 phone(s)"));
    // (slow phones: the view never waits for them)
    for id in [ida, idb, idc] {
        f.phone(id).lock().unwrap().shell_delay_ms = 400;
    }
    // install: C refuses
    app_mut(&mut h).multi_run(MultiAct::Install(vec![apk.clone()]));
    assert!(app(&h).ask.is_none(), "an install is not asked");
    until(&mut h, "the installs end", run_done);
    let r = results(&h);
    assert_eq!(
        r,
        vec![
            ("PHONEA".into(), true),
            ("PHONEB".into(), true),
            ("PHONEC".into(), false)
        ]
    );
    for id in [ida, idb] {
        assert_eq!(f.phone(id).lock().unwrap().installed.len(), 1);
    }
    let row_c = &app(&h).multi.runs.last().unwrap().rows[2];
    assert!(
        matches!(&row_c.result, Some(Err(e)) if e.contains("INSUFFICIENT_STORAGE")),
        "{:?}",
        row_c.result
    );
    assert!(has(&h, "INSUFFICIENT_STORAGE"), "C's row says why");
    // push to one folder: C has none
    app_mut(&mut h).multi_run(MultiAct::Push {
        srcs: vec![note.clone()],
        dest: b"/sdcard/Download".to_vec(),
        conflict: Conflict::Skip,
    });
    until(&mut h, "the pushes end", run_done);
    assert_eq!(results(&h).iter().filter(|(_, ok)| *ok).count(), 2);
    for id in [ida, idb] {
        assert_eq!(
            file(&f, id, b"/sdcard/Download/note.txt").as_deref(),
            Some(&b"to every phone"[..])
        );
    }
    // a screenshot each, into this computer's folder
    app_mut(&mut h).multi_run(MultiAct::Screenshot(home.clone()));
    until(&mut h, "the screenshots end", run_done);
    let shots = std::fs::read_dir(&home)
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .is_ok_and(|e| e.file_name().to_string_lossy().starts_with("screen-"))
        })
        .count();
    assert_eq!(shots, 3);
    // a restart: asked once, naming all three; C restarted meanwhile
    app_mut(&mut h).multi_run(MultiAct::Reboot(RebootTarget::System));
    assert!(app(&h).ask.is_some(), "a restart is asked");
    assert_eq!(app(&h).ask.as_ref().unwrap().more.len(), 2);
    until(&mut h, "the three phones checked", |h| {
        let a = app(h).ask.as_ref().unwrap();
        a.identity.is_some() && a.more.iter().all(|m| m.identity.is_some())
    });
    assert!(has(&h, "Phones:"));
    f.phone(idc).lock().unwrap().boot_id = "restarted-meanwhile".into();
    app_mut(&mut h).ask_yes();
    until(&mut h, "the restarts end", run_done);
    let r = results(&h);
    assert_eq!(r.iter().filter(|(_, ok)| *ok).count(), 2, "{r:?}");
    assert_eq!(f.phone(ida).lock().unwrap().reboots.len(), 1);
    assert_eq!(f.phone(idb).lock().unwrap().reboots.len(), 1);
    assert!(
        f.phone(idc).lock().unwrap().reboots.is_empty(),
        "C was not the phone asked about"
    );
}

#[test]
fn a_twin_gets_nothing_that_loses_data_and_a_restart_by_its_transport() {
    let f = FakeServer::start();
    let i1 = f.add_phone("SAMESERIAL", Phone::new("Pixel"));
    let i2 = f.add_phone("SAMESERIAL", Phone::new("Pixel"));
    for id in [i1, i2] {
        f.phone(id)
            .lock()
            .unwrap()
            .files
            .insert(b"/sdcard/Download/x.txt".to_vec(), Node::file(b"old"));
    }
    let home = tmpdir("twin");
    let src = home.join("x.txt");
    std::fs::write(&src, b"new").unwrap();
    let mut h = harness(f.addr, home);
    let (k1, k2) = (key("SAMESERIAL", i1), key("SAMESERIAL", i2));
    until(&mut h, "two twins", |h| app(h).devices.len() == 2);
    {
        let a = app_mut(&mut h);
        a.multi.checked.insert(k1.clone());
        a.multi.checked.insert(k2.clone());
        a.multi.open = true;
    }
    until(&mut h, "both opened", |h| {
        app(h).tags().iter().all(|t| t.dev.is_some())
    });
    // the tags tell them apart by transport
    let names: Vec<String> = app(&h).tags().iter().map(|t| t.name()).collect();
    assert!(
        names[0] != names[1] && names.iter().all(|n| n.contains("transport")),
        "{names:?}"
    );
    // an overwriting push: refused on both (twin rules), nothing asked
    app_mut(&mut h).multi_run(MultiAct::Push {
        srcs: vec![src.clone()],
        dest: b"/sdcard/Download".to_vec(),
        conflict: Conflict::Overwrite,
    });
    assert!(app(&h).ask.is_none());
    for id in [i1, i2] {
        assert_eq!(
            file(&f, id, b"/sdcard/Download/x.txt").as_deref(),
            Some(&b"old"[..])
        );
    }
    // a restart: asked, each checked by its transport
    app_mut(&mut h).multi_run(MultiAct::Reboot(RebootTarget::System));
    until(&mut h, "checked", |h| {
        let a = app(h).ask.as_ref().unwrap();
        a.identity.is_some() && a.more.iter().all(|m| m.identity.is_some())
    });
    app_mut(&mut h).ask_yes();
    until(&mut h, "the restarts end", run_done);
    assert_eq!(f.phone(i1).lock().unwrap().reboots.len(), 1);
    assert_eq!(f.phone(i2).lock().unwrap().reboots.len(), 1);
}
