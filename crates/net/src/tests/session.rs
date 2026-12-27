//! What goes between a host and client that are connected.

use wr_connect_protocol::messages::{Cursor, CursorShape, Input, Key, MAX_CURSOR, Place};

use super::*;

fn next_input(events: &mut HostEvents) -> Input {
    wait_for(events, |event| match event {
        HostEvent::Input(input) => Some(input),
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
    // Less than the start, so it does not have to prove that the network carries it.
    connected.client.set_bitrate(3_000);
    wait_for(&mut events, |event| {
        matches!(event, HostEvent::Bitrate { kbps: 3_000 }).then_some(())
    });

    let shape = Cursor::Shape(CursorShape {
        width: MAX_CURSOR,
        height: MAX_CURSOR,
        hot_x: 0,
        hot_y: 0,
        picture: (1920, 1080),
        rgba: vec![9; usize::from(MAX_CURSOR).pow(2) * 4],
    });
    let place = Cursor::Place(Some(Place { x: 5, y: -6 }));
    host.send_cursor(shape.clone());
    host.send_cursor(place.clone());
    host.send_stats(1234);
    let (mut cursors, mut stats, mut heartbeats) = (Vec::new(), None, 0);
    let mut target = None;
    while cursors.len() < 2 || stats.is_none() || heartbeats < 3 || target != Some(3_000) {
        match connected.events.wait().unwrap() {
            ClientEvent::Cursor(cursor) => cursors.push(cursor),
            ClientEvent::Stats { encode_us, .. } => stats = encode_us.or(stats),
            ClientEvent::Heartbeat { last_frame } => {
                assert_eq!(last_frame, None);
                heartbeats += 1;
            }
            ClientEvent::Target { kbps } => target = Some(kbps),
            ClientEvent::Clip(_) | ClientEvent::ClipSent => panic!("nothing was copied"),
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
