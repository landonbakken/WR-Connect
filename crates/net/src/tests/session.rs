//! What goes between a host and client that are connected.

use std::thread;
use std::time::Instant;

use wr_connect_protocol::messages::{
    ClientControl, Cursor, CursorShape, Input, Key, MAX_CURSOR, Place,
};

use super::relay::{Conditions, Relay};
use super::*;

fn next_input(events: &mut HostEvents) -> Input {
    wait_for(events, |event| match event {
        HostEvent::Input(input) => Some(input),
        _ => None,
    })
}

fn next_control(events: &mut HostEvents) -> ClientControl {
    wait_for(events, |event| match event {
        HostEvent::Control(control) => Some(control),
        _ => None,
    })
}

fn press(usage: u8, down: bool) -> Input {
    let key = Key::Board(usage);
    Input::Key { key, down }
}

#[test]
fn every_kind_of_message() {
    let (host, mut events) = listen();
    // From before the client, so it must not see this.
    host.send_cursor(Cursor::Place(None));
    let mut connected = join(&host);
    wait_connected(&mut events);

    let input = [
        press(4, true),
        Input::Scroll { x: 0, y: 120 },
        press(4, false),
    ];
    for input in input.clone() {
        connected.client.input(input);
    }
    for input in input {
        assert!(next_input(&mut events) == input);
    }
    connected.client.set_bitrate(20_000);
    let bitrate_kbps = 20_000;
    let settings = ClientControl::Settings { bitrate_kbps };
    assert_eq!(next_control(&mut events), settings);

    let shape = Cursor::Shape(CursorShape {
        width: MAX_CURSOR,
        height: MAX_CURSOR,
        hot_x: 0,
        hot_y: 0,
        rgba: vec![9; usize::from(MAX_CURSOR).pow(2) * 4],
    });
    let place = Cursor::Place(Some(Place { x: 5, y: -6 }));
    host.send_cursor(shape.clone());
    host.send_cursor(place.clone());
    host.send_stats(1234);
    let (mut cursors, mut stats, mut heartbeats) = (Vec::new(), None, 0);
    while cursors.len() < 2 || stats.is_none() || heartbeats < 3 {
        match connected.events.wait().unwrap() {
            ClientEvent::Cursor(cursor) => cursors.push(cursor),
            ClientEvent::Stats { encode_us } => stats = Some(encode_us),
            ClientEvent::Heartbeat { last_frame } => {
                assert_eq!(last_frame, None);
                heartbeats += 1;
            }
            ClientEvent::Ended(ended) => panic!("{ended:?}"),
        }
    }
    assert!(cursors == [shape, place]);
    assert_eq!(stats, Some(1234));
    assert!(connected.client.round_trip() < ms(100));
}

fn wait_sent(events: &mut HostEvents, wanted: u32) {
    let id = wait_for(events, |event| match event {
        HostEvent::FrameSent { id } => Some(id),
        _ => None,
    });
    assert_eq!(id, wanted);
}

#[test]
fn frames() {
    let (host, mut events) = listen();
    for connection in 0..2 {
        let mut connected = join(&host);
        wait_connected(&mut events);
        // Left over from an earlier client: answered, but not sent.
        host.send_frame(frame(70, false, 1, 10));
        wait_sent(&mut events, 70);
        host.send_frame(frame(71, true, 2, 3_000_000));
        wait_sent(&mut events, 71);
        host.send_frame(frame(72, false, 3, 1));
        wait_sent(&mut events, 72);
        let first = connected.video.wait().unwrap();
        assert!(first == frame(0, true, 2, 3_000_000), "{connection}");
        assert!(connected.video.wait().unwrap() == frame(1, false, 3, 1));
        drop(connected);
        wait_disconnected(&mut events);
    }
}

/// The time until the next request that gets through, if there is one within a second.
fn request_time(events: &mut HostEvents) -> Option<Duration> {
    let start = Instant::now();
    let mut seconds = 0;
    wait_for(events, |event| match event {
        HostEvent::Control(control) => {
            assert_eq!(control, ClientControl::KeyframeRequest);
            Some(Some(start.elapsed()))
        }
        HostEvent::Alive => {
            seconds += 1;
            (seconds == 2).then_some(None)
        }
        _ => None,
    })
}

#[test]
fn keyframe_requests_repeat_until_one_comes() {
    let (host, mut events) = listen();
    let mut connected = join(&host);
    wait_connected(&mut events);
    for _ in 0..20 {
        connected.video.request_keyframe();
    }
    assert!(request_time(&mut events).unwrap() < ms(200));
    let again = request_time(&mut events).unwrap();
    assert!(again > ms(150) && again < ms(600), "{again:?}");
    host.send_frame(frame(1, true, 0, 100));
    connected.video.wait().unwrap();
    // One more may have been on its way.
    let _ = request_time(&mut events);
    assert_eq!(request_time(&mut events), None);
}

/// A decoder that hangs gets a fresh start instead of all the old frames.
#[test]
fn slow_decoder() {
    let (host, mut events) = listen();
    let mut connected = join(&host);
    wait_connected(&mut events);
    for id in 0..40 {
        host.send_frame(frame(id, id == 0, 0, 100));
        wait_sent(&mut events, id);
    }
    assert!(request_time(&mut events).is_some());
    for id in 0..30 {
        assert_eq!(connected.video.wait().unwrap().info.id, id);
    }
    host.send_frame(frame(40, false, 0, 100));
    host.send_frame(frame(41, true, 0, 100));
    assert_eq!(connected.video.wait().unwrap().info.id, 41);
}

/// While the network is gone old mouse moves are dropped, but no key is.
#[test]
fn input_during_an_outage() {
    let (host, mut events) = listen();
    let relay = Relay::start(host.address(), Conditions::new(5, 0.0), 1);
    let connected = connect(relay.address, &key(), Request::Check).unwrap();
    wait_connected(&mut events);
    connected.client.input(press(4, true));
    assert!(next_input(&mut events) == press(4, true));

    relay.set_loss(1.0);
    let place = |x| Input::MouseMove { x, y: 0 };
    for x in 0..5000 {
        connected.client.input(place(x));
        if x % 1000 == 999 {
            connected.client.input(press(5, true));
            connected.client.input(press(5, false));
        }
        if x % 50 == 0 {
            // Lets the network take what it can.
            thread::sleep(ms(5));
        }
    }
    relay.set_loss(0.0);
    let (mut moves, mut keys) = (0, Vec::new());
    let mut newest = None;
    while keys.len() < 10 {
        match next_input(&mut events) {
            Input::MouseMove { x, .. } => {
                assert!(newest < Some(x));
                newest = Some(x);
                moves += 1;
            }
            Input::Key { down, .. } => {
                // Each press comes after the move that was made before it.
                assert_eq!(newest, Some(keys.len() as u16 / 2 * 1000 + 999));
                keys.push(down);
            }
            _ => panic!("nothing else was sent"),
        }
    }
    assert_eq!(keys, [true, false].repeat(5));
    assert!(moves < 1500, "{moves} moves were sent");
}
