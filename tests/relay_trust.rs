//! The encrypted connection with a companion that is no release: a build the
//! user has to accept (a binary of its own: the other relay tests take any
//! build, through a variable of the whole process).
#![cfg(unix)]

#[path = "common/relay_world.rs"]
#[allow(dead_code)]
mod relay_world;

use std::time::{Duration, Instant};

use axross_android_buddy::ui::Tab;
use buddy_companion::relay::supervisor::{Blocked, Stage};
use relay_world::*;

const ACCEPT: &str = "Accept this build for this phone until the program ends";

/// Review F2 and L5: the build accepted after the network connection is
/// already there (every start of the program) reaches the relay, and holds on
/// the encrypted connection too.
#[test]
fn an_accept_reaches_the_relay_and_the_encrypted_page() {
    let _net = axross_android_buddy::hostnet::Turn::exclusive();
    let mut w = world_of("trust", true, true, false);
    goto(&mut w, Tab::Companion);
    until(&mut w.h, "not accepted", |a| {
        a.relay
            .snapshot(PHONE)
            .is_some_and(|s| s.stage == Stage::Blocked(Blocked::Untrusted))
    });
    let t = Instant::now();
    while !has_text(&w.h, ACCEPT) {
        assert!(t.elapsed() < Duration::from_secs(20), "no accept button");
        step(&mut w.h);
    }
    click(&mut w.h, ACCEPT);
    // (no "Start again", no setup opened: the accept is enough)
    until(&mut w.h, "up", sealed_selected);
    steps(&mut w.h, 30);
    let k = app(&w.h).selected.clone().unwrap();
    assert!(
        app(&w.h).sessions[&k].trust().accept.is_some(),
        "the encrypted page asks again"
    );
}
