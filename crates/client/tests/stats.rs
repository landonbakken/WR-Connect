//! The statistics and the decision to skip, with made-up times.

use std::time::{Duration, Instant};

use wr_connect_client::session::Backlog;
use wr_connect_client::stats::{Delay, Stats};
use wr_connect_protocol::video::{Frame, FrameInfo};

fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

#[test]
fn delay_does_not_depend_on_the_clocks() {
    // The host's clock is an hour ahead, or behind.
    for (host, client) in [(3_600_000, 0), (0, 3_600_000)] {
        let mut delay = Delay::default();
        let mut add = |at: u64, travel: u64, work: u64| {
            let (captured, arrived) = (ms(host + at), ms(client + at + travel));
            delay.add(captured, arrived, arrived + ms(work), ms(14))
        };
        // The fastest frame counts as 14 ms on its way.
        assert_eq!(add(0, 14, 3), ms(17));
        assert_eq!(add(16, 20, 3), ms(23));
        // Growing delay shows.
        assert_eq!(add(32, 114, 3), ms(117));
        assert_eq!(add(48, 214, 3), ms(217));
        // A faster one is the new measure.
        assert_eq!(add(64, 10, 3), ms(17));
        assert_eq!(add(80, 14, 3), ms(21));
    }
}

#[test]
fn drifting_clocks_are_forgiven() {
    let mut delay = Delay::default();
    // The client's clock gains 6 ms a minute, for an hour.
    for second in 0..3600 {
        let arrived = ms(second * 1000 + second / 10 + 10);
        let found = delay.add(ms(second * 1000), arrived, arrived, ms(10));
        assert!(found <= ms(23), "{found:?} after {second} s");
    }
}

#[test]
fn a_second_of_slow_encoding_does_not_stay() {
    let start = Instant::now();
    let stats = Stats::new(start);
    let second = |second: u64, encode_ms: u64, told_ms: Option<u64>| {
        if let Some(told) = told_ms {
            stats.encoding(ms(told));
        }
        for frame in 0..50 {
            let captured = second * 1000 + frame * 20;
            let arrived = start + ms(captured + encode_ms);
            stats.decoded(captured * 1000, arrived, arrived, arrived);
        }
        let delay = stats.report(start + ms(second * 1000), 0).delay;
        delay.map(|(average, _)| average)
    };
    // The host tells what the frames of the second before took.
    assert_eq!(second(0, 7, None), None);
    assert_eq!(second(1, 7, Some(7)), Some(ms(7)));
    assert_eq!(second(2, 30, Some(7)), Some(ms(30)));
    assert_eq!(second(3, 7, Some(30)), Some(ms(7)));
    assert_eq!(second(4, 7, Some(7)), Some(ms(7)));
}

#[test]
fn impossible_times_do_no_harm() {
    let mut delay = Delay::default();
    let most = Duration::from_micros(u64::MAX);
    for captured in [Duration::ZERO, most, Duration::ZERO] {
        delay.add(captured, ms(5), ms(6), ms(1));
    }
}

fn frame(id: u32, length: usize) -> Frame {
    let info = FrameInfo {
        id,
        keyframe: id == 0,
        captured_us: 0,
    };
    Frame {
        info,
        data: vec![0; length],
    }
}

#[test]
fn a_report() {
    let start = Instant::now();
    let stats = Stats::new(start);
    stats.round_trip(ms(20));
    let still = stats.report(start + ms(500), 0).to_string();
    assert_eq!(
        still,
        "0.0 pictures a second, 0.0 Mbps, round trip 20.0 ms, 0 skipped so far"
    );

    stats.encoding(ms(4));
    stats.target(4_500);
    stats.size(1280, 720);
    let start = start + ms(500);
    for id in 0..4 {
        stats.arrived(&frame(id, 125_000));
        let arrived = start + ms(16) * id;
        let captured = u64::from(id) * 16_000;
        stats.decoded(captured, arrived, arrived + ms(2), arrived + ms(3));
    }
    // A frame that never became a picture.
    stats.arrived(&frame(4, 1));
    let report = stats.report(start + ms(1000), 3);
    assert_eq!((report.shown, report.skipped), (3, 2));
    assert_eq!(
        report.to_string(),
        "3.0 pictures a second of 1280x720, 4.0 of at most 4.5 Mbps, round trip 20.0 ms, \
         encoding 4.0 ms, decoding 2.0 ms, delay about 17 ms (longest 17), 2 skipped so far"
    );
    // Each report starts again.
    assert_eq!(stats.report(start + ms(2000), 3).shown, 0);
}

/// Whether the decoder ever counts as too slow. Frames come every 16 ms, `late` of them at once.
fn falls_behind(decode_ms: u64, late: u64) -> bool {
    let start = Instant::now();
    let mut backlog = Backlog::new(start);
    let mut now = start;
    (0..300).any(|frame: u64| {
        let asked = now;
        let comes = start + ms(frame.max(late) * 16);
        let got = asked.max(comes);
        now = got + ms(decode_ms);
        backlog.too_long(asked, got)
    })
}

#[test]
fn only_a_slow_decoder_skips() {
    assert!(!falls_behind(3, 0));
    assert!(!falls_behind(14, 0));
    assert!(falls_behind(20, 0));
    // Half a second of frames at once after the network was gone.
    assert!(!falls_behind(3, 30));
}
