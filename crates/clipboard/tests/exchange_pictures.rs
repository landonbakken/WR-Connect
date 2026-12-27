//! Two pretend computers that copy pictures and text. No real clipboard is used here.

use std::collections::VecDeque;

use png::ColorType;
use wr_connect_clipboard::picture::{Picture, Raw};
use wr_connect_clipboard::*;
use wr_connect_protocol::clipboard::{Clip, Kind};

/// What a program puts on the clipboard.
#[derive(Clone, PartialEq)]
enum Item {
    Text(String),
    Png(Vec<u8>),
    Dib(Vec<u8>),
}
use Item::*;

/// What people see: the text, or the hash of the pixels on white. A picture that a program put back
/// without its transparency counts as the same.
#[derive(Clone, PartialEq)]
enum Seen {
    Text(String),
    Picture([u8; 32]),
}

impl Item {
    fn found(&self) -> Found {
        match self {
            Text(text) => Found::Text(text.clone()),
            Png(bytes) => Raw::from_png(bytes),
            Dib(bytes) => Raw::from_dib(bytes),
        }
    }

    fn seen(&self) -> Seen {
        match self.other_format().found() {
            Found::Text(text) => Seen::Text(text),
            Found::Picture(raw) => Seen::Picture(raw.read().unwrap().1),
            _ => panic!("no text or picture"),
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
            Content::Files(_) | Content::Saved(_) | Content::Screenshot(..) => {
                panic!("no files were copied")
            }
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
