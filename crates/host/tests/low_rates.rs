//! What a page of text looks like on a slow network, with the real decisions and real encoders.
//! Made-up pictures and a pretend clock, by hand:
//! `cargo test --release -p wr-connect-host --test low_rates -- --ignored --nocapture`
#![cfg(windows)]

#[allow(dead_code)]
mod common;
#[path = "common/decoder.rs"]
mod decoder;
#[path = "common/page.rs"]
mod page;

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use common::Nv12;
use decoder::Decoder;
use page::{Page, page};
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use wr_connect_host::link::messages::{AgentToMain, MainToAgent};
use wr_connect_host::roles::agent::quality::Smaller;
use wr_connect_host::roles::agent::video::{Change, Screen, Video};
use wr_connect_host::video::capture::Image;
use wr_connect_host::video::convert::{Converter, MAX_SIZE, output_size};
use wr_connect_host::video::encode::{Encoded, Encoder, MediaFoundation};
use wr_connect_update::Outcome;

const SIZE: (u32, u32) = (1920, 1080);
const STEPS_A_SECOND: u32 = 60;
/// Pixels each step, as fast as a wheel that is turned quickly.
const SCROLL: u32 = 15;
/// In seconds: the page is still but for a caret, scrolls, is still again, and gives way to another
/// page.
const SCROLLS: u32 = 3;
const STOPS: u32 = 8;
const CHANGES: u32 = 20;
const ENDS: u32 = 32;
/// In dB. Text can be read from about 18 on, with effort, and looks perfect from about 40 on.
const SHARP: f64 = 38.0;

/// Which page, how far it is scrolled, and whether the caret shows.
type Shows = (usize, u32, bool);

struct Made {
    device: ID3D11Device,
    pages: Rc<[Page; 2]>,
    shows: Rc<Cell<Shows>>,
    /// The size of the newest picture.
    size: Rc<Cell<(u32, u32)>>,
    seen: Option<Shows>,
    image: Option<Image>,
    converter: Converter,
    encoder: MediaFoundation,
    frames: u64,
}

impl Screen for Made {
    fn next(&mut self, _: Duration) -> Change {
        let shows = Some(self.shows.get());
        let before = std::mem::replace(&mut self.seen, shows);
        let picture = before != shows;
        let page = |shows: Option<Shows>| shows.map(|(number, scrolled, _)| (number, scrolled));
        let is_caret = page(before) == page(shows);
        if picture {
            self.image = None;
        }
        Change {
            picture,
            area: if is_caret { 16 } else { SIZE.0 * SIZE.1 },
            ..Change::default()
        }
    }

    fn size(&self) -> Option<(u32, u32)> {
        Some(SIZE)
    }

    fn encode(&mut self, key: bool, _: bool, smaller: Option<Smaller>) -> Outcome<Encoded> {
        let (number, scrolled, caret) = self.shows.get();
        let image = self.image.get_or_insert_with(|| {
            let page = &self.pages[number];
            common::desktop(
                &self.device,
                SIZE,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                |x, y| match caret && x == 700 && (500..516).contains(&y) {
                    true => [0; 4],
                    false => page.pixel(x, y + scrolled),
                },
            )
        });
        let limit = smaller.map_or(MAX_SIZE, |smaller| smaller.limit);
        self.size.set(output_size(SIZE, limit));
        self.encoder
            .set_coarse(smaller.is_some_and(|smaller| smaller.coarse));
        if key {
            self.encoder.request_keyframe();
        }
        let picture = self.converter.convert(image, limit)?;
        self.frames += 1;
        self.encoder.submit(&picture, self.frames)?;
        let frame = self.encoder.receive(Duration::from_millis(500))?;
        frame.ok_or("No frame at once.".into())
    }

    fn set_bitrate(&mut self, kbps: u32) {
        self.encoder.set_bitrate(kbps * 1_000);
    }

    fn stays_blurred(&self) -> bool {
        self.encoder.is_software()
    }

    fn encoder(&self) -> String {
        self.encoder.describe()
    }

    fn problem(&self) -> Option<String> {
        None
    }

    fn is_refused(&self) -> bool {
        false
    }

    fn stop(&mut self) {
        self.encoder.stop();
    }
}

/// How close a picture is to the page once it is stretched to the page's size, in dB.
fn sharpness(picture: &Nv12, page: &Page, scrolled: u32) -> f64 {
    let (width, height) = picture.size;
    let scale = f64::from(width) / f64::from(SIZE.0);
    let at = |x: u32, y: u32| f64::from(picture.luma(x.min(width - 1), y.min(height - 1)));
    let mut off = 0.0;
    let mut count = 0.0;
    for y in (0..SIZE.1).step_by(3) {
        for x in (0..SIZE.0).step_by(3) {
            let place = |at: u32| ((f64::from(at) + 0.5) * scale - 0.5).max(0.0);
            let (px, py) = (place(x), place(y));
            let (left, top) = (px as u32, py as u32);
            let between = |a: f64, b: f64, part: f64| a + (b - a) * part;
            let row = |y| between(at(left, y), at(left + 1, y), px.fract());
            let shown = between(row(top), row(top + 1), py.fract());
            off += (shown - page.luma(x, y + scrolled)).powi(2);
            count += 1.0;
        }
    }
    10.0 * (219.0_f64.powi(2) / (off / count).max(0.01)).log10()
}

#[derive(Default)]
struct Seen {
    pictures: u32,
    keyframes: u32,
    /// After that. Two pictures need one of the full size, and a new page one that is smaller.
    later_keyframes: u32,
    /// In dB, of every fifth picture while the page scrolls.
    scrolling: Vec<f64>,
    lines: u32,
    /// In ms: from the end of scrolling until it is sharp, and from the new page until something
    /// of it is there and until it is sharp.
    sharp: Option<u32>,
    new_page: Option<(u32, f64)>,
    new_sharp: Option<u32>,
}

/// The network carries this much, and takes the next frame when it has sent the one before.
fn watch(hardware: bool, kbps: u32, pages: &Rc<[Page; 2]>) -> Seen {
    let start = Instant::now();
    let (shows, size) = (Rc::new(Cell::new((0, 0, false))), Rc::new(Cell::new(SIZE)));
    let screen = Made {
        device: common::real_device(),
        pages: pages.clone(),
        shows: shows.clone(),
        size: size.clone(),
        seen: None,
        image: None,
        converter: Converter::new(),
        encoder: match hardware {
            true => MediaFoundation::new(),
            false => MediaFoundation::software(),
        },
        frames: 0,
    };
    let mut video = Video::new(screen, start);
    let mut decoder = Decoder::new(SIZE);
    let bitrate_kbps = kbps * 9 / 10;
    video.handle(MainToAgent::Begin { bitrate_kbps }, start);
    let mut seen = Seen::default();
    let mut free_at = 0.0;
    for step in 0..ENDS * STEPS_A_SECOND {
        let second = step / STEPS_A_SECOND;
        let scrolled = (step.clamp(SCROLLS * 60, STOPS * 60) - SCROLLS * 60) * SCROLL;
        shows.set(match second {
            ..CHANGES => (
                0,
                scrolled,
                step / 30 % 2 == 0 && !(SCROLLS..STOPS).contains(&second),
            ),
            _ => (1, 0, step / 30 % 2 == 0),
        });
        let ms = step * 1000 / STEPS_A_SECOND;
        let now = start + Duration::from_millis(ms.into());
        if free_at <= f64::from(ms) {
            video.handle(MainToAgent::SendNext { id: step }, now);
        }
        let mut frame = None;
        video.turn(now, &mut |message| {
            if let AgentToMain::Frame(new) = message {
                frame = Some(new);
            }
        });
        let Some(frame) = frame else { continue };
        free_at = f64::from(ms) + frame.data.len() as f64 * 8.0 / f64::from(kbps);
        let arrives = free_at as u32;
        if frame.keyframe {
            decoder = Decoder::new(size.get());
        }
        let picture = decoder.decode(&Encoded {
            data: frame.data,
            keyframe: frame.keyframe,
            captured_us: frame.captured_us,
            encode_time: Duration::ZERO,
        });
        let picture = picture.last().expect("a picture for each frame");
        if second >= STOPS {
            seen.later_keyframes += u32::from(frame.keyframe);
        }
        let (number, scrolled, _) = shows.get();
        let sharpness = || sharpness(picture, &pages[number], scrolled);
        match second {
            ..SCROLLS => {}
            SCROLLS..STOPS => {
                seen.pictures += 1;
                seen.keyframes += u32::from(frame.keyframe);
                seen.lines = picture.size.1;
                if seen.pictures.is_multiple_of(5) {
                    seen.scrolling.push(sharpness());
                }
            }
            STOPS..CHANGES if seen.sharp.is_none() => {
                seen.sharp = (sharpness() >= SHARP).then(|| arrives - STOPS * 1000);
            }
            CHANGES.. if seen.new_sharp.is_none() => {
                let found = sharpness();
                let time = arrives - CHANGES * 1000;
                seen.new_page.get_or_insert((time, found));
                seen.new_sharp = (found >= SHARP).then_some(time);
            }
            _ => {}
        }
    }
    seen
}

#[test]
#[ignore = "a measurement of a few minutes; needs a graphics card with a hardware encoder"]
fn a_page_of_text_on_a_slow_network() {
    let pages = Rc::new([page(1920, 1080 + 60 * 5 * SCROLL, 1), page(1920, 1080, 2)]);
    for hardware in [true, false] {
        println!("hardware {hardware}");
        for kbps in [350, 500, 1_000, 2_000, 4_000, 8_000, 16_000] {
            let seen = watch(hardware, kbps, &pages);
            let rate = f64::from(seen.pictures) / f64::from(STOPS - SCROLLS);
            let mean = seen.scrolling.iter().sum::<f64>() / seen.scrolling.len() as f64;
            println!(
                "  {kbps:5} kbps: scrolling {rate:4.1} pictures a second of {} lines, {mean:.1} dB, \
                 {} keyframes; sharp after {:?} ms; new page after {:?}, sharp after {:?} ms; {} \
                 keyframes in all",
                seen.lines,
                seen.keyframes,
                seen.sharp,
                seen.new_page,
                seen.new_sharp,
                seen.later_keyframes
            );
            assert!(rate >= 5.0 && mean > 15.0);
            assert!(seen.later_keyframes <= if hardware { 3 } else { 6 });
            assert!(seen.sharp.is_some() && seen.new_sharp.is_some());
        }
    }
}
