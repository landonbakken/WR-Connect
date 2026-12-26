//! When the hardware encoder is used and when the software one. No hardware is needed.
#![cfg(windows)]

use std::time::{Duration, Instant};
use wr_connect_host::video::fallback::Fallback;

const MINUTE: Duration = Duration::from_secs(60);

#[test]
fn hardware_gets_another_chance_after_a_minute() {
    let now = Instant::now();
    let mut fallback = Fallback::default();
    assert!(fallback.may_try_hardware(now));
    assert_eq!(fallback.why(), None);
    fallback.hardware_failed("all encoders are taken".into(), now);
    assert_eq!(fallback.why(), Some("all encoders are taken"));
    assert!(!fallback.may_try_hardware(now + MINUTE - Duration::from_millis(1)));
    assert!(fallback.may_try_hardware(now + MINUTE));
}

#[test]
fn hardware_that_never_works_is_hardly_ever_tried() {
    let start = Instant::now();
    let mut fallback = Fallback::default();
    let mut tries = Vec::new();
    // Three days, looked at every second.
    for second in 0..3 * 24 * 3600 {
        let now = start + Duration::from_secs(second);
        if fallback.may_try_hardware(now) {
            tries.push(second / 60);
            fallback.hardware_failed("no".into(), now);
        }
    }
    assert_eq!(tries[..8], [0, 1, 3, 7, 15, 31, 63, 123]);
    assert!(tries.len() < 80, "{}", tries.len());
}

#[test]
fn an_encoder_that_fails_early_is_given_up_and_a_proven_one_is_not() {
    let now = Instant::now();
    // Also one that gives a few frames each time, or the picture would stop again and again.
    for frames in [0, 1, 599] {
        let mut fallback = Fallback::default();
        fallback.hardware_ran(frames, None, now);
        assert!(fallback.may_try_hardware(now));
        fallback.hardware_ran(frames, Some("broken"), now);
        assert!(!fallback.may_try_hardware(now), "{frames}");
        assert_eq!(fallback.why(), Some("broken"));
    }
    let mut fallback = Fallback::default();
    fallback.hardware_ran(600, Some("broken"), now);
    assert!(fallback.may_try_hardware(now));
}

#[test]
fn a_proven_encoder_makes_the_pause_short_again() {
    let mut now = Instant::now();
    let mut fallback = Fallback::default();
    for _ in 0..5 {
        fallback.hardware_failed("taken".into(), now);
    }
    assert!(!fallback.may_try_hardware(now + 15 * MINUTE));
    now += 16 * MINUTE;
    assert!(fallback.may_try_hardware(now));
    fallback.hardware_ran(600, None, now);
    assert_eq!(fallback.why(), None);
    fallback.hardware_failed("taken".into(), now);
    assert!(fallback.may_try_hardware(now + MINUTE));
}
