//! What small and large changes cost with real encoders, and whether they end up sharp while a
//! caret blinks. Made-up pictures and a pretend clock, by hand:
//! `cargo test --release -p wr-connect-host --test agent_sharpness -- --ignored --nocapture`
#![cfg(windows)]

#[allow(dead_code)]
mod common;
#[path = "common/decoder.rs"]
mod decoder;

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use decoder::Decoder;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use wr_connect_host::link::messages::{AgentToMain, MainToAgent};
use wr_connect_host::roles::agent::quality::{Smaller, encoder_kbps};
use wr_connect_host::roles::agent::video::{Change, Screen, Video, large_frame};
use wr_connect_host::video::capture::Image;
use wr_connect_host::video::convert::{Converter, MAX_SIZE, output_size};
use wr_connect_host::video::encode::{Encoded, Encoder, MediaFoundation};
use wr_connect_update::Outcome;

const SIZE: (u32, u32) = (1920, 1080);
const STEP: Duration = Duration::from_millis(10);
const BLINK_STEPS: u32 = 50;
const SECONDS: u32 = 30;

/// Left, top, width and height.
type Area = (u32, u32, u32, u32);
const CARET: Area = (1580, 480, 2, 16);

/// Each changes this area. A large one is scrolled, so that nothing is where it was.
const CASES: [(&str, Area); 7] = [
    ("only the caret", CARET),
    ("a letter", (1600, 480, 8, 16)),
    ("a clock", (1800, 1056, 64, 16)),
    ("a line", (1600, 480, 240, 16)),
    ("a menu", (1520, 100, 380, 300)),
    ("a window scrolls", (400, 200, 800, 600)),
    ("all of it scrolls", (0, 0, 1920, 1080)),
];

fn is_in((left, top, width, height): Area, x: u32, y: u32) -> bool {
    (left..left + width).contains(&x) && (top..top + height).contains(&y)
}

/// Rows of made-up letters of 8 by 16 pixels.
fn text(x: u32, y: u32) -> u8 {
    let (column, row) = (x % 8, y % 16);
    let letter = (x / 8 + y / 16 * 1_000).wrapping_mul(2_654_435_761);
    if letter >> 29 == 0 || column == 7 || !(3..14).contains(&row) {
        return 235;
    }
    match ((letter ^ (column / 2 * 7 + row / 2 * 31).wrapping_mul(0x9E37_79B1)) >> 13) % 5 {
        0 | 1 => 30,
        2 => 140,
        _ => 235,
    }
}

/// The page, with this area changed. The right side is empty.
fn shade(changed: Option<Area>, caret: bool, x: u32, y: u32) -> u8 {
    if caret && is_in(CARET, x, y) {
        0
    } else if changed.is_some_and(|area| area != CARET && is_in(area, x, y)) {
        text(x, y + 48)
    } else if x < 1_500 {
        text(x, y)
    } else {
        235
    }
}

struct Pictures {
    /// Without and with the caret.
    images: Vec<[Image; 2]>,
    shows: Cell<(usize, usize)>,
    /// Of the newest frame.
    size: Cell<(u32, u32)>,
}

struct Made {
    pictures: Rc<Pictures>,
    seen: Option<(usize, usize)>,
    converter: Converter,
    encoder: MediaFoundation,
    time_us: u64,
}

impl Screen for Made {
    fn next(&mut self, _: Duration) -> Change {
        self.time_us += STEP.as_micros() as u64;
        let shows = Some(self.pictures.shows.get());
        Change {
            picture: std::mem::replace(&mut self.seen, shows) != shows,
            area: SIZE.0 * SIZE.1,
            ..Change::default()
        }
    }

    fn size(&self) -> Option<(u32, u32)> {
        Some(SIZE)
    }

    fn encode(&mut self, keyframe: bool, _: bool, smaller: Option<Smaller>) -> Outcome<Encoded> {
        if keyframe {
            self.encoder.request_keyframe();
        }
        self.encoder
            .set_coarse(smaller.is_some_and(|smaller| smaller.coarse));
        let limit = smaller.map_or(MAX_SIZE, |smaller| smaller.limit);
        self.pictures.size.set(output_size(SIZE, limit));
        let (case, caret) = self.pictures.shows.get();
        let picture = self
            .converter
            .convert(&self.pictures.images[case][caret], limit)?;
        self.encoder.submit(&picture, self.time_us)?;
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

#[test]
#[ignore = "a measurement of a few minutes; needs a graphics card with a hardware encoder"]
fn small_changes_are_cheap_and_everything_ends_up_sharp() {
    let device = common::real_device();
    let image = |changed, caret| {
        common::desktop(&device, SIZE, DXGI_FORMAT_B8G8R8A8_UNORM, |x, y| {
            let shade = shade(changed, caret, x, y);
            [shade, shade, shade, 255]
        })
    };
    let both = |changed| [image(changed, false), image(changed, true)];
    let mut images = vec![both(None)];
    images.extend(CASES.map(|(_, area)| both(Some(area))));
    let pictures = Rc::new(Pictures {
        images,
        shows: Cell::default(),
        size: Cell::new(SIZE),
    });

    for hardware in [true, false] {
        for kbps in [5_000, 15_000, 40_000] {
            println!("hardware {hardware}, {kbps} kbps");
            for (number, (name, area)) in CASES.into_iter().enumerate() {
                pictures.shows.set((0, 0));
                let mut now = Instant::now();
                let made = Made {
                    pictures: pictures.clone(),
                    seen: None,
                    converter: Converter::new(),
                    encoder: if hardware {
                        MediaFoundation::new()
                    } else {
                        MediaFoundation::software()
                    },
                    time_us: 1_000_000,
                };
                let mut video = Video::new(made, now);
                let mut decoder = Decoder::new(SIZE);
                video.handle(MainToAgent::Begin { bitrate_kbps: kbps }, now);
                // Two seconds of a still picture come first.
                let first = 200;
                let (mut change, mut late, mut keyframes) = (None, 0, 0);
                let mut picture = None;
                for step in 0..first + SECONDS * 100 {
                    if step >= first {
                        let caret = (step - first) / BLINK_STEPS % 2;
                        pictures.shows.set((number + 1, 1 - caret as usize));
                    }
                    now += STEP;
                    video.handle(MainToAgent::SendNext { id: step }, now);
                    video.turn(now, &mut |message| {
                        let AgentToMain::Frame(frame) = message else {
                            return;
                        };
                        if step >= first {
                            change.get_or_insert(frame.data.len());
                            // After the extra frames of a large change.
                            late += u32::from(step >= first + 200);
                            keyframes += u32::from(frame.keyframe);
                        }
                        if frame.keyframe {
                            decoder = Decoder::new(pictures.size.get());
                        }
                        let frame = Encoded {
                            data: frame.data,
                            keyframe: frame.keyframe,
                            captured_us: frame.captured_us,
                            encode_time: Duration::ZERO,
                        };
                        picture = decoder.decode(&frame).pop();
                    });
                }
                let picture = picture.unwrap();
                let (left, top, width, height) = area;
                let mut off = 0.0;
                for (x, y) in
                    (top..top + height).flat_map(|y| (left..left + width).map(move |x| (x, y)))
                {
                    let shade = f64::from(shade(Some(area), false, x, y));
                    let expected = 16.0 + 219.0 * shade / 255.0;
                    off += (expected - f64::from(picture.luma(x, y))).powi(2);
                }
                let off = (off / f64::from(width * height)).sqrt();
                let share = change.unwrap() * 100 / large_frame(encoder_kbps(kbps));
                let rate = f64::from(late) / f64::from(SECONDS - 2);
                println!(
                    "  {name}: first frame {share}% of a large one; then {rate:.1} frames per \
                     second, {keyframes} keyframes; off by {off:.1} at the end"
                );
                assert!(share < 100 || width >= 380, "{name}");
                assert!(share >= 100 || width < SIZE.0, "{name}");
                // Now and then an encoder improves so much at once that it looks like a large change.
                assert!(rate <= 12.0 && off < 6.0, "{name}");
            }
        }
    }
}
