//! The frame header, the order of frames and the keyframe limit.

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
