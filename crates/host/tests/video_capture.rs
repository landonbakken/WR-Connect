//! Cursor shapes, recovery timing, and capture of the real screen (by hand only).
#![cfg(windows)]

use std::time::{Duration, Instant};
use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Dxgi::*;
use wr_connect_host::roles::agent::screen::use_real_pixels;
use wr_connect_host::video::capture::Capture;
use wr_connect_host::video::cursor::{CursorShape, MAX_SIDE};
use wr_connect_host::video::now_us;
use wr_connect_host::video::recovery::Pacer;

fn info(
    kind: DXGI_OUTDUPL_POINTER_SHAPE_TYPE,
    width: u32,
    height: u32,
    pitch: u32,
) -> DXGI_OUTDUPL_POINTER_SHAPE_INFO {
    DXGI_OUTDUPL_POINTER_SHAPE_INFO {
        Type: kind.0 as u32,
        Width: width,
        Height: height,
        Pitch: pitch,
        HotSpot: POINT { x: 1, y: 0 },
    }
}

#[test]
fn nonsense_cursors_are_refused() {
    let colour = DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR;
    let one_bit = DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME;
    let data = [0u8; 64];
    for (info, size) in [
        (info(colour, 0, 1, 4), 64),
        (info(colour, 1, 0, 4), 64),
        (info(colour, 4, 4, 16), 63),
        (info(colour, 4, 4, u32::MAX), 64),
        (info(colour, MAX_SIDE + 1, 1, 4), 64),
        (info(colour, u32::MAX, u32::MAX, u32::MAX), 64),
        (info(one_bit, 8, 1, 1), 64),
        (info(one_bit, 8, 66, 1), 64),
        (info(DXGI_OUTDUPL_POINTER_SHAPE_TYPE(3), 1, 1, 4), 64),
        (info(DXGI_OUTDUPL_POINTER_SHAPE_TYPE(-1), 1, 1, 4), 64),
    ] {
        assert_eq!(CursorShape::decode(&info, &data[..size]), None, "{info:?}");
    }
    let mut far = info(colour, 1, 1, 4);
    far.HotSpot = POINT { x: -5, y: 900 };
    let shape = CursorShape::decode(&far, &data).unwrap();
    assert_eq!((shape.hot_x, shape.hot_y), (0, 0));
}

/// Images taken per second, and the longest time from an image being shown to it being taken, from
/// a monitor that changes on every refresh. Everything is in microseconds: the work on each image,
/// and how much too long each sleep takes.
fn taken(hz: f64, work: u64, overshoot: u64) -> (f64, u64) {
    const SECONDS: u64 = 20;
    let shown_at = |refresh: u64| 1_000_000 + (refresh as f64 * 1e6 / hz) as u64;
    let mut pacer = Pacer::default();
    let (mut now, mut next, mut count, mut slowest) = (1_000_000, 0, 0, 0);
    while now < (SECONDS + 1) * 1_000_000 {
        let pause = pacer.wait(now).as_micros() as u64;
        if pause > 0 {
            now += pause + overshoot;
        }
        // Windows gives the newest image, or waits for the next one.
        while shown_at(next + 1) <= now {
            next += 1;
        }
        let shown = shown_at(next);
        now = now.max(shown);
        slowest = slowest.max(now - shown);
        pacer.took_image(shown);
        next += 1;
        count += 1;
        now += work;
    }
    (f64::from(count) / SECONDS as f64, slowest)
}

#[test]
fn a_fast_monitor_is_held_to_about_60() {
    for hz in [75.0, 120.0, 144.0, 165.0, 240.0, 500.0] {
        for work in [0, 1_000, 8_000] {
            for overshoot in [0, 500, 2_000] {
                let (rate, slowest) = taken(hz, work, overshoot);
                let what = format!("{hz} {work} {overshoot}: {rate}, {slowest}");
                assert!((56.0..63.0).contains(&rate), "{what}");
                assert!(slowest as f64 <= 1e6 / hz, "{what}");
            }
        }
    }
}

/// Only counts and sizes are printed. The picture stays on the graphics card.
#[test]
#[ignore = "needs a monitor and a graphics card; captures the real screen, in memory only"]
fn real_screen_is_captured_and_comes_back_after_a_restart() {
    use_real_pixels();
    let mut capture = Capture::new();
    for round in 0..3 {
        let start = Instant::now();
        let (mut images, mut places, mut shapes) = (0, 0, 0);
        let mut ages = Vec::new();
        while start.elapsed() < Duration::from_secs(1) {
            let update = capture.next(Duration::from_millis(50));
            assert_eq!(capture.problem(), None);
            places += u32::from(update.cursor.is_some());
            shapes += u32::from(update.cursor_shape.is_some());
            if let Some(image) = update.image {
                if images == 0 {
                    println!("round {round}: first image after {:?}", start.elapsed());
                }
                images += 1;
                let age = now_us() - image.captured_us;
                assert!(age < 60_000_000, "the clock does not match: {age} us");
                ages.push(age);
            }
        }
        ages.sort_unstable();
        println!(
            "round {round}: {images} images, {places} cursor places, {shapes} shapes; from shown \
             to taken p50 {} us, slowest {} us",
            ages[ages.len() / 2],
            ages[ages.len() - 1]
        );
        assert!((1..=66).contains(&images));
        assert!(places >= 1);
        assert!(capture.latest().is_some());
        capture.restart();
    }
}
