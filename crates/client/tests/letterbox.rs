//! The picture's place in the window, and mouse positions around the black bars.

use wr_connect_client::letterbox::{Letterbox, Rect, fit};

const HD: (u32, u32) = (1920, 1080);

fn rect(x: u32, y: u32, width: u32, height: u32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

/// A window whose points are its pixels.
fn plain(size: (u32, u32), picture: (u32, u32)) -> Letterbox {
    Letterbox::new(size, size, picture).unwrap()
}

#[test]
fn the_picture_keeps_its_shape_in_the_middle() {
    assert_eq!(fit(HD, HD), Some(rect(0, 0, 1920, 1080)));
    assert_eq!(fit((1280, 720), HD), Some(rect(0, 0, 1280, 720)));
    // A wide window has bars at the sides, a tall one above and below.
    assert_eq!(fit((2560, 1080), HD), Some(rect(320, 0, 1920, 1080)));
    assert_eq!(fit((1920, 1200), HD), Some(rect(0, 60, 1920, 1080)));
    assert_eq!(fit((1080, 1920), HD), Some(rect(0, 656, 1080, 608)));
    // An odd number of spare pixels: the extra one is below or to the right.
    assert_eq!(fit((1920, 1081), HD), Some(rect(0, 0, 1920, 1080)));
}

#[test]
fn every_pixel_round_trips() {
    for size in [(1920, 1080), (2560, 1080), (641, 997), (7, 5)] {
        let map = plain(size, HD);
        let r = map.rect();
        for x in r.x..r.x + r.width {
            let y = r.y + x % r.height;
            let host = map.to_host(x as f32, y as f32).unwrap();
            let (back_x, back_y) = map.to_window(host);
            assert_eq!(
                (back_x.round() as u32, back_y.round() as u32),
                (x, y),
                "{size:?}"
            );
        }
    }
}
