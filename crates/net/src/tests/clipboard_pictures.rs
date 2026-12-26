//! The largest picture on its way in both directions, which takes up to a minute.

use wr_connect_protocol::clipboard::{Kind, MAX_IMAGE_LEN};

use super::clipboard::{Worst, worst};
use super::link::Conditions;
use super::simulation::{Also, COPIED_AT, run_with};
use super::*;

/// The worst without a picture and with one while it is on its way, and how many seconds it takes to
/// the client and to the host.
fn measure(script: &[(f64, Conditions)], length: usize) -> (Worst, Worst, [Option<usize>; 2]) {
    let run = |also| run_with(script, length, 7, also);
    let seconds = run(Also::SoundAndCopy(Kind::Image, MAX_IMAGE_LEN));
    let times = [0, 1].map(|way| {
        let mut arrived = 0;
        let last = seconds.iter().position(|second| {
            arrived += second.copied[way];
            arrived >= MAX_IMAGE_LEN
        });
        last.map(|last| last + 1 - COPIED_AT)
    });
    let end = match times {
        [Some(a), Some(b)] => COPIED_AT + a.max(b),
        _ => length,
    };
    let without = worst(&run(Also::Sound)[COPIED_AT..end]);
    let seen = (without, worst(&seconds[COPIED_AT..end]), times);
    println!("{seen:?}");
    seen
}

/// The video uses all it may the whole time, so this is the longest that it takes.
fn hardly_shows(conditions: Conditions, most: [usize; 2]) {
    let (without, with, times) = measure(&[(0.0, conditions)], COPIED_AT + most[0]);
    for (time, most) in times.into_iter().zip(most) {
        assert!(time.is_some_and(|time| time <= most), "{times:?}");
    }
    assert!(with.input < without.input + 40);
    assert!(with.cursor < without.cursor + 40);
    assert!(with.sound < without.sound + 20);
    assert!(with.video < without.video + 30);
    assert!(with.pictures >= without.pictures * 4 / 5);
}

#[test]
fn the_largest_picture_hardly_shows_at_home() {
    let delay = ms(5);
    let conditions = Conditions::deep(100.0);
    hardly_shows(
        Conditions {
            delay,
            ..conditions
        },
        [55, 10],
    );
}

#[test]
fn the_largest_picture_hardly_shows_on_a_slower_network() {
    hardly_shows(Conditions::deep(20.0), [62, 30]);
}

/// What is on its way then has to leave first. That is the reason for the limit on the client.
#[test]
fn input_is_not_late_for_long_when_the_network_gets_slow() {
    let script = [(0.0, Conditions::deep(20.0)), (12.5, Conditions::deep(2.0))];
    let (_, with, _) = measure(&script, 25);
    assert!(with.input < 250);
}
