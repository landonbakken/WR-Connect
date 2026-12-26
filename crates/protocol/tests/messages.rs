//! Round trips, ranges and the input queue.

use wr_connect_protocol::framing::{Error, Message, decode, encode};
use wr_connect_protocol::messages::*;

fn round_trip<M: Message + PartialEq>(message: M) {
    let bytes = encode(&message).unwrap();
    assert!(decode::<M>(&bytes[4..]).ok() == Some(message));
}

/// Refused both when sending and when a peer sends it anyway.
fn out_of_range<M: Message>(message: M) {
    assert!(encode(&message).err() == Some(Error::OutOfRange));
    let body = postcard::to_allocvec(&message).unwrap();
    assert!(decode::<M>(&body).err() == Some(Error::OutOfRange));
}

fn key(key: Key) -> Input {
    Input::Key { key, down: true }
}

fn release(usage: u8) -> Input {
    Input::Key {
        key: Key::Board(usage),
        down: false,
    }
}

fn heartbeat(keys: usize, buttons: usize) -> Input {
    Input::Heartbeat {
        keys: vec![Key::Board(LAST_KEY); keys],
        buttons: vec![Button::Forward; buttons],
    }
}

fn shape(width: u16, height: u16, hot_x: u16, hot_y: u16) -> CursorShape {
    CursorShape {
        width,
        height,
        hot_x,
        hot_y,
        picture: (1920, 1080),
        rgba: vec![7; usize::from(width) * usize::from(height) * 4],
    }
}

#[test]
fn input() {
    for k in [
        Key::Board(FIRST_KEY),
        Key::Board(LAST_KEY),
        Key::PlayPause,
        Key::Stop,
        Key::NextTrack,
        Key::PreviousTrack,
    ] {
        round_trip(key(k));
    }
    for button in [
        Button::Left,
        Button::Right,
        Button::Middle,
        Button::Back,
        Button::Forward,
    ] {
        round_trip(Input::Button {
            button,
            down: false,
        });
    }
    round_trip(Input::MouseMove { x: 65535, y: 0 });
    round_trip(Input::Scroll {
        x: MAX_SCROLL,
        y: -MAX_SCROLL,
    });
    round_trip(Input::ReleaseAll);
    round_trip(heartbeat(0, 0));
    round_trip(heartbeat(MAX_HELD_KEYS, 5));

    out_of_range(key(Key::Board(FIRST_KEY - 1)));
    out_of_range(key(Key::Board(LAST_KEY + 1)));
    out_of_range(Input::Scroll {
        x: MAX_SCROLL + 1,
        y: 0,
    });
    out_of_range(Input::Scroll {
        x: 0,
        y: -MAX_SCROLL - 1,
    });
    out_of_range(heartbeat(MAX_HELD_KEYS + 1, 0));
    out_of_range(heartbeat(0, 6));
    out_of_range(Input::Heartbeat {
        keys: vec![Key::Board(0)],
        buttons: Vec::new(),
    });
}

#[test]
fn control() {
    round_trip(ClientControl::KeyframeRequest);
    for bitrate_kbps in [MIN_BITRATE_KBPS, MAX_BITRATE_KBPS] {
        round_trip(ClientControl::Settings { bitrate_kbps });
    }
    for bitrate_kbps in [MIN_BITRATE_KBPS - 1, MAX_BITRATE_KBPS + 1] {
        out_of_range(ClientControl::Settings { bitrate_kbps });
    }
    for take_over in [false, true] {
        round_trip(Opening { take_over });
    }
    round_trip(Welcome::Started);
    round_trip(Welcome::InUse);
    round_trip(HostControl::TakenOver);
    round_trip(HostControl::Heartbeat { last_frame: None });
    round_trip(HostControl::Heartbeat {
        last_frame: Some(u32::MAX),
    });
    for kbps in [MIN_VIDEO_KBPS, MAX_BITRATE_KBPS] {
        round_trip(HostControl::Target { kbps });
    }
    for kbps in [MIN_VIDEO_KBPS - 1, MAX_BITRATE_KBPS + 1] {
        out_of_range(HostControl::Target { kbps });
    }
    round_trip(HostControl::Stats {
        encode_us: MAX_STAT_US,
    });
    out_of_range(HostControl::Stats {
        encode_us: MAX_STAT_US + 1,
    });
}

#[test]
fn cursor() {
    round_trip(Cursor::Shape(shape(1, 1, 0, 0)));
    round_trip(Cursor::Shape(shape(MAX_CURSOR, 1, MAX_CURSOR - 1, 0)));
    for bad in [
        shape(0, 1, 0, 0),
        shape(1, 0, 0, 0),
        shape(MAX_CURSOR + 1, 1, 0, 0),
        shape(1, MAX_CURSOR + 1, 0, 0),
        shape(2, 2, 2, 0),
        shape(2, 2, 0, 2),
    ] {
        out_of_range(Cursor::Shape(bad));
    }
    for change in [-1isize, 1] {
        let mut bad = shape(2, 2, 0, 0);
        let length = bad.rgba.len().saturating_add_signed(change);
        bad.rgba.resize(length, 0);
        out_of_range(Cursor::Shape(bad));
    }

    let low = -(MAX_CURSOR as i16);
    round_trip(Cursor::Place(None));
    for (x, y) in [(low, low), (MAX_WIDTH, MAX_HEIGHT)] {
        round_trip(Cursor::Place(Some(Place { x, y })));
    }
    for (x, y) in [
        (low - 1, 0),
        (0, low - 1),
        (MAX_WIDTH + 1, 0),
        (0, MAX_HEIGHT + 1),
    ] {
        out_of_range(Cursor::Place(Some(Place { x, y })));
    }
}

fn moved(x: u16) -> Input {
    Input::MouseMove { x, y: 1 }
}

fn drain(queue: &mut InputQueue) -> Vec<Input> {
    std::iter::from_fn(|| queue.pop()).collect()
}

fn queued(inputs: impl IntoIterator<Item = Input>) -> Vec<Input> {
    let mut queue = InputQueue::default();
    for input in inputs {
        queue.push(input);
    }
    drain(&mut queue)
}

#[test]
fn a_newer_move_replaces_a_queued_one() {
    assert!(queued([moved(1), moved(2), moved(3)]) == [moved(3)]);
}

#[test]
fn a_move_never_passes_anything_else() {
    for other in [
        key(Key::Board(4)),
        release(4),
        Input::Button {
            button: Button::Left,
            down: true,
        },
        Input::Scroll { x: 0, y: 120 },
        Input::ReleaseAll,
        heartbeat(1, 0),
    ] {
        let sent = queued([moved(1), other.clone(), moved(2), moved(3)]);
        assert!(sent == [moved(1), other, moved(3)]);
    }
}

#[test]
fn a_move_after_the_queue_is_emptied_is_kept() {
    let mut queue = InputQueue::default();
    queue.push(moved(1));
    assert!(drain(&mut queue) == [moved(1)]);
    queue.push(moved(2));
    assert!(drain(&mut queue) == [moved(2)]);
}

/// A full queue: one move, then key presses.
fn full() -> InputQueue {
    let mut queue = InputQueue::default();
    queue.push(moved(9));
    for _ in 1..INPUT_QUEUE {
        queue.push(key(Key::Board(4)));
    }
    queue
}

#[test]
fn a_full_queue_releases_everything() {
    let mut queue = full();
    queue.push(release(4));
    assert!(drain(&mut queue) == [Input::ReleaseAll, moved(9), release(4)]);

    // The new input being a move, the older place is not needed.
    let mut queue = full();
    queue.push(moved(10));
    assert!(drain(&mut queue) == [Input::ReleaseAll, moved(10)]);
}

#[test]
fn a_move_still_replaces_the_last_one_when_full() {
    let mut queue = InputQueue::default();
    for _ in 1..INPUT_QUEUE {
        queue.push(key(Key::Board(4)));
    }
    queue.push(moved(1));
    queue.push(moved(2));
    let sent = drain(&mut queue);
    assert_eq!(sent.len(), INPUT_QUEUE);
    assert!(sent.last() == Some(&moved(2)));
}

#[test]
fn the_queue_stays_bounded_and_a_release_is_never_lost() {
    let mut queue = InputQueue::default();
    // The press has been sent. Its release is queued and then buried under far more input than
    // the queue holds.
    queue.push(key(Key::Board(4)));
    assert!(queue.pop() == Some(key(Key::Board(4))));
    queue.push(release(4));
    for _ in 0..10 * INPUT_QUEUE {
        queue.push(Input::Scroll { x: 0, y: 1 });
    }
    let sent = drain(&mut queue);
    assert!(sent.len() <= INPUT_QUEUE);
    assert!(
        sent.iter()
            .any(|input| *input == Input::ReleaseAll || *input == release(4))
    );
}
