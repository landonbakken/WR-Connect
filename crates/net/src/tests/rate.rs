//! The decisions of `rate` alone, with made-up packets and times.

use std::time::Instant;

use super::ms;
use crate::START_KBPS;
use crate::rate::Rate;

const PACKET: u64 = 1200;

/// A network that answers each packet after the same time, whatever is sent.
struct Path {
    rate: Rate,
    now: Instant,
}

impl Path {
    fn new() -> Self {
        let now = Instant::now();
        let rate = Rate::new(now);
        Self { rate, now }
    }

    /// Sends this many packets every 10 ms, one after the other. Each takes `trip` ms.
    fn run(&mut self, time: u64, packets: u64, trip: u64) {
        for _ in 0..time / 10 {
            for _ in 0..packets {
                self.rate.packets_sent(self.now, PACKET);
            }
            let arrives = self.now + ms(trip);
            for _ in 0..packets {
                self.rate.packet_arrived(arrives, self.now, PACKET);
            }
            self.rate.arrived_with(arrives, 0);
            self.now += ms(10);
            self.rate.tick(self.now);
        }
    }
}

#[test]
fn it_stops_at_the_limit() {
    let mut path = Path::new();
    assert_eq!(path.rate.target_kbps(), START_KBPS);
    // 14 Mbps.
    path.run(5_000, 15, 40);
    assert!(path.rate.is_enough());
    path.rate.set_limit(8_000);
    assert_eq!(path.rate.target_kbps(), 8_000);
    path.run(1_000, 15, 40);
    assert_eq!(path.rate.target_kbps(), 8_000);
}

#[test]
fn captures_are_skipped_during_an_outage() {
    let mut path = Path::new();
    path.run(5_000, 15, 40);
    let sent = path.now;
    path.rate.frame_sent(1, 1_200, sent);
    path.rate.packets_sent(sent, PACKET);
    assert!(!path.rate.should_skip(sent + ms(100)));
    assert!(path.rate.should_skip(sent + ms(130)));
    // A newer frame that arrived says that the network works.
    path.rate.frame_sent(2, 1_200, sent + ms(130));
    path.rate.frame_arrived(2);
    path.rate.arrived_with(sent + ms(140), 0);
    assert!(!path.rate.should_skip(sent + ms(140)));
}
