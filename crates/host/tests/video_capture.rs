//! Cursor shapes, recovery timing, and capture of the real screen (by hand only).
#![cfg(windows)]

use std::time::{Duration, Instant};
use windows::Win32::Foundation::{E_ACCESSDENIED, E_FAIL, POINT};
use windows::Win32::Graphics::Dxgi::*;
use wr_connect_host::roles::agent::screen::use_real_pixels;
use wr_connect_host::video::capture::Capture;
use wr_connect_host::video::cursor::{CursorShape, MAX_SIDE};
use wr_connect_host::video::now_us;
use wr_connect_host::video::recovery::{Attempts, Pacer, needs_new_device, refusal};

const CLEAR: [u8; 4] = [0, 0, 0, 0];
const BLACK: [u8; 4] = [0, 0, 0, 255];
const WHITE: [u8; 4] = [255, 255, 255, 255];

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

fn pixels(shape: &CursorShape) -> Vec<[u8; 4]> {
    assert_eq!(
        shape.rgba.len(),
        shape.width as usize * shape.height as usize * 4
    );
    shape.rgba.as_chunks().0.to_vec()
}

#[test]
fn colour_cursor_skips_row_padding() {
    let info = info(DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR, 2, 2, 12);
    let mut data = vec![9u8; 20];
    data[..8].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
    data[12..].copy_from_slice(&[11, 12, 13, 14, 15, 16, 17, 18]);
    // The last row needs no padding.
    let shape = CursorShape::decode(&info, &data).unwrap();
    assert_eq!((shape.width, shape.height), (2, 2));
    assert_eq!((shape.hot_x, shape.hot_y), (1, 0));
    assert_eq!(
        pixels(&shape),
        [
            [3, 2, 1, 4],
            [7, 6, 5, 8],
            [13, 12, 11, 14],
            [17, 16, 15, 18]
        ]
    );
}

#[test]
fn one_bit_cursor_with_all_four_kinds_of_pixel() {
    // Ten wide, so each row takes two bytes. The height counts both masks.
    let info = info(DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME, 10, 2, 2);
    let and = [0b0011_1111, 0b1100_0000];
    let xor = [0b0100_0000, 0b0100_0000];
    let shape = CursorShape::decode(&info, &[and, xor].concat()).unwrap();
    assert_eq!((shape.width, shape.height), (10, 1));
    let mut expected = [CLEAR; 10];
    expected[0] = BLACK;
    expected[1] = WHITE;
    // The last pixel inverts the screen: black, with a white outline.
    expected[8] = WHITE;
    expected[9] = BLACK;
    assert_eq!(pixels(&shape), expected);
}

#[test]
fn masked_colour_cursor_replaces_or_inverts() {
    let info = info(DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR, 5, 1, 20);
    let data = [
        [1, 2, 3, 0],
        [0, 0, 0, 255],
        [0, 0, 0, 255],
        [255, 255, 255, 255],
        [255, 255, 255, 255],
    ];
    let shape = CursorShape::decode(&info, data.as_flattened()).unwrap();
    assert_eq!(pixels(&shape), [[3, 2, 1, 255], CLEAR, WHITE, BLACK, BLACK]);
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

#[test]
fn only_a_lost_card_needs_a_new_device() {
    for code in [DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET] {
        assert!(needs_new_device(code));
    }
    for code in [
        DXGI_ERROR_ACCESS_LOST,
        DXGI_ERROR_INVALID_CALL,
        DXGI_ERROR_UNSUPPORTED,
        E_ACCESSDENIED,
        E_FAIL,
    ] {
        assert!(!needs_new_device(code));
    }
    assert!(refusal(E_ACCESSDENIED).is_some());
    assert!(refusal(DXGI_ERROR_UNSUPPORTED).is_some());
    assert!(refusal(E_FAIL).is_none());
}

#[test]
fn attempts_start_at_once_and_slow_down_to_twice_a_second() {
    let now = Instant::now();
    let mut attempts = Attempts::default();
    let mut waits = Vec::new();
    for _ in 0..50 {
        waits.push(attempts.wait(now).as_millis());
        attempts.failed(now);
    }
    assert_eq!(waits[..8], [0, 0, 50, 100, 200, 400, 500, 500]);
    assert!(waits[8..].iter().all(|w| *w == 500));
    assert_eq!(attempts.wait(now + Duration::from_secs(1)), Duration::ZERO);
    attempts.worked();
    assert_eq!(attempts.wait(now), Duration::ZERO);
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
fn a_60_hz_monitor_is_never_held_back() {
    for hz in [30.0, 50.0, 59.94, 60.0, 60.5, 62.0] {
        for work in [0, 1_000, 8_000, 15_000] {
            for overshoot in [0, 500, 2_000] {
                let (rate, slowest) = taken(hz, work, overshoot);
                assert!((rate - hz).abs() < 0.2, "{hz} {work} {overshoot}: {rate}");
                assert_eq!(slowest, 0, "{hz} {work} {overshoot}");
            }
        }
    }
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

#[test]
fn a_pause_does_not_lead_to_a_burst() {
    let mut pacer = Pacer::default();
    pacer.took_image(1_000_000);
    pacer.took_image(9_000_000);
    pacer.took_image(9_004_000);
    assert_eq!(pacer.wait(9_004_000), Duration::from_micros(12_000));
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
