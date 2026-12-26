//! Fits the picture in the window, and maps mouse positions around the black bars.
//!
//! Sizes are `(width, height)`. A window has two: in points, which mouse positions use, and in
//! pixels, which are drawn. They differ on a display that SDL scales.

/// Where the picture is, in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// The largest rectangle with the picture's shape that fits in the area, in its middle.
/// `None` if either has no size.
pub fn fit(area: (u32, u32), picture: (u32, u32)) -> Option<Rect> {
    let [aw, ah, pw, ph] = [area.0, area.1, picture.0, picture.1].map(u64::from);
    if aw == 0 || ah == 0 || pw == 0 || ph == 0 {
        return None;
    }
    // The nearest whole number, but never nothing.
    let divide = |a: u64, b: u64| ((a + b / 2) / b).max(1) as u32;
    let (width, height) = if aw * ph <= ah * pw {
        (area.0, divide(aw * ph, pw))
    } else {
        (divide(ah * pw, ph), area.1)
    };
    Some(Rect {
        x: (area.0 - width) / 2,
        y: (area.1 - height) / 2,
        width,
        height,
    })
}

/// How far a position may be outside the picture, in pixels, and still count as on its edge.
/// It only absorbs rounding.
const SLACK: f64 = 0.001;

/// One window and picture size. Positions on the host's screen are 0 to 65535 on each axis,
/// where 0 is the first pixel of the picture and 65535 the last.
///
/// The host takes pixel `position * width / 65536`, rounded down, so every other pixel is given
/// the position of its middle, which cannot round into a neighbour.
#[derive(Clone, Copy, Debug)]
pub struct Letterbox {
    window: (u32, u32),
    pixels: (u32, u32),
    rect: Rect,
}

impl Letterbox {
    /// `None` if the window or the picture has no size.
    pub fn new(window: (u32, u32), pixels: (u32, u32), picture: (u32, u32)) -> Option<Self> {
        if window.0 == 0 || window.1 == 0 {
            return None;
        }
        Some(Self {
            window,
            pixels,
            rect: fit(pixels, picture)?,
        })
    }

    /// Where to draw the picture, in pixels.
    pub fn rect(&self) -> Rect {
        self.rect
    }

    /// The host position under a mouse position in points, or `None` in the black bars.
    pub fn to_host(&self, x: f32, y: f32) -> Option<(u16, u16)> {
        let (px, py) = self.to_pixels(x, y);
        let inside = |p: f64, start: u32, length: u32| {
            p >= f64::from(start) - SLACK && p < f64::from(start) + f64::from(length)
        };
        (inside(px, self.rect.x, self.rect.width) && inside(py, self.rect.y, self.rect.height))
            .then(|| self.to_host_clamped(x, y))
    }

    /// The same, but a position outside the picture gives the nearest edge. For a drag that
    /// leaves the picture.
    pub fn to_host_clamped(&self, x: f32, y: f32) -> (u16, u16) {
        let (px, py) = self.to_pixels(x, y);
        let along = |p: f64, start: u32, length: u32| {
            let last = u64::from(length.saturating_sub(1));
            let pixel = ((p - f64::from(start) + SLACK).floor().max(0.0) as u64).min(last);
            if pixel == 0 {
                0
            } else if pixel == last {
                u16::MAX
            } else {
                ((2 * pixel + 1) * 32768 / u64::from(length)) as u16
            }
        };
        (
            along(px, self.rect.x, self.rect.width),
            along(py, self.rect.y, self.rect.height),
        )
    }

    /// The mouse position in points that shows a host position.
    pub fn to_window(&self, host: (u16, u16)) -> (f32, f32) {
        let along = |value: u16, start: u32, length: u32, points: u32, pixels: u32| {
            let pixel =
                f64::from(start) + f64::from(value) / 65535.0 * f64::from(length.saturating_sub(1));
            (pixel * f64::from(points) / f64::from(pixels)) as f32
        };
        let rect = self.rect;
        (
            along(host.0, rect.x, rect.width, self.window.0, self.pixels.0),
            along(host.1, rect.y, rect.height, self.window.1, self.pixels.1),
        )
    }

    fn to_pixels(self, x: f32, y: f32) -> (f64, f64) {
        (
            f64::from(x) * f64::from(self.pixels.0) / f64::from(self.window.0),
            f64::from(y) * f64::from(self.pixels.1) / f64::from(self.window.1),
        )
    }
}
