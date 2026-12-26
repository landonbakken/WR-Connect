//! The picture's place in the window, and mouse positions around the black bars.

use wr_connect_client::letterbox::{Letterbox, Rect, fit};

const HD: (u32, u32) = (1920, 1080);
const MAX: u16 = u16::MAX;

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
fn tiny_and_huge_sizes_still_fit() {
    assert_eq!(fit((1, 1), HD), Some(rect(0, 0, 1, 1)));
    assert_eq!(fit((1, 1000), HD), Some(rect(0, 499, 1, 1)));
    assert_eq!(fit((1000, 1), HD), Some(rect(499, 0, 2, 1)));
    let huge = (u32::MAX, u32::MAX);
    assert_eq!(fit(huge, huge), Some(rect(0, 0, u32::MAX, u32::MAX)));
    for width in 1..60 {
        for height in 1..60 {
            let r = fit((width, height), HD).unwrap();
            assert!(r.width >= 1 && r.x + r.width <= width, "{r:?}");
            assert!(r.height >= 1 && r.y + r.height <= height, "{r:?}");
        }
    }
}

#[test]
fn nothing_has_a_place_without_a_size() {
    for zero in [(0, 5), (5, 0), (0, 0)] {
        assert_eq!(fit(zero, HD), None);
        assert_eq!(fit(HD, zero), None);
        assert!(Letterbox::new(zero, HD, HD).is_none());
        assert!(Letterbox::new(HD, zero, HD).is_none());
        assert!(Letterbox::new(HD, HD, zero).is_none());
    }
}

#[test]
fn corners_and_edges_are_exact() {
    // Bars of 320 pixels at the sides.
    let wide = plain((2560, 1080), HD);
    assert_eq!(wide.to_host(320.0, 0.0), Some((0, 0)));
    assert_eq!(wide.to_host(2239.0, 0.0), Some((MAX, 0)));
    assert_eq!(wide.to_host(320.0, 1079.0), Some((0, MAX)));
    assert_eq!(wide.to_host(2239.0, 1079.0), Some((MAX, MAX)));
    assert_eq!(wide.to_host(2239.9, 1079.9), Some((MAX, MAX)));
    for outside in [(319.0, 5.0), (2240.0, 5.0), (500.0, -1.0), (500.0, 1080.0)] {
        assert_eq!(wide.to_host(outside.0, outside.1), None, "{outside:?}");
    }
    // Bars of 60 pixels above and below.
    let tall = plain((1920, 1200), HD);
    assert_eq!(tall.to_host(0.0, 60.0), Some((0, 0)));
    assert_eq!(tall.to_host(1919.0, 1139.0), Some((MAX, MAX)));
    assert_eq!(tall.to_host(0.0, 59.0), None);
    assert_eq!(tall.to_host(0.0, 1140.0), None);
}

#[test]
fn a_position_outside_clamps_to_the_edge() {
    let wide = plain((2560, 1080), HD);
    assert_eq!(wide.to_host_clamped(0.0, -50.0), (0, 0));
    assert_eq!(wide.to_host_clamped(9000.0, 9000.0), (MAX, MAX));
    assert_eq!(wide.to_host_clamped(100.0, 1079.0), (0, MAX));
    // Nonsense must not panic.
    wide.to_host_clamped(f32::NAN, f32::INFINITY);
    assert_eq!(wide.to_host(f32::NAN, 0.0), None);
    // A picture of one pixel has one position.
    assert_eq!(plain((1, 1), HD).to_host(0.0, 0.0), Some((0, 0)));
}

#[test]
fn scaled_displays_map_points_to_pixels() {
    // Twice the pixels, as on a Mac: bars of 320 pixels are 160 points.
    let double = Letterbox::new((1280, 540), (2560, 1080), HD).unwrap();
    assert_eq!(double.rect(), rect(320, 0, 1920, 1080));
    assert_eq!(double.to_host(160.0, 0.0), Some((0, 0)));
    assert_eq!(double.to_host(1119.5, 539.5), Some((MAX, MAX)));
    assert_eq!(double.to_host(159.5, 0.0), None);
    assert_eq!(double.to_host(1120.0, 0.0), None);
    assert_eq!(double.to_window((0, 0)), (160.0, 0.0));
    assert_eq!(double.to_window((MAX, MAX)), (1119.5, 539.5));
}

#[test]
fn every_corner_comes_back_from_the_host() {
    for (window, pixels) in [
        ((1280, 720), (1920, 1080)),
        ((1001, 777), (1502, 1166)),
        ((333, 999), (583, 1748)),
        ((3, 2), (4, 3)),
    ] {
        let map = Letterbox::new(window, pixels, HD).unwrap();
        for host in [(0, 0), (MAX, 0), (0, MAX), (MAX, MAX)] {
            let (x, y) = map.to_window(host);
            let back = map.to_host(x, y).unwrap();
            // A picture one pixel across has only one position.
            if map.rect().width > 1 && map.rect().height > 1 {
                assert_eq!(back, host, "{window:?} {pixels:?}");
            }
        }
    }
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

/// The host takes pixel `position * width / 65536`, rounded down.
#[test]
fn the_host_finds_every_pixel() {
    let map = plain(HD, HD);
    for x in 0..HD.0 {
        let (place, _) = map.to_host(x as f32, 0.0).unwrap();
        assert_eq!(u32::from(place) * HD.0 / 65536, x);
    }
    for y in 0..HD.1 {
        let (_, place) = map.to_host(0.0, y as f32).unwrap();
        assert_eq!(u32::from(place) * HD.1 / 65536, y);
    }
}

#[test]
fn a_scaled_window_gives_the_pixel_that_is_drawn_under_the_mouse() {
    for width in [640_u32, 1280, 2560, 3840] {
        let height = width * 9 / 16;
        let map = plain((width, height), HD);
        // The first and last are the picture's first and last, to keep the corners.
        for x in 1..width - 1 {
            let (place, _) = map.to_host(x as f32, 0.0).unwrap();
            let drawn = (2 * x + 1) * HD.0 / (2 * width);
            assert_eq!(u32::from(place) * HD.0 / 65536, drawn, "{width} {x}");
        }
    }
}
