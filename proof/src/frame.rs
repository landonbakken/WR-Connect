//! Picture and H.264 helpers that need no hardware.

use std::path::Path;

/// A pixel counts as visible when any colour is brighter than this.
const VISIBLE_LEVEL: u8 = 32;
/// Share of visible pixels below which a picture counts as black.
const VISIBLE_SHARE: f64 = 0.002;
/// Limited-range luma: black is 16.
const VISIBLE_LUMA: u8 = 40;

/// A picture with 4 bytes per pixel (blue, green, red, unused) and no row padding.
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

fn share(visible: usize, total: usize) -> f64 {
    if total == 0 {
        0.0
    } else {
        visible as f64 / total as f64
    }
}

impl Image {
    /// Copies out of a buffer whose rows may be padded. `None` if the buffer is too short.
    pub fn from_rows(width: u32, height: u32, stride: usize, data: &[u8]) -> Option<Self> {
        let row = width as usize * 4;
        if row == 0 || height == 0 || stride < row {
            return None;
        }
        let mut bgra = Vec::with_capacity(row * height as usize);
        for y in 0..height as usize {
            let start = y.checked_mul(stride)?;
            bgra.extend_from_slice(data.get(start..start + row)?);
        }
        Some(Self {
            width,
            height,
            bgra,
        })
    }

    /// Share of pixels that are not black, from 0 to 1.
    pub fn visible_share(&self) -> f64 {
        let pixels = self.bgra.as_chunks::<4>().0.iter();
        let total = pixels.len();
        share(
            pixels
                .filter(|p| p[..3].iter().any(|c| *c > VISIBLE_LEVEL))
                .count(),
            total,
        )
    }

    pub fn is_black(&self) -> bool {
        self.visible_share() < VISIBLE_SHARE
    }

    pub fn save_png(&self, path: &Path) -> Result<(), String> {
        let fail = |e: &dyn std::fmt::Display| format!("could not save {}: {e}", path.display());
        let rgb: Vec<u8> = self
            .bgra
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| [p[2], p[1], p[0]])
            .collect();
        let file = std::fs::File::create(path).map_err(|e| fail(&e))?;
        let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), self.width, self.height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().map_err(|e| fail(&e))?;
        writer.write_image_data(&rgb).map_err(|e| fail(&e))?;
        writer.finish().map_err(|e| fail(&e))
    }
}

/// True when the brightness plane of a video frame is black.
pub fn luma_is_black(luma: &[u8]) -> bool {
    share(
        luma.iter().filter(|y| **y > VISIBLE_LUMA).count(),
        luma.len(),
    ) < VISIBLE_SHARE
}

/// A moving test pattern in NV12, used when the screen cannot be captured.
pub fn pattern_nv12(width: usize, height: usize, step: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(width * height * 3 / 2);
    for y in 0..height {
        out.extend((0..width).map(|x| 40 + ((x + y + step * 16) % 180) as u8));
    }
    out.resize(width * height * 3 / 2, 128);
    out
}

/// Largest rectangle (left, top, width, height) with the source's shape that fits the target.
/// All values are even, as NV12 needs, and nothing is scaled up.
pub fn fit(source: (u32, u32), target: (u32, u32)) -> (u32, u32, u32, u32) {
    let (sw, sh) = (f64::from(source.0.max(1)), f64::from(source.1.max(1)));
    let scale = (f64::from(target.0) / sw)
        .min(f64::from(target.1) / sh)
        .min(1.0);
    let even = |v: f64, max: u32| ((v.round() as u32) & !1).clamp(2, max);
    let (w, h) = (even(sw * scale, target.0), even(sh * scale, target.1));
    (((target.0 - w) / 2) & !1, ((target.1 - h) / 2) & !1, w, h)
}

/// The SPS and PPS (with start codes) at the start of an H.264 stream, needed to write an MP4.
pub fn sequence_header(stream: &[u8]) -> Option<Vec<u8>> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 < stream.len() {
        if stream[i..i + 3] == [0, 0, 1] {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let (mut out, mut sps, mut pps) = (Vec::new(), false, false);
    for (n, &start) in starts.iter().enumerate() {
        let end = starts.get(n + 1).map_or(stream.len(), |next| next - 3);
        let kind = stream[start] & 0x1f;
        if !matches!(kind, 7 | 8) {
            continue;
        }
        sps |= kind == 7;
        pps |= kind == 8;
        let mut unit = &stream[start..end];
        while let [rest @ .., 0] = unit {
            unit = rest;
        }
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(unit);
    }
    (sps && pps).then_some(out)
}
