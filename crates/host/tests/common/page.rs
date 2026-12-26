//! A made-up page of ordinary text in Windows' own letters, taller than the screen, to scroll.

use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::Graphics::Gdi::*;
use windows::core::w;

pub struct Page {
    pub width: u32,
    /// Blue, green, red and nothing, rows from the top.
    pub pixels: Vec<u8>,
}

const WORDS: [&str; 24] = [
    "the",
    "window",
    "report",
    "of",
    "a",
    "quarterly",
    "meeting",
    "and",
    "value",
    "in",
    "table",
    "returns",
    "budget",
    "for",
    "each",
    "Item",
    "is",
    "42",
    "measured",
    "between",
    "Total",
    "at",
    "network",
    "17.5",
];

/// `seed` chooses the words, so that two pages have nothing in common.
pub fn page(width: u32, height: u32, seed: u32) -> Page {
    let mut pixels = vec![0; (width * height * 4) as usize];
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            // Negative: from the top.
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: plain calls on objects made here and freed once. The bitmap is as long as what is
    // copied out of it.
    unsafe {
        let context = CreateCompatibleDC(None);
        let mut bits = std::ptr::null_mut();
        let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
        let before = SelectObject(context, bitmap.into());
        let all = RECT {
            left: 0,
            top: 0,
            right: width as i32,
            bottom: height as i32,
        };
        FillRect(context, &all, HBRUSH(GetStockObject(WHITE_BRUSH).0));
        SetBkMode(context, TRANSPARENT);
        let font = |size: i32, bold: i32, name| {
            CreateFontW(
                -size,
                0,
                0,
                0,
                bold,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                ANTIALIASED_QUALITY,
                0,
                name,
            )
        };
        let fonts = [
            font(12, 400, w!("Segoe UI")),
            font(12, 400, w!("Consolas")),
            font(20, 700, w!("Segoe UI")),
        ];
        let mut random = seed.wrapping_mul(0x9E37_79B9) | 1;
        let mut next = |most: u32| {
            random ^= random << 13;
            random ^= random >> 17;
            random ^= random << 5;
            random % most
        };
        let (mut y, mut line) = (4, 0);
        while y < height as i32 {
            let kind = match line % 24 {
                0 => 2,
                1..14 => 0,
                _ => 1,
            };
            SelectObject(context, fonts[kind].into());
            let colours = [0x00_2020, 0x20_2020, 0x99_3300];
            SetTextColor(context, COLORREF(colours[next(3) as usize]));
            let mut text = String::new();
            while text.len() < 60 + next(260) as usize {
                text += WORDS[next(WORDS.len() as u32) as usize];
                text += if next(9) == 0 { ", " } else { " " };
            }
            let text: Vec<u16> = text.encode_utf16().collect();
            let _ = TextOutW(context, 24, y, &text);
            y += if kind == 2 { 32 } else { 18 };
            line += 1;
        }
        let _ = GdiFlush();
        let made = std::slice::from_raw_parts(bits.cast::<u8>(), pixels.len());
        pixels.copy_from_slice(made);
        SelectObject(context, before);
        for font in fonts {
            let _ = DeleteObject(font.into());
        }
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(context);
    }
    Page { width, pixels }
}

impl Page {
    /// The brightness that the encoder is given for a pixel.
    pub fn luma(&self, x: u32, y: u32) -> f64 {
        let at = ((y * self.width + x) * 4) as usize;
        let [b, g, r] = [0, 1, 2].map(|part| f64::from(self.pixels[at + part]));
        16.0 + 219.0 / 255.0 * (0.2126 * r + 0.7152 * g + 0.0722 * b)
    }

    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let at = ((y * self.width + x) * 4) as usize;
        self.pixels[at..at + 4].try_into().unwrap()
    }
}
