//! Sound next to the video: what it costs, and that neither spoils the other.

use std::time::Instant;

use wr_connect_protocol::sound::{HEADER_LEN, MAX_DATA_LEN, Packet, data_len};

use super::link::Conditions;
use super::simulation::{Also, run_with};
use super::*;
use crate::START_KBPS;
use crate::rate::Rate;

fn packet(number: u32) -> Packet {
    Packet {
        number,
        captured_us: 5,
        data: Some(vec![number as u8; MAX_DATA_LEN]),
    }
}

/// Everything of the last seconds: the part of the sound that arrived, in percent, then the 99th
/// percentile of its delay, the 95th of the video's, and the fewest pictures and the least video in
/// one second. Times are in milliseconds.
fn measure(conditions: Conditions) -> (usize, u128, u128, usize, u32) {
    let seconds = &run_with(&[(0.0, conditions)], 24, 7, Also::Sound)[4..];
    let sorted = |mut all: Vec<u128>| {
        all.sort_unstable();
        all
    };
    let sound = sorted(seconds.iter().flat_map(|s| s.sound.clone()).collect());
    let video = sorted(seconds.iter().flat_map(|s| s.delays.clone()).collect());
    let seen = (
        sound.len() / seconds.len(),
        sound[sound.len() * 99 / 100],
        video[video.len() * 95 / 100],
        seconds.iter().map(|s| s.delays.len()).min().unwrap(),
        seconds.iter().map(|s| s.target_kbps).min().unwrap(),
    );
    println!("{seen:?}");
    seen
}

#[test]
fn losses_cost_only_what_was_lost() {
    let (arrived, late, video, pictures, kbps) = measure(Conditions::new(20, 0.02));
    // It never waits for lost video to be sent again, which takes 40 ms more.
    assert!((96..=99).contains(&arrived) && late < 40);
    assert!(video < 150 && pictures >= 50);
    assert_eq!(kbps, 15_000);
}

#[test]
fn slow_links_carry_both() {
    // The last one is less than the least video and sound together.
    for (mbps, least, latest) in [(1.0, 8, 250), (0.5, 5, 250), (0.35, 4, 500)] {
        let (arrived, late, video, pictures, _) = measure(Conditions::deep(mbps));
        assert!(arrived >= 95 && late < latest, "{mbps}");
        assert!(video < 350 && pictures >= least, "{mbps}");
    }
}

#[test]
fn the_video_makes_room() {
    let start = Instant::now();
    let mut rate = Rate::new(start);
    let bytes = HEADER_LEN + data_len(128);
    rate.sound_sent(start, bytes);
    // 128 kbps, and what is around each packet.
    assert_eq!(rate.target_kbps(), START_KBPS - 164);
    rate.tick(start + ms(400));
    assert!(rate.target_kbps() < START_KBPS);
    rate.tick(start + ms(500));
    assert!(rate.target_kbps() >= START_KBPS);

    // If all the wanted video gets through, it still does.
    rate.set_limit(4_000);
    assert!(rate.is_enough());
    rate.sound_sent(start + ms(600), bytes);
    assert!(rate.is_enough());
    assert_eq!(rate.target_kbps(), 4_000);
    rate.tick(start + ms(1100));
    assert_eq!(rate.target_kbps(), 4_000);
}

#[test]
fn it_arrives_and_nobody_has_to_listen() {
    let (host, mut events) = listen();
    // Nobody is there yet, so this is not for the client that comes later.
    host.send_sound(packet(1));
    let Connected {
        client, mut sound, ..
    } = join(&host);
    wait_connected(&mut events);
    let silence = Packet {
        data: None,
        ..packet(3)
    };
    for sent in [packet(2), silence] {
        host.send_sound(sent.clone());
        assert!(sound.wait().unwrap() == sent);
    }
    // More than fits anywhere, with nobody taking it.
    for number in 100..200 {
        host.send_sound(packet(number));
        std::thread::sleep(ms(1));
    }
    std::thread::sleep(ms(100));
    let first = sound.wait().unwrap().number;
    assert!((150..200).contains(&first), "{first}");
    drop(client);
    let mut left = 0;
    while sound.wait().is_some() {
        left += 1;
    }
    assert!(left < 32, "{left}");
    wait_disconnected(&mut events);
}
