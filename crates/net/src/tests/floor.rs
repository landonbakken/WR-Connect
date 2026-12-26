//! Sound on a link that carries no more than the least video.

use std::time::Instant;

use wr_connect_protocol::messages::MIN_VIDEO_KBPS;
use wr_connect_protocol::sound::{HEADER_LEN, data_len};

use super::ms;
use crate::rate::Rate;

#[test]
fn sound_takes_nothing_from_the_least_video() {
    let mut now = Instant::now();
    let mut rate = Rate::new(now);
    // Down to the least, without sound.
    rate.set_limit(MIN_VIDEO_KBPS);
    rate.set_limit(15_000);
    // More than the least video takes in a round trip, and less than it takes with the sound.
    rate.packets_sent(now, 6_000);
    for _ in 0..5 {
        assert!(rate.should_skip(now));
        rate.sound_sent(now, HEADER_LEN + data_len(128));
        assert!(!rate.should_skip(now));
        assert_eq!(rate.target_kbps(), MIN_VIDEO_KBPS);
        // The sound ends, and leaves no more for the video than there was.
        now += ms(500);
        rate.tick(now);
        assert!(rate.target_kbps() < MIN_VIDEO_KBPS * 12 / 10);
        rate.set_limit(MIN_VIDEO_KBPS);
        rate.set_limit(15_000);
    }
}
