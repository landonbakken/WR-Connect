//! When the agent makes the picture smaller for a slow network, with made-up sizes and times.
#![cfg(windows)]

use std::time::{Duration, Instant};

use wr_connect_host::roles::agent::quality::{
    Quality, STILL_FOR, STILL_FOR_LONG, Smaller, encoder_kbps,
};

const MS: Duration = Duration::from_millis(1);
const FINE: Option<Smaller> = Some(Smaller::new((1280, 720), false));
const HD: Option<Smaller> = Some(Smaller::new((1280, 720), true));
const HALF: Option<Smaller> = Some(Smaller::new((960, 540), true));

/// One where much moves.
fn moving(kbps: u32, now: Instant) -> Quality {
    let mut quality = Quality::new(kbps, now);
    assert!(quality.is_too_much(200_000, now));
    quality
}

#[test]
fn the_encoder_gets_more_than_a_low_target_but_never_less() {
    for (target, encoder) in [
        (300, 600),
        (7_500, 15_000),
        (10_000, 15_000),
        (40_000, 40_000),
    ] {
        assert_eq!(encoder_kbps(target), encoder);
    }
}

#[test]
fn small_changes_keep_the_full_size() {
    let start = Instant::now();
    let mut quality = Quality::new(500, start);
    for number in 0..200 {
        // Ten letters a second.
        assert!(!quality.is_too_much(1_500, start + 100 * MS * number));
        assert_eq!(quality.smaller(), None);
    }
}

#[test]
fn one_large_picture_or_many_middle_ones_are_too_much() {
    let now = Instant::now();
    assert_eq!(moving(1_000, now).smaller(), HD);
    let mut quality = Quality::new(1_000, now);
    let frames = (0..60).take_while(|n| !quality.is_too_much(8_000, now + 16 * MS * *n));
    assert!((1..10).contains(&frames.count()));
    // What the network carries is not.
    let mut quality = Quality::new(20_000, now);
    assert!(!quality.is_too_much(1_000_000, now));
}

#[test]
fn the_full_size_comes_back_once_it_is_still() {
    let start = Instant::now();
    let mut quality = moving(1_000, start);
    let last = start + 5_000 * MS;
    assert!(!quality.is_too_much(5_000, last));
    // A caret still blinks.
    assert!(!quality.is_too_much(300, last + STILL_FOR / 2));
    assert!(!quality.is_still(last + STILL_FOR - MS));
    assert_eq!(quality.smaller(), HD);
    assert!(quality.is_still(last + STILL_FOR));
    assert_eq!(quality.smaller(), None);
    assert!(!quality.is_still(last + STILL_FOR * 2));
    let mut quality = moving(500, start);
    assert!(!quality.is_still(start + STILL_FOR_LONG - MS));
    assert!(quality.is_still(start + STILL_FOR_LONG));
}

#[test]
fn sizes_do_not_go_back_and_forth() {
    let mut quality = moving(1_000, Instant::now());
    for (kbps, size) in [
        (700, HD),
        (650, HALF),
        (950, HALF),
        (1_000, HD),
        (2_300, HD),
        (2_400, FINE),
        (1_900, FINE),
        (4_400, FINE),
        (4_500, None),
    ] {
        quality.set_target(kbps);
        assert_eq!(quality.smaller(), size, "{kbps}");
    }
}

/// The last pictures were small, and the screen stopped just as the network got better.
#[test]
fn a_target_that_rises_before_it_is_still_still_brings_the_full_picture() {
    let start = Instant::now();
    let mut quality = moving(1_000, start);
    quality.set_target(15_000);
    assert_eq!(quality.smaller(), None);
    assert!(!quality.is_still(start + STILL_FOR - MS));
    assert!(quality.is_still(start + STILL_FOR));
    assert!(!quality.is_still(start + STILL_FOR * 2));
}
