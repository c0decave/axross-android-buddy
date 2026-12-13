//! Review 0.2.0 (UI/platforms) on the Messages page: the send check stays
//! with its conversation (M1), the conversation list walked by keyboard
//! alone (M4), the search on a thread of its own finding the contacts
//! without a conversation (H1).

use std::time::{Duration, Instant};

use axross_android_buddy::ui::messages::MessagesPane;
use buddy_messages::{Contact, Thread};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};

fn pane(n: u64) -> MessagesPane {
    let mut m = MessagesPane::default();
    m.connected = true;
    m.threads = (0..n)
        .map(|i| Thread {
            id: i + 1,
            date: 1_764_150_000_000 - i * 60_000,
            unread: 0,
            snippet: format!("Line {i}"),
            title: format!("Person {i:03}"),
            addresses: vec![format!("+1555{i:07}")],
        })
        .collect();
    m
}

fn harness(m: MessagesPane, size: [f32; 2]) -> Harness<'static, MessagesPane> {
    let mut h = Harness::builder()
        .with_size(size)
        .build_ui_state(|ui, m: &mut MessagesPane| m.threads_view(ui), m);
    h.run_steps(3);
    h
}

fn focused_label(h: &Harness<'_, MessagesPane>) -> Option<String> {
    h.root()
        .children_recursive()
        .find(|n| n.is_focused())
        .and_then(|n| n.accesskit_node().label())
}

fn press(h: &mut Harness<'_, MessagesPane>, key: egui::Key, times: usize) {
    for _ in 0..times {
        h.key_press(key);
        h.run_steps(2);
    }
}

/// The send check strip belongs to the conversation it was asked in: a
/// click on another conversation, a new message (Ctrl+N) or another list
/// puts it away unanswered - never "Send now" to the first one's number
/// below the second one's thread. The text stays in the box.
#[test]
fn the_check_strip_stays_with_its_conversation() {
    let mut h = harness(pane(5), [1200.0, 700.0]);
    let ask = |h: &mut Harness<'_, MessagesPane>| {
        h.state_mut().text = "meant for 000".into();
        h.state_mut()
            .ask_send(vec!["+15550000000".into()], "meant for 000".into(), None);
        h.run_steps(3);
        assert!(h.query_by_label("Send now").is_some(), "the strip is up");
    };
    h.get_by_label_contains("Person 000").click();
    h.run_steps(3);
    ask(&mut h);
    // another conversation
    h.get_by_label_contains("Person 001").click();
    h.run_steps(3);
    assert_eq!(h.state().selected, Some(2));
    assert!(h.state().confirm.is_none(), "the question followed");
    assert!(h.query_by_label("Send now").is_none());
    assert_eq!(h.state().text, "meant for 000", "the text kept");
    // a new message
    ask(&mut h);
    h.state_mut().new_message();
    h.run_steps(3);
    assert!(h.state().confirm.is_none());
    assert!(h.query_by_label("Send now").is_none());
    // another source
    h.get_by_label_contains("Person 000").click();
    h.run_steps(3);
    ask(&mut h);
    h.state_mut()
        .set_source(axross_android_buddy::ui::messages::Source::ChatCopy);
    h.run_steps(3);
    assert!(h.state().confirm.is_none());
}

/// The conversation list by the keyboard (MESSAGES-UX 1.3): it is one stop
/// of Tab; the arrows walk it past the first screen (scrolled along, the
/// focus on the row), End and Home go to its ends, Enter opens; Tab goes on
/// past the list, not row by row through it.
#[test]
fn the_conversation_list_by_keyboard() {
    let mut h = harness(pane(300), [1000.0, 640.0]);
    h.get_by_label_contains("Person 000").focus();
    h.run_steps(2);
    assert!(focused_label(&h).is_some_and(|l| l.starts_with("Person 000")));
    press(&mut h, egui::Key::ArrowDown, 40);
    let l = focused_label(&h).unwrap_or_default();
    assert!(l.starts_with("Person 040"), "ArrowDown x40 ends on {l:?}");
    // in view: the focused row on the screen
    let r = h
        .root()
        .children_recursive()
        .find(|n| n.is_focused())
        .unwrap()
        .rect();
    assert!(
        r.top() >= 0.0 && r.bottom() <= 640.0,
        "the row is off screen: {r:?}"
    );
    press(&mut h, egui::Key::ArrowUp, 3);
    assert!(focused_label(&h).is_some_and(|l| l.starts_with("Person 037")));
    press(&mut h, egui::Key::End, 1);
    assert!(focused_label(&h).is_some_and(|l| l.starts_with("Person 299")));
    press(&mut h, egui::Key::Home, 1);
    assert!(focused_label(&h).is_some_and(|l| l.starts_with("Person 000")));
    press(&mut h, egui::Key::PageDown, 1);
    let l = focused_label(&h).unwrap_or_default();
    assert!(
        !l.starts_with("Person 000") && l.starts_with("Person "),
        "Page Down: {l:?}"
    );
    // Enter opens the row with the focus
    press(&mut h, egui::Key::ArrowDown, 1);
    let l = focused_label(&h).unwrap();
    let n: u64 = l["Person ".len().."Person ".len() + 3].parse().unwrap();
    press(&mut h, egui::Key::Enter, 1);
    h.run_steps(2);
    assert_eq!(h.state().selected, Some(n + 1), "Enter opened {l:?}");
    // Tab leaves the list (one stop): the next stop is no conversation row
    press(&mut h, egui::Key::Tab, 1);
    let l = focused_label(&h).unwrap_or_default();
    assert!(!l.starts_with("Person "), "Tab stayed in the list: {l:?}");
}

fn settle(h: &mut Harness<'_, MessagesPane>) {
    let t = Instant::now();
    loop {
        h.run_steps(1);
        if h.state().search_settled() {
            h.run_steps(2);
            return;
        }
        assert!(
            t.elapsed() < Duration::from_secs(10),
            "the search never ended"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The search finds conversations by name, number and line, and the
/// contacts without a conversation - "the same number" as Android compares
/// numbers (a contact saved nationally is the international conversation's).
#[test]
fn the_search_finds_contacts_without_a_conversation() {
    let mut m = pane(3);
    m.contacts = vec![
        Contact {
            id: 1,
            name: "Person Zero".into(),
            starred: false,
            // (the conversation's +15550000000, written nationally)
            numbers: vec![("(555) 000-0000".into(), String::new(), "mobile".into())],
        },
        Contact {
            id: 2,
            name: "Person Without".into(),
            starred: false,
            numbers: vec![("+4915112345678".into(), String::new(), "mobile".into())],
        },
    ];
    m.search = "person".into();
    let mut h = harness(m, [1200.0, 700.0]);
    settle(&mut h);
    assert!(h.query_by_label_contains("Person 001").is_some());
    assert!(
        h.query_by_label("Person Without").is_some(),
        "the contact without a conversation"
    );
    assert!(
        h.query_by_label("Person Zero").is_none(),
        "a contact with a conversation is that conversation"
    );
    // a new query: its answer, the old one gone
    h.state_mut().search = "line 2".into();
    settle(&mut h);
    assert!(h.query_by_label_contains("Person 002").is_some());
    assert!(h.query_by_label_contains("Person 001").is_none());
    assert!(h.query_by_label("Person Without").is_none());
}

/// A tall picture in a conversation never pushes the newer messages out
/// under the end: the bubbles are placed by estimates, and a loaded
/// picture counts its drawn height (0.3.0 - with the local cache's order
/// of equal dates the newest message sat hidden below an MMS picture).
#[test]
fn a_tall_picture_never_hides_the_newer_messages() {
    use buddy_messages::model::{Attachment, Message};
    let mut m = pane(1);
    m.selected = Some(1);
    let msg = |id: u64, body: &str, att: bool| Message {
        kind: if att { "mms" } else { "sms" }.into(),
        id,
        date: 1_764_150_000_000 + id * 60_000,
        folder: "inbox".into(),
        address: "+15550000000".into(),
        body: body.into(),
        status: "none".into(),
        attachments: if att {
            vec![Attachment::Picture]
        } else {
            vec![]
        },
        thread_id: 1,
        part_ids: if att { vec![77] } else { vec![] },
    };
    // (more than a window of older lines: the view sits at the end)
    m.messages = (1..=30)
        .map(|i| msg(i, &format!("an older line {i}"), false))
        .collect();
    m.messages.push(msg(31, "the picture", true));
    m.messages.push(msg(32, "THE NEWEST LINE", false));
    let mut h = harness(m, [1300.0, 900.0]);
    // a portrait thumbnail, 320 x 480: far taller than the 200 guessed
    let tex = h.ctx.load_texture(
        "tall",
        egui::ColorImage::from_rgba_unmultiplied([320, 480], &vec![128u8; 320 * 480 * 4]),
        egui::TextureOptions::LINEAR,
    );
    h.state_mut().put_thumb(77, tex);
    h.run_steps(6);
    let newest = h.get_by_label_contains("THE NEWEST LINE").rect();
    let picture = h.get_by_label("Picture").rect();
    assert!(
        newest.min.y >= picture.max.y && newest.max.y <= 900.0,
        "the newest message at {newest:?}, the picture at {picture:?}"
    );
}
