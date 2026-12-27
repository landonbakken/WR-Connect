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
