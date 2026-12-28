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

fn motion(dx: i16, dy: i16) -> Input {
    Input::MouseMotion { dx, dy }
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
    round_trip(motion(MAX_MOTION, -MAX_MOTION));
    round_trip(Input::Scroll {
        x: MAX_SCROLL,
        y: -MAX_SCROLL,
    });
    round_trip(Input::ReleaseAll);
    round_trip(heartbeat(0, 0));
    round_trip(heartbeat(MAX_HELD_KEYS, 5));

    out_of_range(key(Key::Board(FIRST_KEY - 1)));
    out_of_range(key(Key::Board(LAST_KEY + 1)));
    out_of_range(motion(MAX_MOTION + 1, 0));
    out_of_range(motion(0, i16::MIN));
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
    round_trip(ClientControl::LockHost);
    for bitrate_kbps in [MIN_BITRATE_KBPS, MAX_BITRATE_KBPS] {
        round_trip(ClientControl::Settings { bitrate_kbps });
    }
    for bitrate_kbps in [MIN_BITRATE_KBPS - 1, MAX_BITRATE_KBPS + 1] {
        out_of_range(ClientControl::Settings { bitrate_kbps });
    }
    // The longest name in bytes fits.
    for name in ["Anna", &"\u{1D538}".repeat(32)] {
        let name = || name.to_string();
        for take_over in [false, true] {
            round_trip(Opening {
                take_over,
                name: name(),
            });
        }
        round_trip(Welcome::InUse { name: name() });
        round_trip(HostControl::TakenOver { name: name() });
    }
    round_trip(Welcome::Started);
    // Too long, a line end and right-to-left.
    for name in [&"a".repeat(33), "Anna\nBen", "Anna\u{202E}neB"] {
        let name = || name.to_string();
        out_of_range(Opening {
            take_over: true,
            name: name(),
        });
        out_of_range(Welcome::InUse { name: name() });
        out_of_range(HostControl::TakenOver { name: name() });
    }
    for (raw, clean) in [
        ("  Anna   O'Neil-2._ ", "Anna O'Neil-2._"),
        ("<Ben>\r\n", "Ben"),
        (&format!("{} b", "a".repeat(31)), &"a".repeat(31)),
        ("\u{202E}!", "Someone"),
    ] {
        assert_eq!(clean_name(raw), clean);
    }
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
    let stats = |encode_us, sent, lost| HostControl::Stats {
        encode_us,
        sent,
        lost,
    };
    round_trip(stats(None, 0, 0));
    round_trip(stats(Some(MAX_STAT_US), MAX_STAT_PACKETS, MAX_STAT_PACKETS));
    out_of_range(stats(Some(MAX_STAT_US + 1), 0, 0));
    out_of_range(stats(None, MAX_STAT_PACKETS + 1, 0));
    out_of_range(stats(None, 0, MAX_STAT_PACKETS + 1));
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

fn drain(queue: &mut InputQueue) -> Vec<Input> {
    std::iter::from_fn(|| queue.pop()).collect()
}

#[test]
fn motion_is_added_up_and_stays_in_order() {
    let click = |down| Input::Button {
        button: Button::Left,
        down,
    };
    let mut queue = InputQueue::default();
    for input in [
        motion(3, -1),
        motion(4, -2),
        click(true),
        motion(-5, 0),
        motion(-5, 9),
        click(false),
        // Too much for one message.
        motion(MAX_MOTION, 0),
        motion(2, 0),
    ] {
        queue.push(input);
    }
    let sent = drain(&mut queue);
    let rest = [motion(MAX_MOTION, 0), motion(2, 0)];
    let first = [motion(7, -3), click(true), motion(-10, 9), click(false)];
    assert!(sent == [&first[..], &rest[..]].concat());

    // Also when the link has stalled and the clicks are thrown away.
    for _ in 0..INPUT_QUEUE / 2 {
        queue.push(motion(1, -1));
        queue.push(click(true));
    }
    queue.push(motion(1, -1));
    let half = INPUT_QUEUE as i16 / 2;
    assert!(drain(&mut queue) == [Input::ReleaseAll, motion(half + 1, -half - 1)]);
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
