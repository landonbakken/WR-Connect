//! The host's cursor without a window: what is shown, at what size, and how it is resized and
//! handed between threads.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use wr_connect_client::cursor::{HostCursor, MAX_BUILT, Shown, Sizes, resize, sizes, slot};
use wr_connect_protocol::messages::{Cursor, CursorShape, Place};

const CLEAR: [u8; 4] = [0, 0, 0, 0];
const RED: [u8; 4] = [255, 0, 0, 255];

fn shape(width: u16, height: u16, pixels: &[[u8; 4]]) -> CursorShape {
    CursorShape {
        width,
        height,
        hot_x: 0,
        hot_y: 0,
        picture: (1920, 1080),
        rgba: pixels.concat(),
    }
}

fn solid(side: u16) -> CursorShape {
    shape(side, side, &vec![RED; usize::from(side).pow(2)])
}

const PLACE: Cursor = Cursor::Place(Some(Place { x: 5, y: 6 }));
const HIDE: Cursor = Cursor::Place(None);

#[test]
fn the_arrow_shows_away_from_the_picture_and_before_a_shape() {
    let mut host = HostCursor::default();
    assert_eq!(host.choose(true), Shown::Arrow);
    host.set(&HIDE).unwrap();
    assert_eq!(host.choose(true), Shown::Nothing);
    assert_eq!(host.choose(false), Shown::Arrow);
    host.set(&PLACE).unwrap();
    host.set(&Cursor::Shape(solid(2))).unwrap();
    assert_eq!(host.choose(true), Shown::Host);
    assert_eq!(host.choose(false), Shown::Arrow);
    host.set(&HIDE).unwrap();
    assert_eq!(host.choose(true), Shown::Nothing);
    // A shape with nothing in it hides too.
    host.set(&PLACE).unwrap();
    host.set(&Cursor::Shape(shape(2, 1, &[CLEAR, CLEAR])))
        .unwrap();
    assert_eq!(host.choose(true), Shown::Nothing);
}

#[test]
fn only_a_different_shape_counts_as_new() {
    let mut host = HostCursor::default();
    host.set(&Cursor::Shape(solid(2))).unwrap();
    let first = host.version();
    host.set(&Cursor::Shape(solid(2))).unwrap();
    host.set(&PLACE).unwrap();
    assert_eq!(host.version(), first);
    host.set(&Cursor::Shape(solid(3))).unwrap();
    assert_ne!(host.version(), first);
}

fn broken() -> Vec<Cursor> {
    let good = solid(4);
    [
        CursorShape {
            width: 0,
            ..good.clone()
        },
        CursorShape {
            height: 257,
            ..good.clone()
        },
        CursorShape {
            hot_x: 4,
            ..good.clone()
        },
        CursorShape {
            picture: (1920, 1080),
            rgba: vec![0; 63],
            ..good.clone()
        },
        CursorShape {
            width: u16::MAX,
            height: u16::MAX,
            ..good
        },
    ]
    .into_iter()
    .map(Cursor::Shape)
    .chain([Cursor::Place(Some(Place { x: i16::MAX, y: 0 }))])
    .collect()
}

#[test]
fn a_broken_message_changes_nothing() {
    let mut host = HostCursor::default();
    host.set(&Cursor::Shape(solid(2))).unwrap();
    for bad in broken() {
        assert!(host.set(&bad).is_err());
        assert_eq!(host.shape(), Some(&solid(2)));
        assert_eq!(host.choose(true), Shown::Host);
    }
}

#[test]
fn a_cursor_is_scaled_like_the_picture() {
    let full = (1920, 1080);
    let same = |side| Sizes {
        points: (side, side),
        pixels: (side, side),
    };
    assert_eq!(sizes((32, 32), full, full, full, full), same(32));
    let half = (960, 540);
    assert_eq!(sizes((32, 32), full, half, half, half), same(16));
    let double = (3840, 2160);
    assert_eq!(sizes((32, 32), full, double, double, double), same(64));
    // Two pixels to a point: SDL is told the size in points.
    assert_eq!(
        sizes((32, 32), full, full, half, full),
        Sizes {
            points: (16, 16),
            pixels: (32, 32)
        }
    );
    // Never nothing.
    assert_eq!(sizes((1, 1), full, (2, 1), (2, 1), (2, 1)), same(1));
}

#[test]
fn a_huge_cursor_is_capped_and_keeps_its_shape() {
    let huge = (u32::MAX, u32::MAX);
    let got = sizes((256, 128), (1, 1), huge, huge, huge);
    assert_eq!(got.pixels, (MAX_BUILT, MAX_BUILT / 2));
    assert_eq!(got.points, got.pixels);
    // Nor do points that are smaller than pixels.
    let got = sizes((256, 256), (64, 64), (4096, 4096), (8192, 8192), (1, 1));
    assert_eq!(got.points, (MAX_BUILT, MAX_BUILT));
    // No division by zero.
    sizes((1, 1), (0, 0), (1, 1), (1, 1), (0, 0));
}

#[test]
fn enlarging_repeats_pixels_and_keeps_the_hot_spot_on_its_pixel() {
    let mut small = shape(2, 1, &[RED, CLEAR]);
    small.hot_x = 1;
    let got = resize(&small, 4, 2).unwrap();
    assert_eq!(got.rgba, [[RED, RED, CLEAR, CLEAR]; 2].concat().concat());
    assert_eq!((got.hot_x, got.hot_y), (3, 1));
    // The same size changes nothing.
    let same = resize(&small, 2, 1).unwrap();
    assert_eq!((same.rgba, same.hot_x), (small.rgba, 1));
}

#[test]
fn shrinking_averages_without_darkening_the_edges() {
    let small = shape(2, 2, &[RED, CLEAR, CLEAR, CLEAR]);
    let got = resize(&small, 1, 1).unwrap();
    assert_eq!(got.rgba, [255, 0, 0, 64]);
    // A line one pixel wide does not vanish.
    let line = [CLEAR, CLEAR, RED, CLEAR, CLEAR, CLEAR];
    let got = resize(&shape(6, 1, &line), 2, 1).unwrap();
    assert_eq!(got.rgba, [255, 0, 0, 85, 0, 0, 0, 0]);
}

#[test]
fn every_size_keeps_a_solid_shape_solid_and_the_hot_spot_inside() {
    for side in [1, 3, 32, 255] {
        let mut shape = solid(side);
        (shape.hot_x, shape.hot_y) = (side - 1, side - 1);
        for to in [1, 2, 31, 33, 300] {
            let got = resize(&shape, to, to).unwrap();
            assert_eq!(got.rgba, RED.repeat((to * to) as usize));
            assert!(got.hot_x < to && got.hot_y < to);
        }
    }
}

#[test]
fn broken_shapes_and_sizes_are_not_resized() {
    for bad in broken() {
        if let Cursor::Shape(bad) = bad {
            assert_eq!(resize(&bad, 8, 8), None);
        }
    }
    for (width, height) in [(0, 8), (8, 0), (MAX_BUILT + 1, 8), (8, u32::MAX)] {
        assert_eq!(resize(&solid(2), width, height), None);
    }
}

#[test]
fn the_slot_keeps_the_newest_shape_and_place() {
    let wakes = Arc::new(AtomicUsize::new(0));
    let count = wakes.clone();
    let (sender, mut receiver) = slot(move || {
        count.fetch_add(1, Ordering::SeqCst);
        true
    });
    assert_eq!(receiver.take().count(), 0);
    sender.send(&HIDE);
    sender.send(&Cursor::Shape(solid(2)));
    sender.clone().send(&Cursor::Shape(solid(3)));
    sender.send(&PLACE);
    for bad in broken() {
        sender.send(&bad);
    }
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    let got: Vec<_> = receiver.take().collect();
    assert_eq!(got, [Cursor::Shape(solid(3)), PLACE]);
    assert_eq!(receiver.take().count(), 0);
    sender.send(&HIDE);
    assert_eq!(wakes.load(Ordering::SeqCst), 2);
}

#[test]
fn a_failed_wake_for_a_cursor_is_tried_again() {
    let tries = Arc::new(AtomicUsize::new(0));
    let count = tries.clone();
    let (sender, _receiver) = slot(move || count.fetch_add(1, Ordering::SeqCst) > 0);
    for _ in 0..4 {
        sender.send(&PLACE);
    }
    assert_eq!(tries.load(Ordering::SeqCst), 2);
}
