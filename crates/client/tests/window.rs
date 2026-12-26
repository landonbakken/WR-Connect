//! The newest-picture slot, and the window drawn in memory with SDL's dummy video driver.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use sdl3::pixels::PixelFormat;
use sdl3::surface::Surface;
use wr_connect_client::picture::Picture;
use wr_connect_client::window::{OwnedPicture, PictureSender, Window, slot};

/// A picture of one colour, with `gap` unused bytes after every row.
struct Flat {
    width: u32,
    height: u32,
    gap: usize,
    planes: [Vec<u8>; 3],
}

impl Flat {
    fn new(width: u32, height: u32, gap: usize, colour: [u8; 3]) -> Self {
        let plane = |value, w: u32, h: u32| {
            let row = [vec![value; w as usize], vec![255; gap]].concat();
            row.repeat(h as usize)
        };
        let (w, h) = (width.div_ceil(2), height.div_ceil(2));
        Self {
            width,
            height,
            gap,
            planes: [
                plane(colour[0], width, height),
                plane(colour[1], w, h),
                plane(colour[2], w, h),
            ],
        }
    }

    fn picture(&self) -> Picture<'_> {
        Picture {
            width: self.width,
            height: self.height,
            y: &self.planes[0],
            u: &self.planes[1],
            v: &self.planes[2],
            y_stride: self.width as usize + self.gap,
            uv_stride: self.width.div_ceil(2) as usize + self.gap,
        }
    }

    fn send(&self, to: &mut PictureSender) {
        to.send(&self.picture());
    }
}

fn counted() -> (Arc<AtomicUsize>, impl Fn() -> bool + Send + 'static) {
    let wakes = Arc::new(AtomicUsize::new(0));
    let count = wakes.clone();
    (wakes, move || {
        count.fetch_add(1, Ordering::SeqCst);
        true
    })
}

#[test]
fn the_slot_keeps_only_the_newest_picture() {
    let (wakes, wake) = counted();
    let (mut sender, mut receiver) = slot(wake);
    let mut held = OwnedPicture::default();
    assert!(held.picture().is_none());
    assert!(!receiver.take(&mut held));

    for value in [1, 2, 3] {
        Flat::new(5, 3, 7, [value, value + 1, value + 2]).send(&mut sender);
    }
    // One wake for the three, until the receiver looks.
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    assert!(receiver.take(&mut held));
    let got = held.picture().unwrap();
    assert_eq!((got.width, got.height), (5, 3));
    // The gaps are gone, and odd sizes round the colour planes up.
    assert_eq!((got.y_stride, got.uv_stride), (5, 3));
    assert_eq!(got.y, [3; 15]);
    assert_eq!(got.u, [4; 6]);
    assert_eq!(got.v, [5; 6]);
    assert!(!receiver.take(&mut held));

    Flat::new(4, 2, 0, [9, 9, 9]).send(&mut sender);
    assert_eq!(wakes.load(Ordering::SeqCst), 2);
    assert!(receiver.take(&mut held));
    assert_eq!(held.picture().unwrap().y, [9; 8]);
}

#[test]
fn a_failed_wake_is_tried_again() {
    let tries = Arc::new(AtomicUsize::new(0));
    let count = tries.clone();
    let (mut sender, _receiver) = slot(move || count.fetch_add(1, Ordering::SeqCst) > 0);
    for _ in 0..4 {
        Flat::new(2, 2, 0, [0; 3]).send(&mut sender);
    }
    assert_eq!(tries.load(Ordering::SeqCst), 2);
}

#[test]
fn the_slot_reuses_its_memory() {
    let (mut sender, mut receiver) = slot(|| true);
    let mut held = OwnedPicture::default();
    let flat = Flat::new(64, 32, 0, [1, 2, 3]);
    let mut seen = Vec::new();
    for _ in 0..12 {
        flat.send(&mut sender);
        assert!(receiver.take(&mut held));
        seen.push(held.picture().unwrap().y.as_ptr());
    }
    seen.sort();
    seen.dedup();
    // The sender's, the waiting one and the receiver's.
    assert!(seen.len() <= 3, "{}", seen.len());
}

#[test]
fn broken_pictures_are_dropped() {
    let (wakes, wake) = counted();
    let (mut sender, mut receiver) = slot(wake);
    let flat = Flat::new(8, 8, 0, [1; 3]);
    let good = flat.picture();
    for bad in [
        Picture { width: 0, ..good },
        Picture { height: 0, ..good },
        Picture {
            y: &good.y[1..],
            ..good
        },
        Picture {
            v: &good.v[1..],
            ..good
        },
        Picture {
            y_stride: usize::MAX,
            ..good
        },
    ] {
        sender.send(&bad);
    }
    assert_eq!(wakes.load(Ordering::SeqCst), 0);
    assert!(!receiver.take(&mut OwnedPicture::default()));
}

fn pixel(surface: &Surface, x: u32, y: u32) -> [u8; 3] {
    let at = (y * surface.pitch() + x * 3) as usize;
    surface.with_lock(|bytes| [bytes[at], bytes[at + 1], bytes[at + 2]])
}

/// Handles events until the picture just sent has been shown.
fn show(window: &mut Window, sender: &mut PictureSender, picture: &Flat) {
    let before = window.shown();
    picture.send(sender);
    for _ in 0..100 {
        window.wait(Duration::from_millis(100)).unwrap();
        if window.shown() > before {
            return;
        }
    }
    panic!("the picture was not shown");
}

/// The window's pixels as RGB.
fn drawn(window: &mut Window) -> Surface<'static> {
    let surface = window.read_back().unwrap();
    surface.convert_format(PixelFormat::RGB24).unwrap()
}

/// Within a few levels.
#[track_caller]
fn assert_colour(surface: &Surface, x: u32, y: u32, expected: [u8; 3]) {
    let got = pixel(surface, x, y);
    let near = got.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 4);
    assert!(near, "at {x},{y}: {got:?}, not {expected:?}");
}

const BLACK: [u8; 3] = [0, 0, 0];

// One test, because SDL must stay on the thread that started it.
#[test]
fn the_window_draws_pictures_with_bars() {
    sdl3::hint::set("SDL_VIDEO_DRIVER", "dummy");
    sdl3::hint::set("SDL_RENDER_DRIVER", "software");
    let sdl = sdl3::init().unwrap();
    let (mut window, mut sender) = Window::open(&sdl, "test", 320, 240).unwrap();
    assert!(window.letterbox().is_none());
    assert_colour(&drawn(&mut window), 160, 120, BLACK);

    // BT.709 limited range values, and the colours they stand for. Read as BT.601 or as full
    // range, they would be far off.
    let colours: [([u8; 3], [u8; 3]); 5] = [
        ([63, 102, 240], [255, 0, 0]),
        ([173, 42, 26], [0, 255, 0]),
        ([32, 240, 118], [0, 0, 255]),
        ([235, 128, 128], [255, 255, 255]),
        ([16, 128, 128], BLACK),
    ];
    for (yuv, rgb) in colours {
        show(&mut window, &mut sender, &Flat::new(64, 36, 5, yuv));
        let surface = drawn(&mut window);
        // 16:9 in 4:3: rows 30 to 209.
        for (x, y) in [(0, 30), (160, 120), (319, 209)] {
            assert_colour(&surface, x, y, rgb);
        }
        for (x, y) in [(0, 0), (160, 29), (160, 210), (319, 239)] {
            assert_colour(&surface, x, y, BLACK);
        }
    }

    // A new picture size, now with bars at the sides.
    let white = [235, 128, 128];
    show(&mut window, &mut sender, &Flat::new(30, 40, 0, white));
    let surface = drawn(&mut window);
    for (x, y) in [(70, 0), (160, 120), (249, 239)] {
        assert_colour(&surface, x, y, [255; 3]);
    }
    for (x, y) in [(69, 0), (250, 239)] {
        assert_colour(&surface, x, y, BLACK);
    }
    let letterbox = window.letterbox().unwrap();
    assert_eq!(letterbox.to_host(70.0, 0.0), Some((0, 0)));
    assert_eq!(letterbox.to_host(69.0, 0.0), None);

    // A resized window.
    window.sdl_window().set_size(200, 400).unwrap();
    while window.wait(Duration::from_millis(100)).unwrap().is_some() {}
    let surface = drawn(&mut window);
    assert_eq!((surface.width(), surface.height()), (200, 400));
    // 3:4 in 1:2: 200 by 267, from row 66.
    assert_colour(&surface, 0, 66, [255; 3]);
    assert_colour(&surface, 199, 332, [255; 3]);
    assert_colour(&surface, 100, 65, BLACK);
    assert_colour(&surface, 100, 333, BLACK);
}
