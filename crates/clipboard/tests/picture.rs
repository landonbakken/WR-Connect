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
fn every_kind_of_bitmap_is_read() {
    const TOP: (i32, i32) = (3, -2);
    const BOTTOM: (i32, i32) = (3, 2);
    let with_zero = |pixel| [bgr(pixel), vec![0]].concat();
    let mut all = Vec::new();
    for (size, from_top) in [(BOTTOM, false), (TOP, true)] {
        all.push([header(40, size, 24, 0, 0), rows(from_top, bgr)]);
        all.push([header(40, size, 32, 0, 0), rows(from_top, with_zero)]);
    }
    // Other places for the colors, after the header and in a longer one, with nothing transparent
    // although the last header says that there is.
    let masks = [0xFF, 0xFF00, 0xFF_0000];
    let rgb = |[r, g, b, _]: Pixel| vec![r, g, b, 0];
    let mut short = header(40, BOTTOM, 32, 3, 0);
    put(&mut short, 40, &masks);
    all.push([short, rows(false, rgb)]);
    let mut long = header(124, TOP, 32, 3, 0);
    put(&mut long, 40, &masks);
    put(&mut long, 52, &[0xFF00_0000]);
    all.push([long, rows(true, rgb)]);
    // A table of colors, also with more colors than are used.
    let table: Vec<u8> = PICTURE.into_iter().flat_map(with_zero).collect();
    let index = |pixel| PICTURE.iter().position(|p| *p == pixel).unwrap() as u8;
    all.push([
        [header(40, BOTTOM, 8, 0, 6), table.clone()].concat(),
        rows(false, |pixel| vec![index(pixel)]),
    ]);
    let mut full = table;
    full.resize(16 * 4, 0);
    let four_bits = vec![0x34, 0x50, 0, 0, 0x01, 0x20, 0, 0];
    all.push([[header(40, BOTTOM, 4, 0, 0), full].concat(), four_bits]);

    let mut hashes = Vec::new();
    for (number, dib) in all.iter().enumerate() {
        let mut dib = dib.concat();
        let (png, hash) = read(Raw::from_dib(&dib)).unwrap();
        assert!(pixels(&png) == (SIZE, PICTURE.to_vec()), "{number}");
        hashes.push(hash);
        // Cut off anywhere.
        for length in 0..dib.len() {
            assert_eq!(read(Raw::from_dib(&dib[..length])), Err(Bad::Unreadable));
        }
        // Clipboard memory is often longer than what is in it.
        dib.extend([1; 9]);
        assert_eq!(read(Raw::from_dib(&dib)), Ok((png, hash)));
    }
    hashes.dedup();
    assert_eq!(hashes.len(), 1);

    // Two colors, and 5 bits for each.
    let two = [
        header(40, (3, 1), 1, 0, 0),
        vec![0, 0, 0, 0, 255, 255, 255, 0],
    ];
    let two = [two.concat(), vec![0b0101_1111, 0, 0, 0]].concat();
    let (png, _) = read(Raw::from_dib(&two)).unwrap();
    assert_eq!(pixels(&png).1, [BLACK, WHITE, BLACK]);
    let few = [
        header(40, (3, 1), 16, 0, 0),
        vec![0, 0x7C, 0xFF, 0x7F, 0x10, 0, 0, 0],
    ]
    .concat();
    let (png, _) = read(Raw::from_dib(&few)).unwrap();
    assert_eq!(pixels(&png).1, [RED, WHITE, [0, 0, 132, 255]]);
}

#[test]
fn transparency_stays_in_the_png_and_is_white_in_the_bitmap() {
    let mut dib = header(124, (3, -1), 32, 3, 0);
    put(&mut dib, 40, &[0xFF_0000, 0xFF00, 0xFF, 0xFF00_0000]);
    // Blue, green, red: opaque, half of it, and nothing.
    dib.extend([0, 0, 255, 255, 0, 0, 0, 128, 9, 9, 9, 0]);
    let (png, hash) = read(Raw::from_dib(&dib)).unwrap();
    assert_eq!(pixels(&png).1, [RED, [0, 0, 0, 128], [0; 4]]);

    let picture = Picture::open(png.clone()).unwrap();
    assert_eq!(picture.png, png);
    let on_white = [RED, [127, 127, 127, 255], WHITE];
    let (from_dib, other) = read(Raw::from_dib(&picture.dib)).unwrap();
    assert_eq!(pixels(&from_dib).1, on_white);
    assert_ne!(hash, other);
    // Nobody can see the color of nothing.
    let same = [255, 0, 0, 255, 0, 0, 0, 128, 77, 0, 0, 0];
    let same = encode((3, 1), ColorType::Rgba, Compression::Fast, &same);
    assert_eq!(read(Raw::from_png(&same)).unwrap().1, hash);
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

/// Other programs make other bytes of the same picture.
#[test]
fn the_hash_is_that_of_the_pixels() {
    let gray: Vec<u8> = (0..200).collect();
    let rgb: Vec<u8> = gray.iter().flat_map(|g| [*g; 3]).collect();
    let rgba: Vec<u8> = gray.iter().flat_map(|g| [*g, *g, *g, 255]).collect();
    let hash = |size, color, compression, data: &[u8]| {
        let png = encode(size, color, compression, data);
        let (same, hash) = read(Raw::from_png(&png)).unwrap();
        assert!(same == png, "it is not sent as it is");
        hash
    };
    let size = (20, 10);
    let one = hash(size, ColorType::Rgb, Compression::NoCompression, &rgb);
    for (color, data) in [
        (ColorType::Grayscale, &gray),
        (ColorType::Rgb, &rgb),
        (ColorType::Rgba, &rgba),
    ] {
        assert_eq!(hash(size, color, Compression::High, data), one);
    }
    // The same pixels in another shape, and one that is a little different.
    assert_ne!(hash((10, 20), ColorType::Rgb, Compression::High, &rgb), one);
    let mut other = rgb;
    other[599] ^= 1;
    assert_ne!(hash(size, ColorType::Rgb, Compression::High, &other), one);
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

/// A chunk with its check.
fn chunk(name: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let named = [&name[..], data].concat();
    let mut crc = u32::MAX;
    for byte in &named {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = crc >> 1 ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
    }
    [
        &(data.len() as u32).to_be_bytes()[..],
        &named,
        &(!crc).to_be_bytes(),
    ]
    .concat()
}

/// A received PNG goes onto the clipboard as it is, so it has to be right to its end.
#[test]
fn a_png_is_checked_to_its_end() {
    let png = encode(SIZE, ColorType::Rgb, Compression::Fast, &[7; 18]);
    let (data, end) = png.split_at(png.len() - 12);
    let text = chunk(b"tEXt", b"Comment\0made here");
    let good = [data, &text, end].concat();
    assert_eq!(open(good.clone()), Ok(()));
    // Cut off after its picture data.
    for length in data.len()..good.len() {
        assert_eq!(open(good[..length].to_vec()), Err(Bad::Unreadable));
    }
    // Broken chunks there: a wrong check, of one that may be left out and of the last one.
    for at in [data.len() + text.len() - 1, good.len() - 1] {
        let mut bad = good.clone();
        bad[at] ^= 1;
        assert_eq!(open(bad), Err(Bad::Unreadable), "{at}");
    }
    // No last chunk, and more after it.
    assert_eq!(open([data, &text].concat()), Err(Bad::Unreadable));
    assert_eq!(
        open([&good[..], b"left over"].concat()),
        Err(Bad::Unreadable)
    );
}

/// The check at the end of the compressed data, in a small picture and in one that takes many steps.
#[test]
fn wrong_compressed_data_is_refused() {
    for (width, height) in [SIZE, (1000, 1000)] {
        let data = vec![7; (width * height * 3) as usize];
        let png = encode((width, height), ColorType::Rgb, Compression::Fast, &data);
        let start = png.windows(4).position(|name| name == b"IDAT").unwrap();
        let length = u32::from_be_bytes(*png[start - 4..].first_chunk().unwrap()) as usize;
        let mut compressed = png[start + 4..][..length].to_vec();
        compressed[length - 1] ^= 1;
        let bad = [
            &png[..start - 4],
            &chunk(b"IDAT", &compressed),
            &png[start + 8 + length..],
        ]
        .concat();
        assert_eq!(open(png), Ok(()));
        assert_eq!(open(bad), Err(Bad::Unreadable), "{width}");
    }
}

/// A short file that says it is huge, and one that holds far more than it says.
#[test]
fn a_bomb_costs_nothing() {
    let in_order = |order: u8, width: u32, height: u32, data: &[u8]| {
        let mut header = [width.to_be_bytes(), height.to_be_bytes()].concat();
        header.extend([8, 6, 0, 0, order]);
        let mut png = b"\x89PNG\r\n\x1A\n".to_vec();
        png.extend(chunk(b"IHDR", &header));
        png.extend(chunk(b"IDAT", data));
        png.extend(chunk(b"IEND", &[]));
        png
    };
    let file = |width, height, data: &[u8]| in_order(0, width, height, data);
    // The compressed part of a picture with 16 million equal pixels.
    let zeros = encode(
        (4096, 4096),
        ColorType::Grayscale,
        Compression::High,
        &vec![0; 1 << 24],
    );
    let start = zeros.windows(4).position(|name| name == b"IDAT").unwrap();
    let length = u32::from_be_bytes(*zeros[start - 4..].first_chunk().unwrap()) as usize;
    let data = &zeros[start + 4..][..length];
    assert!(data.len() < 100_000);

    assert_eq!(open(file(1 << 14, 1 << 13, data)), Err(Bad::TooLarge));
    assert_eq!(open(file(u32::MAX, u32::MAX, data)), Err(Bad::TooLarge));
    assert_eq!(open(file(1 << 30, 1 << 30, data)), Err(Bad::TooLarge));
    // One row of 256 MiB, which is not there.
    assert_eq!(open(file(1 << 26, 1, data)), Err(Bad::Unreadable));
    let small = Picture::open(file(2, 2, data)).unwrap();
    assert_eq!(small.dib.len(), 40 + 2 * 8);
    // With the rows in the other order that PNG has, for pictures that get clearer as they load.
    let hash = |png: Vec<u8>| read(Raw::from_png(&png)).unwrap().1;
    assert_eq!(hash(in_order(1, 9, 9, data)), hash(file(9, 9, data)));
    assert_eq!(
        open(in_order(1, 1 << 13, 1 << 13, data)),
        Err(Bad::Unreadable)
    );
}

/// Prints how long the largest usual pictures take:
/// `cargo test --release -p wr-connect-clipboard --test picture -- --ignored --nocapture`
#[test]
#[ignore = "only measures"]
fn how_long_it_takes() {
    use std::time::Instant;
    let (width, height) = (3840_u32, 2160_u32);
    let mut state = 1_u32;
    let mut random = move || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        state >> 24
    };
    // Lines of something like letters with soft edges, in windows of a few colors.
    let glyphs: Vec<u8> = (0..64 * 8 * 16)
        .map(|_| [0, 0, 0, 90, 200, 255][random() as usize % 6])
        .collect();
    let mut screen = Vec::new();
    for y in 0..height {
        for x in 0..width {
            let (column, line) = (x / 8, y / 20);
            let is_text = y % 20 < 16 && (column * 7 + line * 13) % 11 > 2 && x % 1920 > 300;
            let glyph = (column * 31 + line * 17 + column * line) % 64;
            let ink = glyphs[(glyph * 128 + y % 16 * 8 + x % 8) as usize];
            let back = if x % 1920 > 300 {
                250
            } else {
                40 + (y / 90 % 3 * 10) as u8
            };
            let shade = if is_text {
                back - (u32::from(ink) * 200 / 255) as u8
            } else {
                back
            };
            screen.extend([shade, shade, shade, 0]);
        }
    }
    // Soft shapes with the noise of a camera.
    let mut photo = Vec::new();
    for y in 0..height {
        for x in 0..width {
            let (x, y) = (x as f32, y as f32);
            for color in [310.0, 470.0, 730.0] {
                let soft = (x / color).sin() * (y / color * 1.3).cos() + (x * y / 9e5).sin() / 2.0;
                photo.push((128.0 + soft * 70.0) as u8 + (random() % 5) as u8);
            }
            photo.push(0);
        }
    }
    for (name, data) in [("screen", screen), ("photo", photo)] {
        let dib = [header(40, (width as i32, height as i32), 32, 0, 0), data].concat();
        let start = Instant::now();
        let Found::Picture(raw) = Raw::from_dib(&dib) else {
            panic!("not a picture");
        };
        let copied = start.elapsed();
        match raw.read() {
            Ok((png, _)) => {
                let encoded = start.elapsed();
                let length = png.len() as f64 / 1e6;
                Picture::open(png).unwrap();
                let opened = start.elapsed() - encoded;
                println!(
                    "{name}: {copied:?} to copy, {:?} to encode {length:.2} MB, {opened:?} to open",
                    encoded - copied
                );
            }
            Err(why) => println!("{name}: {why:?} after {:?}", start.elapsed()),
        }
    }
}
