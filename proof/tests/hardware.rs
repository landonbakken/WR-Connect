//! Checks that need a real desktop and graphics card, so they only run when asked for:
//! `cargo test --test hardware -- --ignored`. They send no input and need no extra rights.
#![cfg(windows)]

use wr_connect_proof::results::State;
use wr_connect_proof::screen::{ScreenKind, Seen, classify};
use wr_connect_proof::win::{run, session};

#[test]
#[ignore = "needs a signed-in, unlocked desktop"]
fn the_normal_desktop_is_recognised() {
    let seen = session::observe(session::own_session(), false).unwrap();
    assert!(seen.signed_in && !seen.locked, "{seen:?}");
    assert_eq!(classify(&seen), Seen::Screen(ScreenKind::Desktop));
}

/// The fallback for when the screen cannot be captured.
#[test]
#[ignore = "needs a graphics card with an H.264 encoder"]
fn a_test_pattern_can_be_encoded() {
    let folder = std::env::temp_dir();
    for hardware in [true, false] {
        let clip = folder.join(format!("wr-proof-{}-{hardware}.mp4", std::process::id()));
        let log = |text: &str| println!("{text}");
        let (state, detail) = run::encode(hardware, false, &clip, false, &|| true, &log);
        let _ = std::fs::remove_file(&clip);
        assert_eq!(state, State::Pass, "{detail}");
        println!("{detail}");
    }
}
