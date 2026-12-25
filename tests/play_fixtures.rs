//! The Play Store classifier (src/playstore.rs) against dump files
//! (tests/fixtures/play/): what it presses and what it refuses on pages of
//! several shapes - the details page, a page with a sponsored carousel, a
//! page whose own button is not Install, a Compose-like page with almost no
//! text, a search page, another app's page, a failed `uiautomator dump` -
//! and what the page proof (the front activity's intent) says of each.
//!
//! The fixtures are hand-written to the SHAPE of uiautomator's output, not
//! captured from a device (the files say so): they check the program's
//! logic against its own tables, not the tables against Play. Send a
//! redacted dump from a real phone to change that (docs/APPS.md).

use std::path::PathBuf;

use axross_android_buddy::playstore::{
    self, Ctx, Foreground, Screen, Stop, classify, page_proof, parse_dump, parse_focus,
    parse_resumed, redact,
};

const PKG: &str = "com.example.app";

fn fixture(name: &str) -> String {
    let p: PathBuf = [
        env!("CARGO_MANIFEST_DIR"),
        "tests",
        "fixtures",
        "play",
        name,
    ]
    .iter()
    .collect();
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn screen(name: &str) -> Screen {
    classify(&parse_dump(&fixture(name)), &Ctx::new(PKG, false))
}

#[test]
fn the_details_page_gives_its_own_install() {
    let Screen::Install(h) = screen("details_ok.xml") else {
        panic!("{:?}", screen("details_ok.xml"))
    };
    assert_eq!(h.label, "Install");
    assert_eq!(h.title, "Example App");
    assert_eq!(h.bounds, (60, 420, 1020, 540));
}

#[test]
fn a_sponsored_carousel_install_is_never_chosen() {
    // (the real Install is above it: that one, and only that one)
    let Screen::Install(h) = screen("details_with_carousel_ad.xml") else {
        panic!("{:?}", screen("details_with_carousel_ad.xml"))
    };
    assert_eq!(h.bounds.1, 420, "the header's button, not the carousel's");
}

#[test]
fn when_only_an_ad_has_install_nothing_is_pressed() {
    let s = screen("ad_install_only.xml");
    assert!(matches!(s, Screen::Unclear(_)), "{s:?}");
}

#[test]
fn a_compose_like_page_with_little_text_is_unknown() {
    // (an Install by description only, no title, no ids)
    let s = screen("compose_unknown.xml");
    assert!(matches!(s, Screen::Unclear(_)), "{s:?}");
    // (a title and the label on a child that is not clickable: no button)
    let s = screen("compose_label_on_child.xml");
    assert!(matches!(s, Screen::Unclear(_)), "{s:?}");
}

#[test]
fn a_failed_dump_is_nothing_to_read() {
    // ("could not get idle state": the text is no XML at all)
    let nodes = parse_dump(&fixture("idle_failure.txt"));
    assert!(nodes.is_empty());
    assert!(matches!(
        classify(&nodes, &Ctx::new(PKG, false)),
        Screen::Unclear(_)
    ));
}

#[test]
fn search_results_with_several_installs_are_not_pressed() {
    let s = screen("search_results.xml");
    assert!(matches!(s, Screen::Unclear(_)), "{s:?}");
}

#[test]
fn another_apps_page_is_refused() {
    assert_eq!(
        screen("wrong_app.xml"),
        Screen::Stop(Stop::WrongPage("com.other.app".into()))
    );
}

fn fg(name: &str) -> Foreground {
    let act = fixture(name);
    let (resumed, intent_id) = parse_resumed(&act);
    Foreground {
        resumed,
        intent_id,
        focus: parse_focus(
            "  mCurrentFocus=Window{9f u0 com.android.vending/com.google.android.finsky.activities.MainActivity}\n",
        ),
    }
}

#[test]
fn the_front_activitys_intent_proves_the_page() {
    assert!(page_proof(&fg("activities_details.txt"), PKG).is_ok());
    // (the same dump is not the proof for another package)
    assert!(page_proof(&fg("activities_details.txt"), "com.example.other").is_err());
    // another app's details page
    let e = page_proof(&fg("activities_wrong_app.txt"), PKG).unwrap_err();
    assert!(e.contains("com.other.app"), "{e}");
    // a search page: one result, one Install - but the intent is a search
    assert!(matches!(
        screen("search_one_result.xml"),
        Screen::Install(_)
    ));
    let e = page_proof(&fg("activities_search.txt"), PKG).unwrap_err();
    assert!(e.contains("intent"), "{e}");
    // the launcher
    let e = page_proof(&fg("activities_launcher.txt"), PKG).unwrap_err();
    assert!(e.contains("launcher"), "{e}");
    // nothing readable
    assert!(page_proof(&Foreground::default(), PKG).is_err());
}

#[test]
fn a_redacted_dump_has_no_name_and_no_address() {
    let raw = fixture("with_account.xml");
    assert!(raw.contains("Jane Doe") && raw.contains("jane.doe@example.com"));
    let r = redact(&raw);
    for secret in ["Jane", "Doe", "jane", "@example", "example.com"] {
        assert!(!r.contains(secret), "{secret} survived: {r}");
    }
    // (the rest is intact: still a dump the classifier reads the same)
    assert_eq!(parse_dump(&r).len(), parse_dump(&raw).len());
    assert_eq!(
        classify(&parse_dump(&r), &Ctx::new(PKG, false)),
        classify(&parse_dump(&raw), &Ctx::new(PKG, false))
    );
    let _ = playstore::LAYOUT.header_reach;
}

#[test]
fn every_fixture_says_it_is_not_from_a_device() {
    for n in [
        "details_ok.xml",
        "details_with_carousel_ad.xml",
        "ad_install_only.xml",
        "compose_unknown.xml",
        "compose_label_on_child.xml",
        "search_results.xml",
        "search_one_result.xml",
        "wrong_app.xml",
        "with_account.xml",
    ] {
        assert!(fixture(n).contains("NOT captured from a device"), "{n}");
    }
}
