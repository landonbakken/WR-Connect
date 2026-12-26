//! The decisions of `rate` alone, with made-up packets and times.

use std::collections::VecDeque;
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
fn what_has_not_been_tried_is_not_claimed() {
    let mut path = Path::new();
    path.run(60_000, 1, 40);
    assert_eq!(path.rate.target_kbps(), START_KBPS);
    // Unless it is no more than at the start.
    path.run(1_000, 0, 40);
    path.rate.set_limit(1_000);
    path.rate.set_limit(15_000);
    path.run(10_000, 0, 40);
    let soon = path.rate.target_kbps();
    assert!((1_400..2_000).contains(&soon), "{soon}");
    path.run(60_000, 0, 40);
    let later = path.rate.target_kbps();
    assert!((START_KBPS..START_KBPS + 100).contains(&later), "{later}");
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

/// Video and the cursor's messages, as in a connection: video stops while captures are skipped, the
/// cursor does not. Every packet takes the same time, so there is no queue at all.
#[test]
fn a_way_that_got_longer_does_not_hold_video_back() {
    const CURSOR: u64 = 150;
    let start = Instant::now();
    let mut rate = Rate::new(start);
    let (mut on_the_way, mut in_flight) = (VecDeque::<(Instant, Instant, u64)>::new(), 0);
    // When video was last sent.
    let mut video = start;
    for step in 0..2_000 {
        let now = start + ms(10 * step);
        let mut arrived = false;
        while let Some((at, sent, bytes)) = on_the_way.pop_front_if(|(at, ..)| *at <= now) {
            in_flight -= bytes;
            rate.packet_arrived(at, sent, bytes);
            arrived = true;
        }
        if arrived {
            rate.arrived_with(now, in_flight);
        }
        rate.tick(now);
        let trip = if step < 500 { 20 } else { 150 };
        let skip = rate.should_skip(now);
        let packets = if skip { 0 } else { 5 };
        for bytes in [CURSOR].into_iter().chain((0..packets).map(|_| PACKET)) {
            rate.packets_sent(now, bytes);
            in_flight += bytes;
            on_the_way.push_back((now + ms(trip), now, bytes));
        }
        if !skip {
            video = now;
        }
    }
    let since = start + ms(20_000) - video;
    assert!(since < ms(100), "no video for {since:?}");
    assert!(rate.target_kbps() >= START_KBPS, "{}", rate.target_kbps());
}

/// The first picture fills a deep queue at once. Packets sent after the drop find a shorter queue than
/// most of it did, but a longer one than its first packets. That is still our queue.
#[test]
fn a_large_first_picture_is_not_a_longer_way() {
    /// Of 0.35 Mbps, for each packet.
    const EACH: u64 = 27;
    let start = Instant::now();
    let mut rate = Rate::new(start);
    rate.packets_sent(start, 100);
    rate.packet_arrived(start + ms(60), start, 100);
    rate.arrived_with(start + ms(60), 0);
    let sent = start + ms(200);
    let mut on_the_way: VecDeque<_> = [sent; 60].into();
    for _ in 0..60 {
        rate.packets_sent(sent, PACKET);
    }
    let mut now = sent + ms(60);
    let mut dropped = false;
    let mut more = 20;
    while let Some(sent) = on_the_way.pop_front() {
        now += ms(EACH);
        rate.packet_arrived(now, sent, PACKET);
        rate.arrived_with(now, on_the_way.len() as u64 * PACKET);
        rate.tick(now);
        dropped |= rate.target_kbps() < 1_000;
        assert!(!dropped || rate.target_kbps() < 1_000, "{:?}", now - start);
        // QUIC held these back until less was on its way.
        if on_the_way.len() < 16 && more > 0 {
            more -= 1;
            rate.packets_sent(now, PACKET);
            on_the_way.push_back(now);
        }
    }
    assert!(dropped);
}
