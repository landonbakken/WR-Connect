//! The frame header, the order of frames, skipping captures and the keyframe limit.

use std::time::{Duration, Instant};
use wr_connect_protocol::video::*;

const NONE: [u32; 0] = [];

fn frame(id: u32, keyframe: bool) -> Frame {
    sized(id, keyframe, 1)
}

fn sized(id: u32, keyframe: bool, length: usize) -> Frame {
    let info = FrameInfo {
        id,
        keyframe,
        captured_us: 0,
    };
    Frame {
        info,
        data: vec![0; length],
    }
}

fn add(ordered: &mut Ordered, id: u32, keyframe: bool) -> Vec<u32> {
    let frames = ordered.add(frame(id, keyframe));
    frames.iter().map(|frame| frame.info.id).collect()
}

fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

#[test]
fn header() {
    let info = FrameInfo {
        id: 0x0102_0304,
        keyframe: true,
        captured_us: 0x0506_0708_090A_0B0C,
    };
    let bytes = [1, 2, 3, 4, 1, 5, 6, 7, 8, 9, 10, 11, 12];
    assert_eq!(info.to_bytes(), bytes);
    assert_eq!(FrameInfo::from_bytes(bytes), Some(info));
    let mut other = bytes;
    other[4] = 0;
    assert!(!FrameInfo::from_bytes(other).unwrap().keyframe);
    other[4] = 2;
    assert_eq!(FrameInfo::from_bytes(other), None);
}

#[test]
fn frames_come_out_in_order() {
    let mut ordered = Ordered::default();
    // The first keyframe is large, so smaller frames can overtake it.
    assert_eq!(add(&mut ordered, 2, false), NONE);
    assert_eq!(add(&mut ordered, 1, false), NONE);
    assert_eq!(add(&mut ordered, 0, true), [0, 1, 2]);
    assert_eq!(add(&mut ordered, 3, false), [3]);
    // Again, or from before.
    assert_eq!(add(&mut ordered, 3, false), NONE);
    assert_eq!(add(&mut ordered, 0, true), NONE);
    assert!(!ordered.needs_keyframe());
}

#[test]
fn keyframe_replaces_what_is_older() {
    let mut ordered = Ordered::default();
    add(&mut ordered, 0, true);
    assert_eq!(add(&mut ordered, 2, false), NONE);
    assert_eq!(add(&mut ordered, 5, false), NONE);
    assert_eq!(add(&mut ordered, 4, true), [4, 5]);
    assert_eq!(add(&mut ordered, 1, false), NONE);
    assert_eq!(add(&mut ordered, 6, false), [6]);
}

#[test]
fn lost_frame_waits_for_a_keyframe() {
    let mut ordered = Ordered::default();
    add(&mut ordered, 0, true);
    ordered.lose();
    assert!(ordered.needs_keyframe());
    assert_eq!(add(&mut ordered, 1, false), NONE);
    assert_eq!(add(&mut ordered, 3, false), NONE);
    assert_eq!(add(&mut ordered, 2, true), [2, 3]);
    assert!(!ordered.needs_keyframe());
}

#[test]
fn what_waits_is_bounded() {
    let mut ordered = Ordered::default();
    add(&mut ordered, 0, true);
    for id in 2..2 + MAX_HELD as u32 {
        assert_eq!(add(&mut ordered, id, false), NONE);
        assert!(!ordered.needs_keyframe());
    }
    let last = 2 + MAX_HELD as u32;
    add(&mut ordered, last, false);
    assert!(ordered.needs_keyframe());
    // Too late now, because the frame after it is gone.
    assert_eq!(add(&mut ordered, 1, true), NONE);
    assert_eq!(add(&mut ordered, last + 1, true), [last + 1]);

    let mut ordered = Ordered::default();
    let count = MAX_HELD_BYTES / MAX_FRAME_LEN;
    for id in 1..=count as u32 {
        ordered.add(sized(id, false, MAX_FRAME_LEN));
        assert!(!ordered.needs_keyframe());
    }
    ordered.add(frame(100, false));
    assert!(ordered.needs_keyframe());
    // The last ID does not overflow.
    assert_eq!(add(&mut ordered, u32::MAX, true), [u32::MAX]);
}

#[test]
fn captures_are_skipped_when_nothing_arrives() {
    let start = Instant::now();
    let trip = ms(40);
    let limit = trip + BEHIND;
    let mut pace = Pace::new(start, trip);
    assert!(!pace.should_skip(start + ms(1000), trip));
    let start = start + ms(1000);
    pace.sent(0, start);
    pace.sent(1, start + ms(10));
    pace.sent(2, start + ms(20));
    assert!(!pace.should_skip(start + limit, trip));
    assert!(pace.should_skip(start + limit + ms(1), trip));
    // A newer frame that arrived shows that the network works, even if an older one did not.
    pace.acked(1);
    assert!(!pace.should_skip(start + limit + ms(1), trip));
    assert!(pace.should_skip(start + limit + ms(21), trip));
    pace.acked(0);
    assert!(pace.should_skip(start + limit + ms(21), trip));
    pace.acked(2);
    assert!(!pace.should_skip(start + limit + ms(21), trip));
}

/// A queue in the network makes the round trip longer, which must not allow an even longer one.
#[test]
fn shortest_round_trip_counts_until_it_is_old() {
    let start = Instant::now();
    let mut pace = Pace::new(start, ms(20));
    let mut skips = |at: u64, trip| {
        pace.sent(at as u32, start + ms(at));
        let skip = pace.should_skip(start + ms(at + 150), ms(trip));
        pace.acked(at as u32);
        skip
    };
    assert!(skips(0, 100));
    assert!(skips(2000, 100));
    assert!(skips(3000, 100));
    assert!(skips(5900, 100));
    // The route has changed for good.
    assert!(!skips(6500, 100));
    assert!(skips(6600, 20));
}

#[test]
fn keyframe_requests_are_limited() {
    let start = Instant::now();
    let mut limit = KeyframeLimit::default();
    assert!(limit.allows(start));
    limit.sent(start);
    assert!(!limit.allows(start + KEYFRAME_GAP - ms(1)));
    assert!(limit.allows(start + KEYFRAME_GAP));
}
