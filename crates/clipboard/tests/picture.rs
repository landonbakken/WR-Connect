//! Pictures from the clipboard to PNG and back. All of them are made here.

use std::iter::repeat_n;

use png::{BitDepth, ColorType, Compression, Encoder};
use wr_connect_clipboard::Found;
use wr_connect_clipboard::picture::{Bad, MAX_PIXELS, Picture, Raw};
use wr_connect_protocol::clipboard::{Kind, MAX_IMAGE_LEN};

type Pixel = [u8; 4];

const RED: Pixel = [255, 0, 0, 255];
const GREEN: Pixel = [0, 255, 0, 255];
const BLUE: Pixel = [0, 0, 255, 255];
const WHITE: Pixel = [255; 4];
const BLACK: Pixel = [0, 0, 0, 255];
const GRAY: Pixel = [90, 100, 110, 255];
/// Three wide and two high, so that every kind of row has something after its end.
const SIZE: (u32, u32) = (3, 2);
const PICTURE: [Pixel; 6] = [RED, GREEN, BLUE, WHITE, BLACK, GRAY];

/// The header of a bitmap: how long it is, the size, the bits of a pixel, which kind, and how many
/// colors it says there are.
fn header(length: u32, (width, height): (i32, i32), bits: u16, kind: u32, colors: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    for number in [length, width as u32, height as u32] {
        bytes.extend(number.to_le_bytes());
    }
    bytes.extend([1, 0]);
    bytes.extend(bits.to_le_bytes());
    for number in [kind, 0, 0, 0, colors, 0] {
        bytes.extend(number.to_le_bytes());
    }
    bytes.resize(length as usize, 0);
    bytes
}

fn put(bytes: &mut Vec<u8>, at: usize, numbers: &[u32]) {
    bytes.resize(bytes.len().max(at + numbers.len() * 4), 0);
    for (number, to) in numbers.iter().zip(bytes[at..].as_chunks_mut().0) {
        *to = number.to_le_bytes();
    }
}

/// Rows from the bottom or from the top, each filled up to four bytes.
fn rows(from_top: bool, pixel: impl Fn(Pixel) -> Vec<u8>) -> Vec<u8> {
    let mut rows: Vec<Vec<u8>> = PICTURE
        .chunks(3)
        .map(|row| row.iter().flat_map(|p| pixel(*p)).collect())
        .collect();
    for row in &mut rows {
        // What fills it up can be anything.
        row.resize(row.len().next_multiple_of(4), 0xAA);
    }
    if !from_top {
        rows.reverse();
    }
    rows.concat()
}

fn bgr([r, g, b, _]: Pixel) -> Vec<u8> {
    vec![b, g, r]
}

fn read(found: Found) -> Result<(Vec<u8>, [u8; 32]), Bad> {
    match found {
        Found::Picture(raw) => raw.read(),
        Found::TooLarge(Kind::Image) => Err(Bad::TooLarge),
        Found::Nothing => Err(Bad::Unreadable),
        _ => panic!("something else"),
    }
}

/// What a PNG shows, as red, green, blue and how opaque it is.
fn pixels(png: &[u8]) -> ((u32, u32), Vec<Pixel>) {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png));
    decoder.set_transformations(png::Transformations::ALPHA);
    let mut reader = decoder.read_info().unwrap();
    let mut bytes = vec![0; reader.output_buffer_size().unwrap()];
    reader.next_frame(&mut bytes).unwrap();
    assert_eq!(reader.output_color_type().0, ColorType::Rgba);
    (reader.info().size(), bytes.as_chunks().0.to_vec())
}

fn encode(
    (width, height): (u32, u32),
    color: ColorType,
    compression: Compression,
    data: &[u8],
) -> Vec<u8> {
    let mut png = Vec::new();
    let mut encoder = Encoder::new(&mut png, width, height);
    encoder.set_color(color);
    encoder.set_depth(BitDepth::Eight);
    encoder.set_compression(compression);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(data).unwrap();
    writer.finish().unwrap();
    png
}

#[test]
fn the_bitmap_is_the_same_picture() {
    let data: Vec<u8> = PICTURE
        .into_iter()
        .flat_map(|p| [p[0], p[1], p[2]])
        .collect();
    let png = encode(SIZE, ColorType::Rgb, Compression::Balanced, &data);
    let picture = Picture::open(png).unwrap();
    let expected = [header(40, (3, 2), 24, 0, 0), rows(false, bgr)].concat();
    assert_eq!(picture.dib.len(), expected.len());
    let (png, _) = read(Raw::from_dib(&picture.dib)).unwrap();
    assert_eq!(pixels(&png), (SIZE, PICTURE.to_vec()));
}

#[test]
fn hostile_bitmaps_are_refused_before_there_is_memory_for_them() {
    let most = MAX_PIXELS as i32;
    let max = i32::MAX;
    for (dib, why) in [
        (header(40, (most + 1, 1), 32, 0, 0), Bad::TooLarge),
        (header(40, (1 << 14, 1 << 13), 24, 0, 0), Bad::TooLarge),
        (header(40, (max, max), 32, 0, 0), Bad::TooLarge),
        (header(40, (-1, i32::MIN), 32, 0, 0), Bad::TooLarge),
        // Allowed, but not there.
        (header(40, (most, 1), 32, 0, 0), Bad::Unreadable),
        (header(40, (1, most), 1, 0, 0), Bad::Unreadable),
        (header(40, (0, 5), 32, 0, 0), Bad::Unreadable),
        (header(40, (5, 0), 32, 0, 0), Bad::Unreadable),
        // More colors than fit anywhere.
        (header(40, (1, 1), 8, 0, u32::MAX), Bad::Unreadable),
        (header(40, (1, 1), 32, 0, u32::MAX), Bad::Unreadable),
        // Kinds that do not exist, or are compressed.
        (header(40, (1, 1), 7, 0, 0), Bad::Unreadable),
        (header(40, (1, 1), 0, 0, 0), Bad::Unreadable),
        (header(40, (1, 1), 24, 3, 0), Bad::Unreadable),
        (header(40, (1, 1), 8, 1, 0), Bad::Unreadable),
        (header(40, (1, 1), 0, 5, 0), Bad::Unreadable),
        (header(12, (1, 1), 24, 0, 0), Bad::Unreadable),
        (header(4000, (1, 1), 24, 0, 0), Bad::Unreadable),
    ] {
        assert_eq!(
            read(Raw::from_dib(&dib)),
            Err(why),
            "{:?}",
            &dib[..40.min(dib.len())]
        );
    }
    // Masks that overlap, have holes or are empty, and an index without a color, are only ugly.
    let mut odd = header(56, (2, 1), 32, 3, 0);
    put(&mut odd, 40, &[u32::MAX, 0x8000_0001, 0, 0x5000_0000]);
    odd.extend([0xFF; 8]);
    assert!(read(Raw::from_dib(&odd)).is_ok());
    let no_color = [header(40, (1, 1), 8, 0, 1), vec![1, 2, 3, 0, 200, 0, 0, 0]].concat();
    let (png, _) = read(Raw::from_dib(&no_color)).unwrap();
    assert_eq!(pixels(&png).1, [BLACK]);
}

fn open(png: Vec<u8>) -> Result<(), Bad> {
    Picture::open(png).map(|_| ())
}

#[test]
fn hostile_pngs_are_refused() {
    let good = encode(SIZE, ColorType::Rgb, Compression::Fast, &[7; 18]);
    for length in 0..good.len() {
        assert_eq!(read(Raw::from_png(&good[..length])), Err(Bad::Unreadable));
    }
    let (sent, _) = read(Raw::from_png(&[&good[..], b"left over"].concat())).unwrap();
    assert!(sent == good);
    // Any byte that is wrong. It may still be a picture, but nothing worse.
    for at in 0..good.len() {
        for change in [1, 0x80, 0xFF] {
            let mut bad = good.clone();
            bad[at] ^= change;
            let _ = (open(bad.clone()), read(Raw::from_png(&bad)));
        }
    }
    assert_eq!(open(Vec::new()), Err(Bad::Unreadable));
    // Too much to send, although it would be a small picture.
    let mut long = good[..good.len() - 12].to_vec();
    long.extend((MAX_IMAGE_LEN as u32).to_be_bytes());
    long.extend(b"abCd");
    long.extend(repeat_n(0, MAX_IMAGE_LEN + 4));
    long.extend(&good[good.len() - 12..]);
    assert_eq!(read(Raw::from_png(&long)), Err(Bad::TooLarge));
}
