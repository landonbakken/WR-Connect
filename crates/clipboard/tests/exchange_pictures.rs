//! Two pretend computers that copy pictures and text. No real clipboard is used here.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use png::ColorType;
use wr_connect_clipboard::picture::{Picture, Raw};
use wr_connect_clipboard::*;
use wr_connect_protocol::clipboard::{Clip, Kind, MAX_PIECE_LEN};

/// What a program puts on the clipboard.
#[derive(Clone, PartialEq)]
enum Item {
    Text(String),
    Png(Vec<u8>),
    Dib(Vec<u8>),
    Private,
}
use Item::*;

/// What people see: the text, or the hash of the pixels on white. A picture that a program put back
/// without its transparency counts as the same.
#[derive(Clone, PartialEq)]
enum Seen {
    Text(String),
    Picture([u8; 32]),
    Private,
}

impl Item {
    fn found(&self) -> Found {
        match self {
            Text(text) => Found::Text(text.clone()),
            Png(bytes) => Raw::from_png(bytes),
            Dib(bytes) => Raw::from_dib(bytes),
            Private => Found::Nothing,
        }
    }

    fn seen(&self) -> Seen {
        match self.other_format().found() {
            Found::Text(text) => Seen::Text(text),
            Found::Picture(raw) => Seen::Picture(raw.read().unwrap().1),
            _ => Seen::Private,
        }
    }

    /// The same in the format that the other programs like, if it is a picture.
    fn other_format(&self) -> Self {
        match self {
            Png(bytes) => Dib(Picture::open(bytes.clone()).unwrap().dib),
            other => other.clone(),
        }
    }
}

fn text(text: &str) -> Item {
    Text(text.into())
}

/// Noise, which PNG cannot make smaller, with this many pixels in each of 30 rows.
fn png(width: u32, seed: u32, color: ColorType) -> Item {
    let mut state = seed;
    let mut bytes = Vec::new();
    for _ in 0..width as usize * 30 * color.samples() {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        bytes.push((state >> 24) as u8);
    }
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, width, 30);
    encoder.set_color(color);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&bytes).unwrap();
    writer.finish().unwrap();
    Png(png)
}

/// More than five pieces.
fn large(seed: u32) -> Item {
    png(250, seed, ColorType::Rgb)
}

struct Pretend {
    item: Item,
    marked: bool,
    number: u32,
    written: u32,
}

impl Pretend {
    fn new() -> Self {
        Self {
            item: text("from before"),
            marked: false,
            number: 1,
            written: 0,
        }
    }

    fn copy(&mut self, item: &Item) {
        self.item = item.clone();
        self.marked = false;
        self.number += 1;
    }
}

impl Clipboard for Pretend {
    fn number(&mut self) -> u32 {
        self.number
    }

    fn read(&mut self) -> Result<(Found, u32), Busy> {
        let found = match self.marked {
            true => Found::Ours,
            false => self.item.found(),
        };
        Ok((found, self.number))
    }

    fn write(&mut self, content: &Content, seen: u32) -> Result<u32, Busy> {
        if self.number != seen {
            return Err(Busy);
        }
        self.copy(&match content {
            Content::Text(text) => Text(text.clone()),
            Content::Picture(picture) => Png(picture.png.clone()),
        });
        self.marked = true;
        self.written += 1;
        Ok(self.number)
    }
}

struct Computer {
    clipboard: Pretend,
    exchange: Exchange,
    sent: VecDeque<Clip>,
    /// How many beginnings it ever sent.
    begun: u32,
    said: Vec<&'static str>,
}

impl Computer {
    fn new() -> Self {
        let mut clipboard = Pretend::new();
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
        act(
            &mut self.exchange,
            &mut self.clipboard,
            &mut |say| match say {
                Say::Send { clip, .. } => {
                    self.begun += u32::from(matches!(clip, Clip::Begin { .. }));
                    self.sent.push_back(clip);
                }
                Say::Taken => {}
                Say::TooLargeHere(Kind::Image) => self.said.push("picture too large here"),
                Say::TooLargeThere(Kind::Image) => self.said.push("picture too large there"),
                Say::TooLargeHere(_) | Say::TooLargeThere(_) => self.said.push("text"),
                Say::Problem(why) => self.said.push(why),
            },
        );
    }

    fn look(&mut self) {
        self.act(|exchange, clipboard, mut tell| exchange.look(clipboard, &mut tell));
    }

    /// Does one job.
    fn work(&mut self) -> bool {
        let Some(job) = self.exchange.job() else {
            return false;
        };
        let done = job.run();
        self.act(|exchange, _, mut tell| exchange.done(done, &mut tell));
        true
    }

    fn copy(&mut self, item: &Item) {
        self.clipboard.copy(item);
        self.look();
    }

    fn hear(&mut self, other: &mut Self) -> bool {
        let Some(clip) = other.sent.pop_front() else {
            return false;
        };
        self.act(|exchange, _, mut tell| exchange.heard(clip, &mut tell));
        other.act(|exchange, _, mut tell| exchange.next(1, &mut tell));
        true
    }
}

fn settle(a: &mut Computer, b: &mut Computer) {
    for _ in 0..6 {
        a.look();
        b.look();
        // What begins arrives before the other side begins too, or each would get what the other had.
        while a.hear(b) | b.hear(a) || a.work() || b.work() {}
    }
}

fn assert_both_have(a: &mut Computer, b: &mut Computer, item: &Item) {
    settle(a, b);
    let counts =
        |a: &Computer, b: &Computer| [a, b].map(|side| (side.begun, side.clipboard.written));
    let before = counts(a, b);
    settle(a, b);
    assert_eq!(counts(a, b), before, "it does not end");
    let seen = item.seen();
    assert!(a.clipboard.item.seen() == seen, "something else on a");
    assert!(b.clipboard.item.seen() == seen, "something else on b");
}

#[test]
fn pictures_go_both_ways_once() {
    let (mut a, mut b) = (Computer::new(), Computer::new());
    for (round, picture) in [large(1), large(2).other_format()].iter().enumerate() {
        let round = round as u32 + 1;
        a.copy(picture);
        assert_both_have(&mut a, &mut b, picture);
        let back = large(round + 2);
        b.copy(&back);
        assert_both_have(&mut a, &mut b, &back);
        assert_eq!((a.begun, b.begun), (round, round));
    }
    assert!(a.said.is_empty() && b.said.is_empty());
}

/// On both sides a program puts every picture back in another format, without our mark.
#[test]
fn programs_that_copy_everything_again_do_not_make_a_loop() {
    // The other format has no transparency, so it is not even the same picture.
    for (color, begun) in [(ColorType::Rgb, 1), (ColorType::Rgba, 2)] {
        let (mut a, mut b) = (Computer::new(), Computer::new());
        a.copy(&png(250, 1, color));
        for _ in 0..5 {
            settle(&mut a, &mut b);
            for side in [&mut a, &mut b] {
                let again = side.clipboard.item.other_format();
                side.copy(&again);
            }
        }
        settle(&mut a, &mut b);
        assert_eq!((a.begun, b.begun), (begun, 0));
    }
}

#[test]
fn a_picture_is_only_sent_again_if_the_other_side_has_changed() {
    let picture = large(1);
    let (mut a, mut b) = (Computer::new(), Computer::new());
    // While it is read, while it is sent, and afterwards.
    a.copy(&picture);
    a.copy(&picture.other_format());
    a.work();
    for _ in 0..3 {
        b.hear(&mut a);
    }
    a.copy(&picture);
    settle(&mut a, &mut b);
    for item in [&picture.other_format(), &Private, &picture] {
        a.copy(item);
        settle(&mut a, &mut b);
    }
    assert_eq!((a.begun, b.clipboard.written), (1, 1));
    // Everything that can take its place there.
    let mut begun = 1;
    for other in [text("b"), Private, large(2)] {
        b.copy(&other);
        settle(&mut a, &mut b);
        a.copy(&picture);
        assert_both_have(&mut a, &mut b, &picture);
        begun += 1;
        assert_eq!(a.begun, begun);
    }
    a.copy(&text("a"));
    settle(&mut a, &mut b);
    a.copy(&picture);
    assert_both_have(&mut a, &mut b, &picture);
    // The helper of the host is started again, maybe for another user.
    b.exchange = Exchange::new(&mut b.clipboard);
    b.act(|exchange, _, mut tell| exchange.next(1, &mut tell));
    settle(&mut a, &mut b);
    b.clipboard.item = text("of another user");
    a.copy(&picture);
    assert_both_have(&mut a, &mut b, &picture);
    // It arrives, but cannot be written there.
    a.copy(&large(3));
    a.work();
    while b.hear(&mut a) {}
    b.work();
    b.clipboard.number = 0;
    (0..TRIES).for_each(|_| b.look());
    b.clipboard.number = 100;
    b.clipboard.marked = true;
    assert_eq!(b.said.len(), 1);
    settle(&mut a, &mut b);
    a.copy(&large(3));
    assert_both_have(&mut a, &mut b, &large(3));
}

#[test]
fn text_replaces_a_picture_at_once() {
    let huge = png(4000, 1, ColorType::Rgb);
    for read in [false, true] {
        let (mut a, mut b) = (Computer::new(), Computer::new());
        a.copy(&huge);
        let job = a.exchange.job().unwrap();
        if read {
            let done = job.run();
            a.act(|exchange, _, mut tell| exchange.done(done, &mut tell));
            for _ in 0..10 {
                assert!(b.hear(&mut a));
            }
            a.copy(&text("new"));
        } else {
            a.copy(&text("new"));
            // It is too late now.
            let done = job.run();
            a.act(|exchange, _, mut tell| exchange.done(done, &mut tell));
        }
        // The piece that was on its way, the beginning and the text.
        let mut messages = 0;
        while b.hear(&mut a) {
            messages += 1;
        }
        assert!(messages <= 3, "{messages}");
        b.look();
        assert!(b.clipboard.item == text("new"));
        assert_both_have(&mut a, &mut b, &text("new"));
        assert_eq!(b.clipboard.written, 1);
    }
}

#[test]
fn the_other_side_stops_sending_when_something_newer_is_copied_here() {
    let (mut a, mut b) = (Computer::new(), Computer::new());
    a.copy(&png(4000, 1, ColorType::Rgb));
    a.work();
    for _ in 0..5 {
        b.hear(&mut a);
    }
    b.copy(&text("newer"));
    a.hear(&mut b);
    let mut wasted = 0;
    while b.hear(&mut a) {
        wasted += 1;
    }
    assert!(wasted <= 1, "{wasted}");
    assert_both_have(&mut a, &mut b, &text("newer"));
}

#[test]
fn what_is_too_large_or_no_picture() {
    let (mut a, mut b) = (Computer::new(), Computer::new());
    let mut huge = vec![0; 40];
    for (at, value) in [(0, 40), (4, 1 << 14), (8, 1 << 13), (12, 1 | 32 << 16)] {
        huge[at..at + 4].copy_from_slice(&u32::to_le_bytes(value));
    }
    a.copy(&Dib(huge));
    settle(&mut a, &mut b);
    assert_eq!(a.said, ["picture too large here"]);
    assert_eq!(b.said, ["picture too large there"]);
    // Some of it is wrong, which shows only later.
    let Png(mut broken) = large(1) else {
        unreachable!();
    };
    broken[41] ^= 0xFF;
    a.copy(&Png(broken.clone()));
    settle(&mut a, &mut b);
    assert_eq!((a.begun, b.clipboard.written, a.said.len()), (0, 0, 1));
    let (kind, length) = (Kind::Image, broken.len() as u32);
    let pieces = broken.chunks(MAX_PIECE_LEN).map(|p| Clip::Piece(p.into()));
    for clip in std::iter::once(Clip::Begin { kind, length }).chain(pieces) {
        b.act(|exchange, _, mut tell| exchange.heard(clip, &mut tell));
    }
    settle(&mut a, &mut b);
    assert_eq!((b.clipboard.written, b.said.len()), (0, 2));
}

#[test]
fn after_many_copies_of_pictures_and_text_both_have_the_same() {
    let items = [
        text("one"),
        text(&"e".repeat(MAX_PIECE_LEN * 5)),
        large(1),
        large(2),
        large(2).other_format(),
        png(100, 3, ColorType::Rgba),
    ];
    for seed in 1..150_u64 {
        let mut state = seed;
        let mut random = |below: u64| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            (state >> 33) % below
        };
        let (mut a, mut b) = (Computer::new(), Computer::new());
        for step in 0..30 {
            let (mut one, mut other) = match random(2) {
                0 => (&mut a, &mut b),
                _ => (&mut b, &mut a),
            };
            let item = match random(8) {
                // Not the last one, which would rightly stay where it is.
                0 if step < 29 => Private,
                // Some program puts back what is there.
                1 if step < 29 => one.clipboard.item.other_format(),
                at => items[at as usize % 6].clone(),
            };
            one.copy(&item);
            // What was on its way and the new beginning always arrive, so that two never cross.
            other.hear(one);
            other.hear(one);
            for _ in 0..random(12) {
                std::mem::swap(&mut one, &mut other);
                for _ in 0..random(4) {
                    one.hear(other);
                }
                if random(3) == 0 {
                    one.hear(other);
                    one.work();
                    other.hear(one);
                    other.hear(one);
                }
                if random(2) == 0 {
                    one.look();
                }
            }
        }
        settle(&mut a, &mut b);
        let same = a.clipboard.item.clone();
        assert_both_have(&mut a, &mut b, &same);
        let last = &items[random(6) as usize];
        a.copy(last);
        assert_both_have(&mut a, &mut b, last);
    }
}

#[derive(Clone)]
struct Shared(Arc<Mutex<Pretend>>);

impl Clipboard for Shared {
    fn number(&mut self) -> u32 {
        self.0.lock().unwrap().number()
    }

    fn read(&mut self) -> Result<(Found, u32), Busy> {
        self.0.lock().unwrap().read()
    }

    fn write(&mut self, content: &Content, seen: u32) -> Result<u32, Busy> {
        self.0.lock().unwrap().write(content, seen)
    }
}

/// The real threads, with a picture that goes from one to the other.
#[test]
fn the_threads_share_a_picture() {
    let clipboards = [(); 2].map(|()| Shared(Arc::new(Mutex::new(Pretend::new()))));
    let (tell, said) = mpsc::channel();
    let sides = [0, 1].map(|side| {
        let (order, orders) = mpsc::channel();
        order.send(Order::Begin).unwrap();
        order.send(Order::Next(0)).unwrap();
        let (tell, mut clipboard) = (tell.clone(), clipboards[side].clone());
        let tell = move |say| tell.send((side, say)).unwrap();
        (
            order,
            thread::spawn(move || run(&orders, &mut clipboard, tell, |_| {})),
        )
    });
    // Both have looked by then.
    thread::sleep(Duration::from_millis(300));
    let picture = large(1);
    clipboards[0].0.lock().unwrap().copy(&picture);
    let end = Instant::now() + Duration::from_secs(20);
    while clipboards[1].0.lock().unwrap().written == 0 {
        assert!(Instant::now() < end, "it did not arrive");
        if let Ok((side, Say::Send { clip, .. })) = said.recv_timeout(Duration::from_millis(20)) {
            sides[1 - side].0.send(Order::Heard(clip)).unwrap();
            sides[side].0.send(Order::Next(0)).unwrap();
        }
    }
    assert!(clipboards[1].0.lock().unwrap().item == picture);
    for (order, thread) in sides {
        drop(order);
        thread.join().unwrap();
    }
}
