//! The host's cursor without a window: what is shown, at what size, and how it is resized and
//! handed between threads.

use wr_connect_client::cursor::{MAX_BUILT, Sizes, resize, sizes};
use wr_connect_protocol::messages::{Cursor, CursorShape, Place};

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
