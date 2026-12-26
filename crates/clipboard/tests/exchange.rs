//! Two pretend computers with pretend clipboards. No real one is used here.

use std::collections::VecDeque;
use std::sync::mpsc;
use std::thread;

use wr_connect_clipboard::*;
use wr_connect_protocol::clipboard::{Clip, Kind, MAX_PIECE_LEN, MAX_TEXT_LEN};

/// A clipboard with UTF-16 and a mark, like that of Windows.
#[derive(Default)]
struct Pretend {
    units: Vec<u16>,
    marked: bool,
    private: bool,
    number: u32,
    busy: bool,
    /// What the other side has written here.
    written: u32,
}

impl Pretend {
    fn copy(&mut self, text: &str) {
        self.copy_units(text.encode_utf16().collect());
    }

    fn copy_units(&mut self, units: Vec<u16>) {
        self.units = units;
        (self.marked, self.private) = (false, false);
        self.number += 1;
    }

    fn text(&self) -> String {
        String::from_utf16_lossy(&self.units)
    }
}

impl Clipboard for Pretend {
    fn number(&mut self) -> u32 {
        self.number
    }

    fn read(&mut self) -> Result<(Found, u32), Busy> {
        let found = match self {
            Self { busy: true, .. } => return Err(Busy),
            Self { marked: true, .. } => Found::Ours,
            Self { private: true, .. } => Found::Nothing,
            _ => from_utf16(&self.units),
        };
        Ok((found, self.number))
    }

    fn write(&mut self, content: &Content, seen: u32) -> Result<u32, Busy> {
        let Content::Text(text) = content else {
            panic!("no picture was copied");
        };
        if self.busy || self.number != seen {
            return Err(Busy);
        }
        self.copy(text);
        self.marked = true;
        self.written += 1;
        Ok(self.number)
    }
}

struct Computer {
    clipboard: Pretend,
    exchange: Exchange,
    /// On their way to the other one.
    sent: VecDeque<Clip>,
    /// How many beginnings it ever sent.
    begun: u32,
    said: Vec<&'static str>,
}

impl Computer {
    fn new() -> Self {
        let mut clipboard = Pretend::default();
        clipboard.copy("from before");
        let exchange = Exchange::new(&mut clipboard);
        let mut computer = Self {
            clipboard,
            exchange,
            sent: VecDeque::new(),
            begun: 0,
            said: Vec::new(),
        };
        computer.act(|exchange, _, mut tell| exchange.next(1, &mut tell));
        // The first message only says that anything may be on this clipboard.
        assert!(computer.sent.pop_front() == Some(Clip::Changed));
        computer.act(|exchange, _, mut tell| exchange.next(1, &mut tell));
        computer
    }

    fn act(&mut self, act: impl FnOnce(&mut Exchange, &mut Pretend, &mut dyn FnMut(Say))) {
        let Self {
            clipboard,
            exchange,
            sent,
            begun,
            said,
        } = self;
        act(exchange, clipboard, &mut |say| match say {
            Say::Send { clip, .. } => {
                *begun += u32::from(matches!(clip, Clip::Begin { .. } | Clip::TooLarge(_)));
                sent.push_back(clip);
            }
            Say::Taken => {}
            Say::TooLargeHere(_) => said.push("too large here"),
            Say::TooLargeThere(_) => said.push("too large there"),
            Say::Problem(why) => said.push(why),
        });
        assert!(self.sent.len() <= 1, "it did not wait for permission");
    }

    fn look(&mut self) {
        self.act(|exchange, clipboard, mut tell| exchange.look(clipboard, &mut tell));
    }

    /// Takes one message of the other one, which may then send the next.
    fn hear(&mut self, other: &mut Self) -> bool {
        let Some(clip) = other.sent.pop_front() else {
            return false;
        };
        self.act(|exchange, _, mut tell| exchange.heard(clip, &mut tell));
        other.act(|exchange, _, mut tell| exchange.next(1, &mut tell));
        true
    }
}

fn begin(length: u32) -> Clip {
    let kind = Kind::Text;
    Clip::Begin { kind, length }
}

/// Until nothing happens for a while.
fn settle(a: &mut Computer, b: &mut Computer) {
    for _ in 0..10 {
        a.look();
        b.look();
        while a.hear(b) | b.hear(a) {}
    }
}

#[test]
fn text_goes_both_ways_once() {
    let (mut a, mut b) = (Computer::new(), Computer::new());
    settle(&mut a, &mut b);
    assert_eq!((a.begun, b.begun), (0, 0), "connecting sent something");
    let long = "ä𝄞\r\n".repeat(MAX_TEXT_LEN / 9);
    for (round, text) in ["x", &long, "lone\nline\r\nends"].into_iter().enumerate() {
        a.clipboard.copy(text);
        settle(&mut a, &mut b);
        assert!(b.clipboard.text() == text);
        let back = format!("{text}!");
        b.clipboard.copy(&back);
        settle(&mut a, &mut b);
        assert!(a.clipboard.text() == back);
        let round = round as u32 + 1;
        assert_eq!((a.begun, b.begun), (round, round));
    }
}

#[test]
fn copies_at_the_same_moment_and_copies_of_the_same_do_not_loop() {
    let (mut a, mut b) = (Computer::new(), Computer::new());
    a.clipboard.copy("from a");
    b.clipboard.copy("from b");
    settle(&mut a, &mut b);
    assert_eq!((a.begun, b.begun), (1, 1));
    for _ in 0..2 {
        a.clipboard.copy("same");
        b.clipboard.copy("same");
        settle(&mut a, &mut b);
    }
    // The second time, each knows that the other one has it.
    assert_eq!((a.begun, b.begun), (2, 2));
    // Not here, because the other clipboard may have changed in the meantime.
    for _ in 0..2 {
        a.clipboard.copy("again");
        settle(&mut a, &mut b);
    }
    assert_eq!((a.begun, b.begun), (4, 2));
}

/// Programs on both sides that put everything back without the mark, with other line ends.
#[test]
fn programs_that_copy_everything_again_do_not_make_a_loop() {
    let (mut a, mut b) = (Computer::new(), Computer::new());
    // A half character, and something after the end.
    let mut units: Vec<u16> = "one\ntwo".encode_utf16().collect();
    units.extend([0xD800, 0, 0x41]);
    a.clipboard.copy_units(units);
    for _ in 0..10 {
        settle(&mut a, &mut b);
        for side in [&mut a, &mut b] {
            let text = side.clipboard.text().replace("\r\n", "\n");
            side.clipboard.copy_units(Vec::new());
            side.look();
            side.clipboard.copy(&text.replace('\n', "\r\n"));
        }
    }
    assert_eq!(b.begun, 0);
    assert_eq!(b.clipboard.text(), "one\r\ntwo\u{FFFD}");
}

#[test]
fn private_things_are_not_sent_or_mentioned() {
    let (mut a, mut b) = (Computer::new(), Computer::new());
    a.clipboard.copy("secret");
    a.clipboard.private = true;
    settle(&mut a, &mut b);
    assert_eq!((a.begun, b.clipboard.written), (0, 0));
    assert!(a.said.is_empty() && b.said.is_empty());
}

#[test]
fn too_large_is_said_on_both_sides() {
    let (mut a, mut b) = (Computer::new(), Computer::new());
    a.clipboard.copy(&"x".repeat(MAX_TEXT_LEN));
    settle(&mut a, &mut b);
    assert_eq!(b.clipboard.text().len(), MAX_TEXT_LEN);
    // Too many units, and too many bytes only as UTF-8.
    for text in ["x".repeat(MAX_TEXT_LEN + 1), "ä".repeat(MAX_TEXT_LEN)] {
        a.clipboard.copy(&text);
        settle(&mut a, &mut b);
        assert_eq!(a.said.pop(), Some("too large here"));
        assert_eq!(b.said.pop(), Some("too large there"));
    }
    assert_eq!(b.clipboard.written, 1);
}

#[test]
fn a_newer_copy_replaces_an_unfinished_one() {
    let (mut a, mut b) = (Computer::new(), Computer::new());
    let long = "long".repeat(MAX_PIECE_LEN);
    a.clipboard.copy(&long);
    a.look();
    b.hear(&mut a);
    b.hear(&mut a);
    // The same again is no reason to start again.
    a.clipboard.copy(&long);
    a.look();
    assert_eq!(a.begun, 1);
    a.clipboard.copy("new");
    settle(&mut a, &mut b);
    assert_eq!(
        (b.clipboard.text().as_str(), b.clipboard.written),
        ("new", 1)
    );

    // What is copied here is newer than what still arrives.
    a.clipboard.copy(&long);
    a.look();
    b.hear(&mut a);
    b.clipboard.copy("newest");
    settle(&mut a, &mut b);
    assert_eq!(a.clipboard.text(), "newest");
    assert_eq!(b.clipboard.text(), "newest");
}

#[test]
fn a_busy_clipboard_is_tried_again_but_not_for_ever() {
    let (mut a, mut b) = (Computer::new(), Computer::new());
    for wait in [TRIES / 2, TRIES * 2] {
        (a.clipboard.busy, b.clipboard.busy) = (true, false);
        a.clipboard.copy("text");
        (0..wait).for_each(|_| a.look());
        a.clipboard.busy = false;
        a.look();
        b.hear(&mut a);
        b.clipboard.busy = true;
        while b.hear(&mut a) {}
        (0..wait).for_each(|_| b.look());
        b.clipboard.busy = false;
        b.look();
    }
    assert_eq!((a.said.len(), a.begun), (1, 1));
    assert_eq!((b.said.len(), b.clipboard.written), (0, 1));
}

#[test]
fn what_the_other_side_may_do_wrong() {
    let mut a = Computer::new();
    for clips in [
        vec![Clip::Piece(b"no beginning".to_vec())],
        vec![begin(3), Clip::Piece(b"too long".to_vec())],
        vec![begin(2), Clip::Piece(vec![0xC3, 0x28])],
        vec![begin(2), Clip::Piece(vec![0, b'x'])],
        vec![begin(9), begin(2), Clip::Piece(b"x".to_vec())],
    ] {
        for clip in clips {
            a.act(|exchange, _, mut tell| exchange.heard(clip, &mut tell));
        }
        a.look();
        a.look();
        assert_eq!(a.clipboard.text(), "from before");
    }
    // Many at once change the clipboard only once.
    for text in ["1", "2", "3"] {
        for clip in [begin(1), Clip::Piece(text.into())] {
            a.act(|exchange, _, mut tell| exchange.heard(clip, &mut tell));
        }
    }
    a.look();
    a.look();
    assert_eq!((a.clipboard.text().as_str(), a.clipboard.written), ("3", 1));
}

/// Both have `text`, and nothing more is on its way or starts.
fn assert_both_have(a: &mut Computer, b: &mut Computer, text: &str) {
    settle(a, b);
    let written = (a.clipboard.written, b.clipboard.written);
    let begun = (a.begun, b.begun);
    settle(a, b);
    assert_eq!((a.clipboard.written, b.clipboard.written), written);
    assert_eq!((a.begun, b.begun), begun);
    let (on_a, on_b) = (a.clipboard.text(), b.clipboard.text());
    let lengths = (on_a.len(), on_b.len(), text.len());
    assert!(on_a == text && on_b == text, "{lengths:?}");
}

#[test]
fn a_text_goes_back_after_something_that_is_not_sent_took_its_place() {
    let long = "long".repeat(MAX_PIECE_LEN);
    for (text, busy) in [("A", false), ("A", true), (long.as_str(), false)] {
        let (mut x, mut y) = (Computer::new(), Computer::new());
        y.clipboard.copy(text);
        // It is still being sent when the next thing is copied.
        y.look();
        y.clipboard.copy("a password");
        y.clipboard.private = !busy;
        y.clipboard.busy = busy;
        (0..TRIES).for_each(|_| y.look());
        y.clipboard.busy = false;
        settle(&mut x, &mut y);
        assert!(x.clipboard.text() == text);
        assert_eq!((x.clipboard.written, y.clipboard.written), (1, 0));
        assert_eq!(y.said.len(), usize::from(busy));
        assert!(x.said.is_empty());

        x.clipboard.copy(text);
        assert_both_have(&mut x, &mut y, text);
    }
}

#[test]
fn being_told_of_a_change_stops_nothing_that_arrives() {
    let mut a = Computer::new();
    for clip in [
        begin(2),
        Clip::Changed,
        Clip::Piece(b"ok".to_vec()),
        Clip::Changed,
    ] {
        a.act(|exchange, _, mut tell| exchange.heard(clip, &mut tell));
    }
    a.look();
    assert_eq!(a.clipboard.text(), "ok");
    assert_eq!((a.begun, a.sent.len()), (0, 0));
}

#[test]
fn a_long_text_copied_again_starts_again_if_the_other_side_gave_it_up() {
    let long = "c".repeat(MAX_PIECE_LEN * 4);
    // What is copied on the other side, and how much of what it says arrives before the text is
    // copied again.
    for (private, heard) in [(false, 2), (false, 1), (true, 1)] {
        let (mut x, mut y) = (Computer::new(), Computer::new());
        x.clipboard.copy(&long);
        x.look();
        y.hear(&mut x);
        y.hear(&mut x);
        y.clipboard.copy("D");
        y.clipboard.private = private;
        y.look();
        for _ in 0..heard {
            assert!(x.hear(&mut y));
        }
        x.look();
        x.clipboard.copy(&long);
        assert_both_have(&mut x, &mut y, &long);
    }
}

#[test]
fn after_many_copies_on_both_sides_both_have_the_same() {
    let long = ["e".repeat(MAX_PIECE_LEN * 5), "f".repeat(MAX_PIECE_LEN * 3)];
    let texts = ["one", "two", &long[0], &long[1]];
    for seed in 1..200_u64 {
        let mut state = seed;
        let mut random = |below: u64| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            (state >> 33) % below
        };
        let (mut a, mut b) = (Computer::new(), Computer::new());
        for step in 0..30 {
            let (one, other) = match random(2) {
                0 => (&mut a, &mut b),
                _ => (&mut b, &mut a),
            };
            one.clipboard.copy(texts[random(4) as usize]);
            // Not the last one, which would rightly stay where it is.
            one.clipboard.private = step < 29 && random(5) == 0;
            one.look();
            // At least what was on its way and the new beginning, so that two never cross.
            for _ in 0..2 + random(6) {
                other.hear(one);
                one.hear(other);
                if random(2) == 0 {
                    other.look();
                }
            }
        }
        // Which one it is depends on what was still on its way.
        settle(&mut a, &mut b);
        let same = a.clipboard.text();
        assert_both_have(&mut a, &mut b, &same);
        // With nothing on the way, the next copy wins.
        let last = texts[random(4) as usize];
        a.clipboard.copy(last);
        assert_both_have(&mut a, &mut b, last);
    }
}

/// The thread, from one connection to the next.
#[test]
fn nothing_is_left_for_the_next_connection() {
    let (order, orders) = mpsc::channel();
    let (tell, said) = mpsc::channel();
    let thread = thread::spawn(move || {
        let mut clipboard = Pretend::default();
        run(
            &orders,
            &mut clipboard,
            |say| tell.send(say).unwrap(),
            |_| (),
        );
        clipboard
    });
    let part = [begin(2), Clip::Piece(b"o".to_vec())];
    for clip in part {
        order.send(Order::Heard(clip.clone())).unwrap();
        order.send(Order::Begin).unwrap();
        order.send(Order::Heard(clip)).unwrap();
        assert!(matches!(said.recv().unwrap(), Say::Taken));
        order.send(Order::End).unwrap();
    }
    drop(order);
    assert_eq!(thread.join().unwrap().number, 0);
    assert!(said.recv().is_err());
}
