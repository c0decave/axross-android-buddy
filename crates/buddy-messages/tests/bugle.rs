//! Google Messages' database (a made-up one in its shape:
//! tests/data/make_bugle_fixture.py) read as the RCS view shows it.

use std::path::PathBuf;

use buddy_messages::bugle;

fn data(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data")
        .join(name)
}

#[test]
fn sms_mms_and_chats_together_drafts_out() {
    let b = bugle::read(
        &data("bugle_synthetic.db"),
        Some(&data("bugle_synthetic.db-wal")),
    )
    .unwrap();
    assert_eq!(b.counts.conversations, 3);
    assert_eq!(b.counts.drafts, 1);
    // (message 10's conversation 99 does not exist)
    assert_eq!(b.counts.left_out, 1);
    assert!(b.counts.wal_pages > 0);
    assert_eq!(b.threads.len(), 3);
    // newest first (by the conversation's time)
    assert_eq!(b.threads[0].sms_thread_id, 11);
    // the group got message 11, which is only in the log
    let group = b
        .threads
        .iter()
        .find(|t| t.thread.title.starts_with("Trip"))
        .unwrap();
    assert_eq!(group.thread.title, "Trip \u{1F680}");
    assert_eq!(group.rcs, 3);
    assert_eq!(group.thread.addresses.len(), 3);
    assert!(group.thread.id & bugle::ID_BIT != 0);
    let g = b.messages(group.thread.id);
    assert_eq!(g.last().unwrap().body, "only in the log");
    assert!(g.iter().all(|m| m.kind == "rcs"));
    // the attachment of a participant without a name
    assert_eq!(g[1].address, "+15555550103");
    assert_eq!(g[1].attachments.len(), 1);

    let ada = b.threads.iter().find(|t| t.sms_thread_id == 11).unwrap();
    assert_eq!(ada.thread.title, "Ada Example");
    assert_eq!((ada.sms, ada.mms, ada.rcs), (2, 1, 1));
    let m = b.messages(ada.thread.id);
    let kinds: Vec<&str> = m.iter().map(|m| m.kind.as_str()).collect();
    assert_eq!(kinds, ["sms", "sms", "rcs", "mms"]);
    assert_eq!(m[0].body, "hello from SMS, edited in the log");
    assert_eq!(m[0].folder, "inbox");
    assert_eq!(m[1].folder, "sent");
    assert_eq!(m[1].address, "");
    assert_eq!(m[2].body, "now a chat üö 你好");
    assert_eq!(m[3].attachments, [buddy_messages::Attachment::Picture]);

    let bob = b.threads.iter().find(|t| t.sms_thread_id == 12).unwrap();
    assert_eq!(bob.rcs, 402);
    let m = b.messages(bob.thread.id);
    assert_eq!(m.len(), 402);
    // (oldest first; a text across overflow pages, whole)
    assert!(m.windows(2).all(|w| w[0].date <= w[1].date));
    assert!(
        m.iter()
            .any(|x| x.body.starts_with("rcs only long") && x.body.len() > 2000)
    );
}

#[test]
fn without_the_log_the_files_older_state() {
    let b = bugle::read(&data("bugle_synthetic.db"), None).unwrap();
    assert_eq!(b.counts.wal_pages, 0);
    let group = b
        .threads
        .iter()
        .find(|t| t.thread.title.starts_with("Trip"))
        .unwrap();
    assert_eq!(group.rcs, 2);
    let ada = b.threads.iter().find(|t| t.sms_thread_id == 11).unwrap();
    assert_eq!(b.messages(ada.thread.id)[0].body, "hello from SMS");
}

#[test]
fn another_database_is_refused_clearly() {
    let e = bugle::read(&data("sqlite_main.db"), None).unwrap_err();
    assert!(e.contains("not Google Messages' database"), "{e}");
}
