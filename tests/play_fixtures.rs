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
    self, Ctx, Foreground, Screen, Stop, classify, page_proof, page_proof_for, parse_dump,
    parse_focus, parse_focus_full, parse_resumed, parse_resumed_full, redact,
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
fn a_page_with_obfuscated_ids_is_found_by_its_label() {
    // (the store's ids can be `0_resource_name_obfuscated`: the button is
    // found by its label and its place under the title, never by an id)
    let Screen::Install(h) = screen("details_obfuscated_ids.xml") else {
        panic!("{:?}", screen("details_obfuscated_ids.xml"));
    };
    assert_eq!(
        h.bounds.1, 420,
        "the header's button, not the similar apps'"
    );
}

#[test]
fn a_compose_button_with_its_label_as_content_desc_only_is_found() {
    let Screen::Install(h) = screen("details_compose_desc_only.xml") else {
        panic!("{:?}", screen("details_compose_desc_only.xml"));
    };
    assert_eq!(h.bounds.1, 420);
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
        ..Default::default()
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
    // (the structure is intact: the same nodes, ids and bounds)
    let (a, b) = (parse_dump(&raw), parse_dump(&r));
    assert_eq!(a.len(), b.len());
    for (x, y) in a.iter().zip(&b) {
        assert_eq!((&x.id, &x.class, x.bounds), (&y.id, &y.class, y.bounds));
    }
    // (and the allow-list kept buddy's own words: the Install button)
    assert!(r.contains("text=\"Install\""), "{r}");
    let _ = playstore::LAYOUT.header_reach;
}

// ---- dumpsys of Android 10 to 15 (hand-written shapes)

fn user_fg(act: &str, win: &str) -> Foreground {
    let mut fg = Foreground::default();
    match parse_resumed_full(&fixture(act)) {
        Ok(r) => {
            fg.resumed = Some(r.pkg);
            fg.resumed_user = r.user;
            fg.intent_id = r.intent_id;
        }
        Err(e) => fg.unreadable = Some(e),
    }
    match parse_focus_full(&fixture(win)) {
        Ok((u, p)) => {
            fg.focus_user = u;
            fg.focus = Some(p);
        }
        Err(e) => {
            fg.unreadable.get_or_insert(e);
        }
    }
    fg
}

#[test]
fn every_android_version_shape_proves_the_page_for_the_current_user() {
    for (act, win) in [
        ("activities_a10.txt", "windows_a10.txt"),
        ("activities_a13.txt", "windows_a15.txt"),
        ("activities_a15.txt", "windows_a15.txt"),
    ] {
        let fg = user_fg(act, win);
        assert!(page_proof_for(&fg, PKG, Some(0)).is_ok(), "{act}: {fg:?}");
        assert!(page_proof_for(&fg, "com.example.other", Some(0)).is_err());
        // (the same screen for another current user: no proof)
        assert!(page_proof_for(&fg, PKG, Some(10)).is_err(), "{act}");
    }
}

#[test]
fn a_work_profile_store_is_no_proof_for_user_0() {
    let fg = user_fg("activities_workprofile.txt", "windows_workprofile.txt");
    assert_eq!((fg.resumed_user, fg.focus_user), (Some(10), Some(10)));
    assert!(page_proof_for(&fg, PKG, Some(0)).is_err());
    assert!(page_proof_for(&fg, PKG, Some(10)).is_ok());
}

#[test]
fn several_displays_or_unknown_windows_are_no_proof() {
    let e = parse_resumed_full(&fixture("activities_multidisplay.txt")).unwrap_err();
    assert!(e.contains("several"), "{e}");
    let e = parse_focus_full(&fixture("windows_multidisplay.txt")).unwrap_err();
    assert!(e.contains("several"), "{e}");
    // (one of them alone proves nothing: the other half is unreadable)
    let fg = user_fg("activities_multidisplay.txt", "windows_a15.txt");
    assert!(page_proof_for(&fg, PKG, Some(0)).is_err());
    let fg = user_fg("activities_a13.txt", "windows_multidisplay.txt");
    assert!(page_proof_for(&fg, PKG, Some(0)).is_err());
    // (the notification shade has the focus: not the store)
    let fg = user_fg("activities_a13.txt", "windows_shade.txt");
    let e = page_proof_for(&fg, PKG, Some(0)).unwrap_err();
    assert!(e.contains("NotificationShade"), "{e}");
    // (nothing parseable at all)
    assert!(parse_resumed_full("Can't find service: activity\n").is_err());
    assert!(parse_focus_full("Can't find service: window\n").is_err());
}

#[test]
fn every_fixture_says_it_is_not_from_a_device() {
    for n in [
        "details_ok.xml",
        "details_with_carousel_ad.xml",
        "ad_install_only.xml",
        "compose_unknown.xml",
        "details_obfuscated_ids.xml",
        "details_compose_desc_only.xml",
        "compose_label_on_child.xml",
        "search_results.xml",
        "search_one_result.xml",
        "wrong_app.xml",
        "with_account.xml",
        "activities_a10.txt",
        "activities_a13.txt",
        "activities_a15.txt",
        "activities_multidisplay.txt",
        "windows_a10.txt",
        "windows_a15.txt",
        "windows_multidisplay.txt",
    ] {
        assert!(fixture(n).contains("NOT captured from a device"), "{n}");
    }
}

// ---- the price scan (F-6)

#[test]
fn the_price_scan_sees_prices_in_every_script_and_shape() {
    for p in [
        // digits of other scripts
        "٤٫٩٩ ر.س",
        "٤٫٩٩ SAR",
        "४९९ ₹",
        "４９９円",
        "￥４９９",
        // a currency attached to the number, before or after
        "49zł",
        "9,99kr",
        "5.99USD",
        "10TL",
        "US$4.99/month",
        "RM4.90",
        "199Ft",
        "100元",
        "3,000원",
        // with plain and no-break spaces
        "4,99\u{a0}€",
        "4,99\u{202f}€",
        "$\u{a0}4.99",
        "PHP\u{a0}5",
        "12 kr",
        "199 Ft",
        "TRY 5",
        "5 AED",
    ] {
        assert!(playstore::has_price(p), "{p}");
    }
    for p in [
        // lone CJK characters and words that are also currency codes
        "元気です 4.5 stars",
        "원래 3 times",
        "円 3",
        "3 元気",
        "Try 3 new things",
        "try the app 5 times",
        "Din 5",
        "5 ft tall",
        "php 7 code",
        "Version 4.5",
        "12 MB",
        "10M+ downloads",
        "Install",
    ] {
        assert!(!playstore::has_price(p), "{p}");
    }
}

/// The phone's text never leaves buddy's own words: a pressed button is
/// described by its role and language, an Arabic or Thai label, id or price
/// appears only as ASCII (U+0600 / U+0E00 written as escapes: this file is
/// no table).
#[test]
fn a_hit_and_a_stop_show_no_text_of_the_phone() {
    use axross_android_buddy::playstore::{Hit, Stop};
    let h = Hit {
        label: "\u{62a}\u{62b}\u{628}\u{64a}\u{62a}".into(),
        id: "com.android.vending:id/\u{62b}".into(),
        class: "android.widget.Button".into(),
        bounds: (1, 2, 3, 4),
        title: "\u{639}".into(),
    };
    let d = h.describe();
    assert!(d.is_ascii(), "{d}");
    assert!(d.starts_with("Install button, ar"), "{d}");
    let other = Hit {
        label: "\u{e1c}\u{e39}\u{e49}\u{e43}\u{e0a}\u{e49}".into(),
        ..h
    };
    assert!(other.describe().is_ascii() && other.describe().starts_with("a button"));
    assert!(other.role().is_ascii());
    let say = Stop::Paid("\u{669}\u{66b}\u{669}\u{669} \u{631}".into()).say();
    assert!(say.is_ascii(), "{say}");
    assert!(Stop::Elsewhere("\u{e1c}".into()).say().is_ascii());
}
