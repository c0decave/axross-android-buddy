//! Review M3 (shell-030): a phone program flooding terminal queries
//! (`ESC[c`) and never reading its input gets no more answers once 64 KiB
//! wait for it (the queue's own cap: term_session's unit test) - the emulator keeps at most 4 KiB between two takes and
//! the queue to the phone at most 64 KiB; both drops are counted. (The
//! queue's own cap is tested alone in term_session's unit tests: here the
//! socket's buffers take what the phone does not read. The smallest
//! buffers made this crawl on a CI runner - CI run 48406238161.)

use std::time::{Duration, Instant};

use axross_android_buddy::App;
use axross_android_buddy::term_session::{MAX_ANSWERS_QUEUED, ShellKind};
use axross_android_buddy::ui::Tab;
use buddy_adb::{Adb, Server};
use buddy_fake::{FakeServer, Phone};
use egui_kittest::Harness;

type State = Option<App>;

#[test]
fn answers_to_a_query_flood_are_bounded() {
    let f = FakeServer::start();
    f.add_phone("QFLOOD", Phone::default());
    let addr = f.addr;
    let home = std::env::temp_dir();
    let mut h: Harness<'static, State> = Harness::builder()
        .with_size([1300.0, 860.0])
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
                    a.settings_file = home.join(".buddy-settings-qflood.json");
                    a
                });
                app.logic(ui.ctx());
                app.ui(ui);
            },
            None,
        );
    let wait = |h: &mut Harness<'static, State>, what: &str, done: &dyn Fn(&App) -> bool| {
        let t = Instant::now();
        while !h.state().as_ref().is_some_and(done) {
            assert!(
                t.elapsed() < Duration::from_secs(120),
                "not in time: {what}"
            );
            h.step();
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    wait(&mut h, "opened", &|a| {
        a.sessions.values().any(|s| s.device.is_some())
    });
    let key = h.state().as_ref().unwrap().selected.clone().unwrap();
    {
        let a = h.state_mut().as_mut().unwrap();
        let s = a.sessions.get_mut(&key).unwrap();
        s.tab = Tab::Shell;
        let dev = s.device.clone().unwrap();
        let settings = a.settings.clone();
        let jobs = a.jobs.clone();
        a.sessions
            .get_mut(&key)
            .unwrap()
            .shell
            .open(&jobs, &dev, ShellKind::Plain, &settings);
    }
    let k = key.clone();
    wait(&mut h, "the prompt", &move |a| {
        a.sessions[&k].shell.tabs[0]
            .term
            .cursor_line_text()
            .contains("fake:/ $")
    });
    h.state().as_ref().unwrap().sessions[&key].shell.tabs[0]
        .handle
        .as_ref()
        .unwrap()
        .input(b"fake-query-flood 400000\r".to_vec());
    // (typed keys are never dropped: a few bytes over at most)
    let cap = MAX_ANSWERS_QUEUED + 64;
    let t = Instant::now();
    loop {
        let a = h.state().as_ref().unwrap();
        let tab = &a.sessions[&key].shell.tabs[0];
        let q = tab.handle.as_ref().map_or(0, |h| h.queued());
        assert!(q <= cap, "{q} bytes wait for the phone");
        if tab.term.screen_text().contains("queries done") {
            let dropped =
                tab.handle.as_ref().map_or(0, |h| h.answers_dropped) + tab.term.responses_dropped();
            assert!(dropped > 0, "no answer was dropped");
            break;
        }
        assert!(
            t.elapsed() < Duration::from_secs(240),
            "the flood did not end"
        );
        h.step();
    }
}
