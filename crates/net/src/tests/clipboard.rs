//! What is copied: that it arrives, and that everything else hardly notices.

use std::time::Instant;

use wr_connect_protocol::clipboard::{Clip, Kind, MAX_PIECE_LEN, MAX_TEXT_LEN};
use wr_connect_protocol::messages::Input;

use super::link::Conditions;
use super::simulation::{Also, COPIED_AT, Second, run_with};
use super::*;
use crate::START_KBPS;
use crate::rate::Rate;

/// The worst of some seconds: the latest input and cursor, the 99th percentile of the sound's delay,
/// the 95th of the video's, and the fewest pictures in one second.
#[derive(Debug)]
pub struct Worst {
    pub input: u128,
    pub cursor: u128,
    pub sound: u128,
    pub video: u128,
    pub pictures: usize,
}

pub fn worst(seconds: &[Second]) -> Worst {
    let sorted = |pick: fn(&Second) -> &Vec<u128>| {
        let mut all: Vec<_> = seconds.iter().flat_map(pick).copied().collect();
        all.sort_unstable();
        all
    };
    let (sound, video) = (sorted(|s| &s.sound), sorted(|s| &s.delays));
    Worst {
        input: seconds.iter().map(|s| s.input).max().unwrap(),
        cursor: seconds.iter().map(|s| s.cursor).max().unwrap(),
        sound: sound[sound.len() * 99 / 100],
        video: video[video.len() * 95 / 100],
        pictures: seconds.iter().map(|s| s.delays.len()).min().unwrap(),
    }
}

/// Without anything copied, then the same seconds with a megabyte on its way in both directions, and
/// how many seconds each takes: to the client, and to the host.
fn measure(mbps: f64, length: usize) -> (Worst, Worst, [usize; 2]) {
    let run = |also| run_with(&[(0.0, Conditions::deep(mbps))], length, 7, also);
    let seconds = run(Also::SoundAndCopy(Kind::Text, MAX_TEXT_LEN));
    let times = [0, 1].map(|way| {
        let arrived: usize = seconds.iter().map(|s| s.copied[way]).sum();
        assert!(arrived >= MAX_TEXT_LEN, "{mbps}, {way}: only {arrived}");
        let last = seconds.iter().rposition(|s| s.copied[way] > 0).unwrap();
        last + 1 - COPIED_AT
    });
    let end = COPIED_AT + times[0].max(times[1]);
    let without = worst(&run(Also::Sound)[COPIED_AT..end]);
    let seen = (without, worst(&seconds[COPIED_AT..end]), times);
    println!("{mbps}: {seen:?}");
    seen
}

#[test]
fn a_megabyte_hardly_shows() {
    for (mbps, length) in [(20.0, 14), (4.0, 40), (1.0, 90)] {
        let (without, with, _) = measure(mbps, length);
        assert!(with.input < 120, "{mbps}");
        assert!(with.cursor < without.cursor + 50, "{mbps}");
        assert!(with.sound < without.sound + 50, "{mbps}");
        assert!(with.video < without.video + 50, "{mbps}");
        // One of them can be the second in which the pictures get smaller.
        assert!(with.pictures >= without.pictures / 2, "{mbps}");
    }
}

/// The first picture is so large that at 1 Mbps it takes most of a second.
#[test]
fn the_pointer_overtakes_a_large_picture() {
    let seconds = run_with(&[(0.0, Conditions::deep(1.0))], 3, 7, Also::Sound);
    let late = seconds[1].cursor;
    assert!(late < 200, "{late}");
}

#[test]
fn what_the_video_leaves_over_is_used() {
    let start = Instant::now();
    let mut rate = Rate::new(start);
    let mut copied = |busy: bool| {
        let mut bytes = 0;
        for at in 0..1000 {
            let now = start + ms(at);
            // A picture of the size that the rate allows, 50 times a second.
            if busy && at % 20 == 0 {
                rate.frame_sent(at as u32, rate.target_kbps() as usize * 20 / 8, now);
            }
            while rate.has_room(now, 1000) {
                bytes += 1000;
            }
            // It leaves at once.
            rate.packets_sent(now, 1_000_000);
            rate.arrived_with(now, 0);
        }
        bytes * 8 / 1000
    };
    let (next_to_video, alone) = (copied(true), copied(false));
    let all = START_KBPS as usize;
    assert!(
        (all / 5..all / 3).contains(&next_to_video),
        "{next_to_video}"
    );
    assert!((all * 9 / 10..all * 11 / 10).contains(&alone), "{alone}");
}

#[test]
fn a_short_copy_takes_nothing_from_the_video() {
    let start = Instant::now();
    let mut rate = Rate::new(start);
    let mut at = 0;
    // What the video may use right after this much more was sent.
    let mut copied = |rate: &mut Rate, kib: usize| {
        for _ in 0..kib {
            while !rate.has_room(start + ms(at), 1024) {
                at += 1;
            }
            rate.packets_sent(start + ms(at), 1024);
            rate.arrived_with(start + ms(at), 0);
        }
        let target = rate.target_kbps();
        at += 200;
        rate.tick(start + ms(at));
        target
    };
    assert_eq!(copied(&mut rate, 1), START_KBPS);
    assert_eq!(copied(&mut rate, 8), START_KBPS);
    assert_eq!(copied(&mut rate, 9), START_KBPS * 3 / 4);
    // After a pause it starts from nothing.
    assert_eq!(copied(&mut rate, 1), START_KBPS);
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
