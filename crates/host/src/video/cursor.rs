//! The mouse cursor, which is sent apart from the picture so that the client can draw it.

use windows::Win32::Graphics::Dxgi::{
    DXGI_OUTDUPL_POINTER_SHAPE_INFO, DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR,
    DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR, DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME,
};

/// Larger than any cursor Windows makes, even with the largest accessibility size.
pub const MAX_SIDE: u32 = 512;

/// Where the cursor is on the captured desktop, in its own pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CursorPlace {
    /// False when an app hides the cursor, or it is on another monitor. The place then means
    /// nothing.
    pub visible: bool,
    /// The top left corner of the shape, not the point that clicks.
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CursorShape {
    pub width: u32,
    pub height: u32,
    /// The point of the shape that clicks.
    pub hot_x: u32,
    pub hot_y: u32,
    /// Red, green, blue and opacity for each pixel, rows from the top, without padding.
    pub rgba: Vec<u8>,
}

const CLEAR: [u8; 4] = [0, 0, 0, 0];
const BLACK: [u8; 4] = [0, 0, 0, 255];
const WHITE: [u8; 4] = [255, 255, 255, 255];

impl CursorShape {
    /// Reads the shape that Windows gives. `None` if it makes no sense.
    ///
    /// Some cursors, such as the usual text cursor, invert the screen below them. An ordinary
    /// image cannot do that, so those pixels become black with a white outline, which shows on
    /// any background.
    pub fn decode(info: &DXGI_OUTDUPL_POINTER_SHAPE_INFO, data: &[u8]) -> Option<Self> {
        let kind = i32::try_from(info.Type).ok()?;
        let one_bit = kind == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME.0;
        // A one-bit cursor holds two masks, one below the other.
        let height = if one_bit {
            info.Height / 2
        } else {
            info.Height
        };
        let sides = 1..=MAX_SIDE;
        if !sides.contains(&info.Width) || !sides.contains(&height) {
            return None;
        }
        let (w, h, pitch) = (info.Width as usize, height as usize, info.Pitch as usize);
        let row_size = if one_bit { w.div_ceil(8) } else { w * 4 };
        let row = |y: usize| {
            let start = y.checked_mul(pitch)?;
            data.get(start..start.checked_add(row_size)?)
        };
        let mut pixels = Vec::with_capacity(w * h);
        let mut inverts = vec![false; w * h];
        for y in 0..h {
            if one_bit {
                let (and, xor) = (row(y)?, row(y + h)?);
                for x in 0..w {
                    let bit = |mask: &[u8]| mask[x / 8] & (0x80 >> (x % 8)) != 0;
                    inverts[y * w + x] = bit(and) && bit(xor);
                    pixels.push(match (bit(and), bit(xor)) {
                        (false, false) => BLACK,
                        (false, true) => WHITE,
                        (true, _) => CLEAR,
                    });
                }
                continue;
            }
            for (x, &[b, g, r, a]) in row(y)?.as_chunks::<4>().0.iter().enumerate() {
                pixels.push(if kind == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR.0 {
                    [r, g, b, a]
                } else if kind != DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR.0 {
                    return None;
                } else if a == 0 {
                    [r, g, b, 255]
                } else {
                    inverts[y * w + x] = [r, g, b] != [0, 0, 0];
                    CLEAR
                });
            }
        }
        outline(&mut pixels, &inverts, w, h);
        Some(Self {
            width: info.Width,
            height,
            hot_x: info.HotSpot.x.clamp(0, info.Width as i32 - 1) as u32,
            hot_y: info.HotSpot.y.clamp(0, height as i32 - 1) as u32,
            rgba: pixels.into_flattened(),
        })
    }
}

/// Makes inverting pixels black, and the clear pixels around them white.
fn outline(pixels: &mut [[u8; 4]], inverts: &[bool], w: usize, h: usize) {
    for at in (0..w * h).filter(|at| inverts[*at]) {
        let (x, y) = (at % w, at / w);
        for near_y in y.saturating_sub(1)..(y + 2).min(h) {
            for near_x in x.saturating_sub(1)..(x + 2).min(w) {
                let near = near_y * w + near_x;
                if inverts[near] {
                    pixels[near] = BLACK;
                } else if pixels[near] == CLEAR {
                    pixels[near] = WHITE;
                }
            }
        }
    }
}
