//! What is copied: that it arrives, and that everything else hardly notices.

use wr_connect_protocol::clipboard::{Clip, MAX_PIECE_LEN};
use wr_connect_protocol::messages::Input;

use super::link::Conditions;
use super::simulation::{Also, run_with};
use super::*;

/// The first picture is so large that at 1 Mbps it takes most of a second.
#[test]
fn the_pointer_overtakes_a_large_picture() {
    let seconds = run_with(&[(0.0, Conditions::deep(1.0))], 3, 7, Also::Sound);
    let late = seconds[1].cursor;
    assert!(late < 200, "{late}");
}

fn piece(number: u8) -> Clip {
    Clip::Piece(vec![number; MAX_PIECE_LEN])
}

fn heard(events: &mut HostEvents) -> Clip {
    wait_for(events, |event| match event {
        HostEvent::Clip(clip) => Some(clip),
        _ => None,
    })
}

/// The next clip, or `None` for "there is room for another one".
fn next(events: &mut ClientEvents) -> Option<Clip> {
    loop {
        match events.wait().unwrap() {
            ClientEvent::Clip(clip) => return Some(clip),
            ClientEvent::ClipSent => return None,
            _ => {}
        }
    }
}

#[test]
fn it_goes_both_ways_and_only_to_the_client_it_was_for() {
    let (host, mut events) = listen();
    for _ in 0..2 {
        host.send_clip(piece(1));
        let mut connected = join(&host);
        // The caller does not know of this client yet.
        host.send_clip(piece(2));
        wait_connected(&mut events);
        for number in 3..6 {
            host.send_clip(piece(number));
            assert!(next(&mut connected.events) == Some(piece(number)));
            connected.client.clips().taken();
            wait_for(&mut events, |e| {
                matches!(e, HostEvent::ClipSent).then_some(())
            });
        }
        for number in 6..9 {
            connected.client.clips().send(piece(number));
            assert!(heard(&mut events) == piece(number));
            host.clip_taken();
            assert!(next(&mut connected.events).is_none());
        }
        drop(connected);
        wait_disconnected(&mut events);
    }
}

/// If nobody takes what was copied, as when the clipboard hangs, input still arrives.
#[test]
fn one_that_is_not_taken_stops_nothing_else() {
    let (host, mut events) = listen();
    let connected = join(&host);
    wait_connected(&mut events);
    // Far more than may be on its way.
    for _ in 0..100 {
        connected.client.clips().send(piece(1));
    }
    assert!(heard(&mut events) == piece(1));
    std::thread::sleep(ms(500));
    for x in 0..200 {
        connected.client.input(Input::MouseMove { x, y: 0 });
        wait_for(&mut events, |event| match event {
            HostEvent::Clip(_) => panic!("the first was not taken yet"),
            HostEvent::Input(input) => {
                assert!(input == Input::MouseMove { x, y: 0 });
                Some(())
            }
            _ => None,
        });
    }
}
