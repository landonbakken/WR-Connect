//! Pictures: as PNG, which travels, and as the bitmap ("DIB") that every Windows program knows.
//!
//! All of it comes from other programs or from the other computer, so nothing in it is believed. The
//! size is checked before there is any memory for it, and almost every picture is read and written
//! one row at a time, so that nothing is there more often than needed. Still, this takes up to a few
//! seconds for the largest ones, so never do it on a thread that has to answer.
//!
//! The hash is one of the pixels, because every program makes other PNG bytes of the same picture.

use std::io::{self, Cursor, Write};

use png::{
    BitDepth, ColorType, DecodeOptions, Decoder, DeflateCompression, Encoder, EncodingError,
    Filter, Reader, Transformations,
};
use sha2::{Digest, Sha256};
use wr_connect_protocol::clipboard::{Kind, MAX_IMAGE_LEN};

use crate::{Found, Hash};

/// 67 megapixels, which take up to 256 MiB as a bitmap. That is enough for an 8K screen (33), four
/// 4K screens (33) and what almost all cameras make (up to 61).
pub const MAX_PIXELS: u64 = 64 * 1024 * 1024;

/// Of a 4K screen this makes half of what level 1 does, in 0.05 s more. The levels above it take
/// far longer for photos.
const COMPRESSION: DeflateCompression = DeflateCompression::Level(3);
const FILTER: Filter = Filter::Adaptive;

/// As it was on the clipboard. Only its header was looked at so far.
pub enum Raw {
    Png(Vec<u8>),
    Dib(Vec<u8>),
}

/// One from the other computer, as it goes onto the clipboard.
pub struct Picture {
    pub png: Vec<u8>,
    /// With 24 bits and without transparency. Programs disagree about what that means in a bitmap,
    /// so those that do not read PNG see the picture on white, like on paper.
    pub dib: Vec<u8>,
    /// Of the picture, and of what is in `dib`, because a program may put back only that.
    pub(crate) hashes: Vec<Hash>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Bad {
    /// Or this computer has too little memory for it.
    TooLarge,
    Unreadable,
}

impl Raw {
    /// Copies the PNG without what follows it, because memory of the clipboard is often longer.
    pub fn from_png(bytes: &[u8]) -> Found {
        match png_len(bytes) {
            None => Found::Nothing,
            Some(length) if length > MAX_IMAGE_LEN => Found::TooLarge(Kind::Image),
            Some(length) => {
                copy(&bytes[..length]).map_or_else(Bad::into, |png| Found::Picture(Self::Png(png)))
            }
        }
    }

    pub fn from_dib(bytes: &[u8]) -> Found {
        Dib::new(bytes)
            .and_then(|dib| copy(&bytes[..dib.end]))
            .map_or_else(Bad::into, |dib| Found::Picture(Self::Dib(dib)))
    }

    /// Makes the PNG to send. One that a program made stays as it is, so nothing of it is lost.
    /// Information inside the file, such as where a photo was taken, goes along to the owner's
    /// other computer.
    pub fn read(self) -> Result<(Vec<u8>, Hash), Bad> {
        match self {
            Self::Dib(bytes) => Dib::new(&bytes)?.encode(),
            Self::Png(bytes) => {
                let png = Png::new(&bytes)?;
                let mut hash = PixelHash::new(png.width, png.height);
                png.rows(|_, row| hash.add(row))?;
                Ok((bytes, hash.end()))
            }
        }
    }
}

impl From<Bad> for Found {
    fn from(bad: Bad) -> Self {
        match bad {
            Bad::TooLarge => Self::TooLarge(Kind::Image),
            Bad::Unreadable => Self::Nothing,
        }
    }
}

impl Picture {
    pub fn open(png: Vec<u8>) -> Result<Self, Bad> {
        const HEADER: usize = 40;
        let reader = Png::new(&png)?;
        // Some programs refuse a file that does not end where its last chunk does.
        if png_len(&png) != Some(png.len()) {
            return Err(Bad::Unreadable);
        }
        let (width, height) = (reader.width, reader.height);
        let stride = (width as usize * 3).next_multiple_of(4);
        let mut dib = zeros(HEADER + stride * height as usize)?;
        let (header, pixels) = dib.split_at_mut(HEADER);
        // The rows go from the bottom to the top, which every program understands.
        for (at, value) in [
            (0, HEADER as u32),
            (4, width),
            (8, height),
            // One plane, and 24 bits.
            (12, 1 | 24 << 16),
            (20, pixels.len() as u32),
        ] {
            header[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        let mut hash = PixelHash::new(width, height);
        let mut hash_on_white = PixelHash::new(width, height);
        let mut rest = reader.rows(|y, row| {
            hash.add(row);
            for pixel in row.as_chunks_mut::<4>().0 {
                let alpha = u32::from(pixel[3]);
                let on_white = |color| ((u32::from(color) * alpha + 127) / 255 + 255 - alpha) as u8;
                *pixel = pixel.map(on_white);
                pixel[3] = 255;
            }
            hash_on_white.add(row);
            let start = (height - 1 - y) as usize * stride;
            let to = pixels[start..].as_chunks_mut::<3>().0;
            for (to, [red, green, blue, _]) in to.iter_mut().zip(row.as_chunks().0) {
                *to = [*blue, *green, *red];
            }
        })?;
        // It goes onto the clipboard as it is, so what follows the rows has to be right too.
        rest.finish().map_err(|_| Bad::Unreadable)?;
        let hashes = vec![hash.end(), hash_on_white.end()];
        Ok(Self { png, dib, hashes })
    }
}

/// Fails if there is too little memory, instead of ending the program.
fn zeros(length: usize) -> Result<Vec<u8>, Bad> {
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(length).map_err(|_| Bad::TooLarge)?;
    bytes.resize(length, 0);
    Ok(bytes)
}

fn copy(from: &[u8]) -> Result<Vec<u8>, Bad> {
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(from.len())
        .map_err(|_| Bad::TooLarge)?;
    bytes.extend_from_slice(from);
    Ok(bytes)
}

fn check(width: u32, height: u32) -> Result<(), Bad> {
    match u64::from(width) * u64::from(height) {
        0 => Err(Bad::Unreadable),
        1..=MAX_PIXELS => Ok(()),
        _ => Err(Bad::TooLarge),
    }
}

/// Of rows with four bytes for each pixel: red, green, blue and how opaque it is.
struct PixelHash(Sha256);

impl PixelHash {
    fn new(width: u32, height: u32) -> Self {
        let mut hash = Sha256::new();
        hash.update(b"picture");
        hash.update(width.to_le_bytes());
        hash.update(height.to_le_bytes());
        Self(hash)
    }

    fn add(&mut self, row: &[u8]) {
        self.0.update(row);
    }

    fn end(self) -> Hash {
        self.0.finalize().into()
    }
}

/// Programs do not agree on the color of what cannot be seen.
fn visible([red, green, blue, alpha]: [u8; 4]) -> [u8; 4] {
    match alpha {
        0 => [0; 4],
        _ => [red, green, blue, alpha],
    }
}

/// Where the PNG in these bytes ends. `None` if there is no complete one.
fn png_len(bytes: &[u8]) -> Option<usize> {
    let mut at = 8;
    if !bytes.starts_with(b"\x89PNG\r\n\x1A\n") {
        return None;
    }
    loop {
        // Its length, its name, its contents and a check.
        let length = u32::from_be_bytes(*bytes.get(at..)?.first_chunk()?);
        let is_last = bytes.get(at + 4..)?.starts_with(b"IEND");
        at = at.checked_add(length as usize)?.checked_add(12)?;
        if is_last {
            return (at <= bytes.len()).then_some(at);
        }
    }
}

/// A PNG of an allowed size.
struct Png<'a> {
    decoder: Decoder<Cursor<&'a [u8]>>,
    width: u32,
    height: u32,
}

impl<'a> Png<'a> {
    fn new(bytes: &'a [u8]) -> Result<Self, Bad> {
        // Its own limit, 64 MiB, is only about single rows and what is not part of the picture.
        let mut options = DecodeOptions::default();
        // Both checks are off unless asked for.
        options.set_ignore_adler32(false);
        options.set_skip_ancillary_crc_failures(false);
        let mut decoder = Decoder::new_with_options(Cursor::new(bytes), options);
        decoder.set_transformations(Transformations::normalize_to_color8());
        decoder.set_ignore_text_chunk(true);
        decoder.set_ignore_iccp_chunk(true);
        let header = decoder.read_header_info().map_err(|_| Bad::Unreadable)?;
        let (width, height) = header.size();
        check(width, height)?;
        Ok(Self {
            decoder,
            width,
            height,
        })
    }

    /// Calls `each` with the number of each row and its pixels, from the top. It never reads more
    /// than belongs to the picture, whatever else is in there. Returns the reader, which has not
    /// looked at what follows.
    fn rows(self, mut each: impl FnMut(u32, &mut [u8])) -> Result<Reader<Cursor<&'a [u8]>>, Bad> {
        let mut reader = self.decoder.read_info().map_err(|_| Bad::Unreadable)?;
        let (color, _) = reader.output_color_type();
        let mut pixels = zeros(self.width as usize * 4)?;
        let mut each = |y, row: &[u8]| {
            let to = pixels.as_chunks_mut::<4>().0.iter_mut();
            let from = row.chunks_exact(color.samples());
            for (to, from) in to.zip(from) {
                *to = visible(match *from {
                    [gray] => [gray, gray, gray, 255],
                    [gray, alpha] => [gray, gray, gray, alpha],
                    [red, green, blue] => [red, green, blue, 255],
                    [red, green, blue, alpha] => [red, green, blue, alpha],
                    _ => [0; 4],
                });
            }
            each(y, &mut pixels);
        };
        if reader.info().interlaced {
            // The only kind that has to be there as a whole.
            let length = reader.output_buffer_size().ok_or(Bad::TooLarge)?;
            let mut frame = zeros(length)?;
            reader.next_frame(&mut frame).map_err(|_| Bad::Unreadable)?;
            let rows = frame.chunks_exact(self.width as usize * color.samples());
            (0..self.height).zip(rows).for_each(|(y, row)| each(y, row));
            return Ok(reader);
        }
        for y in 0..self.height {
            let row = reader.next_row().map_err(|_| Bad::Unreadable)?;
            each(y, row.ok_or(Bad::Unreadable)?.data());
        }
        Ok(reader)
    }
}

/// The bits of one color in a pixel.
#[derive(Clone, Copy)]
struct Mask {
    bits: u32,
    shift: u32,
    most: u32,
}

impl Mask {
    fn new(bits: u32) -> Self {
        let shift = bits.trailing_zeros() % 32;
        let most = (bits >> shift).max(1);
        Self { bits, shift, most }
    }

    /// From 0 to 255.
    fn of(self, pixel: u32) -> u8 {
        let value = (pixel & self.bits) >> self.shift;
        match self.most {
            255 => value as u8,
            most => ((u64::from(value) * 255 + u64::from(most) / 2) / u64::from(most)) as u8,
        }
    }
}

/// A bitmap of Windows: its header, sometimes masks or a table of colors, then the pixels.
struct Dib<'a> {
    width: u32,
    height: u32,
    from_top: bool,
    /// For each pixel.
    bits: usize,
    colors: &'a [u8],
    /// Red, green, blue and how opaque it is, if the header says that this is in there.
    masks: [Mask; 3],
    alpha: Option<Mask>,
    stride: usize,
    pixels: &'a [u8],
    /// Where they end.
    end: usize,
}

impl<'a> Dib<'a> {
    fn new(bytes: &'a [u8]) -> Result<Self, Bad> {
        const RGB: u32 = 0;
        const MASKS: u32 = 3;
        const MASKS_WITH_ALPHA: u32 = 6;
        let number = |at: usize| {
            let bytes = bytes.get(at..).and_then(|bytes| bytes.first_chunk());
            bytes.map(|bytes| u32::from_le_bytes(*bytes))
        };
        let number = |at| number(at).ok_or(Bad::Unreadable);
        let (header, height) = (number(0)?, number(8)? as i32);
        // Older headers, and compressed bitmaps, are not on anybody's clipboard any more.
        if !(40..=124).contains(&header) {
            return Err(Bad::Unreadable);
        }
        let (width, from_top, height) = (number(4)?, height < 0, height.unsigned_abs());
        let (bits, kind, colors) = ((number(12)? >> 16) as usize, number(16)?, number(32)?);
        check(width, height)?;
        // The masks follow the smallest header, and are part of the larger ones at the same place.
        let in_header = header as usize / 4 * 4;
        let (masks_end, masks) = match (kind, bits) {
            (RGB, 1 | 4 | 8) => (40, [0; 3]),
            (RGB, 16) => (40, [0x7C00, 0x03E0, 0x001F]),
            (RGB, 24 | 32) => (40, [0xFF_0000, 0xFF00, 0xFF]),
            (MASKS, 16 | 32) => (52, [number(40)?, number(44)?, number(48)?]),
            (MASKS_WITH_ALPHA, 16 | 32) => (56, [number(40)?, number(44)?, number(48)?]),
            _ => return Err(Bad::Unreadable),
        };
        let has_alpha = matches!(bits, 16 | 32) && in_header.max(masks_end) >= 56;
        let alpha = if has_alpha { number(52)? } else { 0 };
        let colors = match (bits, colors) {
            (1..=8, 0) => 1 << bits,
            (_, colors) => colors as usize,
        };
        let colors_at = (header as usize).max(masks_end);
        let stride = (width as usize * bits).div_ceil(32) * 4;
        let start = colors.checked_mul(4).and_then(|c| c.checked_add(colors_at));
        // Its size is at most four bytes for each of the pixels, which are not too many.
        let end = start.and_then(|start| start.checked_add(stride * height as usize));
        let (Some(start), Some(end)) = (start, end) else {
            return Err(Bad::Unreadable);
        };
        Ok(Self {
            width,
            height,
            from_top,
            bits,
            colors: bytes.get(colors_at..start).ok_or(Bad::Unreadable)?,
            masks: masks.map(Mask::new),
            alpha: (alpha != 0).then(|| Mask::new(alpha)),
            stride,
            pixels: bytes.get(start..end).ok_or(Bad::Unreadable)?,
            end,
        })
    }

    /// Whether this is true for how opaque any of the pixels is.
    fn any(&self, is: impl Fn(u8) -> bool) -> bool {
        self.alpha.is_some_and(|alpha| {
            let bytes = self.bits / 8;
            let mut rows = self.pixels.chunks_exact(self.stride);
            rows.any(|row| {
                let mut pixels = row[..self.width as usize * bytes].chunks_exact(bytes);
                pixels.any(|pixel| is(alpha.of(value(pixel))))
            })
        })
    }

    fn row(&self, y: u32, to: &mut [[u8; 4]]) {
        let from_start = match self.from_top {
            true => y,
            false => self.height - 1 - y,
        };
        let row = &self.pixels[from_start as usize * self.stride..][..self.stride];
        if self.bits <= 8 {
            for (x, to) in to.iter_mut().enumerate() {
                let at = x * self.bits;
                // The first pixel is in the highest bits.
                let index = row[at / 8] >> (8 - self.bits - at % 8) & (0xFF >> (8 - self.bits));
                let color = self.colors.as_chunks::<4>().0.get(usize::from(index));
                *to = color.map_or([0, 0, 0, 255], |c| [c[2], c[1], c[0], 255]);
            }
            return;
        }
        for (to, from) in to.iter_mut().zip(row.chunks_exact(self.bits / 8)) {
            let pixel = value(from);
            let [red, green, blue] = self.masks.map(|mask| mask.of(pixel));
            let alpha = self.alpha.map_or(255, |alpha| alpha.of(pixel));
            *to = visible([red, green, blue, alpha]);
        }
    }

    fn encode(mut self) -> Result<(Vec<u8>, Hash), Bad> {
        // Many programs say that there is transparency and leave all of it at zero.
        if !self.any(|alpha| alpha > 0) {
            self.alpha = None;
        }
        // Much smaller and faster without what says the same for every pixel.
        let is_opaque = !self.any(|alpha| alpha < 255);
        let mut png = Limited(Vec::new());
        let mut hash = PixelHash::new(self.width, self.height);
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(self.width as usize)
            .map_err(|_| Bad::TooLarge)?;
        pixels.resize(self.width as usize, [0; 4]);
        let mut write = || -> Result<(), EncodingError> {
            let mut encoder = Encoder::new(&mut png, self.width, self.height);
            encoder.set_depth(BitDepth::Eight);
            encoder.set_color(match is_opaque {
                true => ColorType::Rgb,
                false => ColorType::Rgba,
            });
            encoder.set_deflate_compression(COMPRESSION);
            encoder.set_filter(FILTER);
            let mut file = encoder.write_header()?;
            let mut writer = file.stream_writer()?;
            let mut without_alpha = Vec::new();
            for y in 0..self.height {
                self.row(y, &mut pixels);
                hash.add(pixels.as_flattened());
                if is_opaque {
                    without_alpha.clear();
                    without_alpha.extend(pixels.iter().flat_map(|[r, g, b, _]| [*r, *g, *b]));
                    writer.write_all(&without_alpha)?;
                } else {
                    writer.write_all(pixels.as_flattened())?;
                }
            }
            writer.finish()?;
            file.finish()
        };
        // Nothing but the limit can fail here.
        write().map_err(|_| Bad::TooLarge)?;
        Ok((png.0, hash.end()))
    }
}

/// Takes no more than may be sent, so that a picture that is too large costs neither time nor memory.
struct Limited(Vec<u8>);

impl Write for Limited {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.0.len() + bytes.len() > MAX_IMAGE_LEN {
            return Err(io::Error::other("too large"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Of up to four bytes.
fn value(pixel: &[u8]) -> u32 {
    let mut bytes = [0; 4];
    bytes[..pixel.len()].copy_from_slice(pixel);
    u32::from_le_bytes(bytes)
}
