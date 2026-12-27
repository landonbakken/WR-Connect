//! Which size the agent gives the picture for the speed of the network, with a pretend clock.
#![cfg(windows)]

use std::time::{Duration, Instant};

use wr_connect_host::roles::agent::quality::{Quality, encoder_kbps};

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
fn the_size_follows_the_speed_but_not_short_dips() {
    let mut now = Instant::now();
    let mut quality = Quality::new(2_000, now);
    for (kbps, seconds, lines) in [
        (300, 1, 1080),
        (800, 60, 1080),
        (600, 60, 720),
        (900, 60, 720),
        (300, 60, 540),
        (450, 60, 540),
        (600, 60, 720),
        (1_200, 60, 1080),
    ] {
        quality.set_target(kbps, now);
        now += Duration::from_secs(seconds);
        quality.has_new_limit(now);
        assert_eq!(quality.limit().1, lines, "{kbps}");
    }
}
