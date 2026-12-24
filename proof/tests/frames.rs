use wr_connect_proof::frame::{Image, fit, luma_is_black, pattern_nv12, sequence_header};

fn image(level: u8, bright_pixels: usize) -> Image {
    let mut bgra = [level, level, level, 255].repeat(100 * 100);
    for pixel in bgra.as_chunks_mut::<4>().0.iter_mut().take(bright_pixels) {
        pixel[1] = 200;
    }
    Image {
        width: 100,
        height: 100,
        bgra,
    }
}

#[test]
fn black_pictures_are_recognised() {
    assert!(image(0, 0).is_black());
    assert!(image(10, 0).is_black(), "nearly black is still black");
    assert!(image(0, 5).is_black(), "a few pixels are not a picture");
}

#[test]
fn dim_or_mostly_dark_pictures_are_not_black() {
    assert!(!image(40, 0).is_black());
    assert!(!image(0, 100).is_black(), "one small dialog is enough");
}

#[test]
fn row_padding_is_removed() {
    let data = [1, 1, 1, 1, 9, 9, 2, 2, 2, 2, 9, 9];
    let image = Image::from_rows(1, 2, 6, &data).unwrap();
    assert_eq!(image.bgra, [1, 1, 1, 1, 2, 2, 2, 2]);
    assert!(Image::from_rows(1, 3, 6, &data).is_none(), "too short");
    assert!(Image::from_rows(2, 1, 6, &data).is_none(), "row too small");
    assert!(Image::from_rows(0, 0, 0, &[]).is_none());
}

#[test]
fn the_test_pattern_is_visible_and_moves() {
    let (a, b) = (pattern_nv12(64, 32, 0), pattern_nv12(64, 32, 1));
    assert_eq!(a.len(), 64 * 32 * 3 / 2);
    assert_ne!(a, b);
    assert!(!luma_is_black(&a[..64 * 32]));
    assert!(luma_is_black(&[16; 1000]));
    assert!(luma_is_black(&[]));
}

#[test]
fn pictures_keep_their_shape() {
    let target = (1920, 1080);
    assert_eq!(fit((1920, 1080), target), (0, 0, 1920, 1080));
    assert_eq!(fit((3840, 2160), target), (0, 0, 1920, 1080));
    assert_eq!(fit((2560, 1600), target), (96, 0, 1728, 1080));
    assert_eq!(fit((1280, 720), target), (320, 180, 1280, 720));
    assert_eq!(fit((0, 0), target).2, 2, "bad sizes do not panic");
}

#[test]
fn stream_headers_are_found() {
    let stream = [
        0, 0, 0, 1, 0x09, 0x10, // access unit delimiter
        0, 0, 0, 1, 0x67, 1, 2, // SPS
        0, 0, 1, 0x68, 3, // PPS
        0, 0, 1, 0x65, 8, 8, 8, // picture
    ];
    assert_eq!(
        sequence_header(&stream).unwrap(),
        [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x68, 3]
    );
    assert!(sequence_header(&stream[..13]).is_none(), "no PPS");
    assert!(sequence_header(&[]).is_none());
    assert!(sequence_header(&[0, 0, 1]).is_none());
}

#[test]
fn stills_are_saved_as_png() {
    let path = std::env::temp_dir().join(format!("wr-proof-test-{}.png", std::process::id()));
    image(40, 0).save_png(&path).unwrap();
    let start = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert_eq!(&start[1..4], b"PNG");
}
