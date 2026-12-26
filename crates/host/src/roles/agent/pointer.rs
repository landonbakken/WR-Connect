//! What the client needs to know about the mouse cursor, measured on the video picture.

use wr_connect_protocol::messages::{
    Cursor, CursorShape as SentShape, MAX_CURSOR, MAX_HEIGHT, MAX_WIDTH, Place,
};

use crate::video::convert::{MAX_SIZE, output_size};
use crate::video::cursor::{CursorPlace, CursorShape};

/// The cursor as Windows gives it, and what the client knows of it.
#[derive(Default)]
pub struct Pointer {
    shape: Option<CursorShape>,
    /// The same, at the picture's scale.
    sent: Option<SentShape>,
    place: Option<CursorPlace>,
    /// The size of the desktop, once it is known.
    size: Option<(u32, u32)>,
    told: Option<Cursor>,
}

impl Pointer {
    /// Takes note of what changed, and tells the client. `size` is the desktop's, or `None` while
    /// there is no picture.
    pub fn update(
        &mut self,
        shape: Option<CursorShape>,
        place: Option<CursorPlace>,
        size: Option<(u32, u32)>,
        mut tell: impl FnMut(Cursor),
    ) {
        let new_shape = shape.is_some() || (size.is_some() && size != self.size);
        self.shape = shape.or(self.shape.take());
        self.place = place.or(self.place);
        self.size = size.or(self.size);
        let Some(desktop) = self.size else {
            return;
        };
        let picture = output_size(desktop, MAX_SIZE);
        if let Some(shape) = &self.shape
            && (new_shape || self.sent.is_none())
        {
            // A huge cursor is made smaller still.
            let side = f64::from(shape.width.max(shape.height));
            let scale = f64::from(picture.0) / f64::from(desktop.0);
            let sent = shrink(shape, scale.min(f64::from(MAX_CURSOR) / side), picture);
            tell(Cursor::Shape(sent.clone()));
            self.sent = Some(sent);
        }
        if let Some(place) = self.place {
            let place = Cursor::Place(place.visible.then(|| self.corner(place, desktop, picture)));
            if self.told.as_ref() != Some(&place) {
                tell(place.clone());
                self.told = Some(place);
            }
        }
    }

    /// Where the sent shape's corner goes, so that its hot spot is exactly where Windows has it.
    fn corner(&self, place: CursorPlace, desktop: (u32, u32), picture: (u32, u32)) -> Place {
        let hot = self.shape.as_ref().map_or((0, 0), |s| (s.hot_x, s.hot_y));
        let sent = self.sent.as_ref().map_or((0, 0), |s| (s.hot_x, s.hot_y));
        let along = |at: i32, hot: u32, sent: u16, desktop: u32, picture: u32, most: i16| {
            let point = (i64::from(at) + i64::from(hot)) * i64::from(picture);
            let corner = point.div_euclid(desktop.max(1).into()) - i64::from(sent);
            corner.clamp(-i64::from(MAX_CURSOR), most.into()) as i16
        };
        Place {
            x: along(place.x, hot.0, sent.0, desktop.0, picture.0, MAX_WIDTH),
            y: along(place.y, hot.1, sent.1, desktop.1, picture.1, MAX_HEIGHT),
        }
    }
}

/// Makes a shape smaller. Each new pixel is the average of those it covers.
fn shrink(shape: &CursorShape, scale: f64, picture: (u32, u32)) -> SentShape {
    let side = |old: u32| ((f64::from(old) * scale).round() as u32).clamp(1, MAX_CURSOR.into());
    let (width, height) = (side(shape.width), side(shape.height));
    let covers = |new: u32, new_side: u32, old_side: u32| {
        let first = new * old_side / new_side;
        first..((new + 1) * old_side / new_side).max(first + 1)
    };
    let pixels = shape.rgba.as_chunks::<4>().0;
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            // Clear pixels have no say in the colour.
            let (mut colour, mut alpha, mut count) = ([0; 3], 0, 0);
            for old_y in covers(y, height, shape.height) {
                for old_x in covers(x, width, shape.width) {
                    let at = (old_y * shape.width + old_x) as usize;
                    let [r, g, b, a] = pixels[at].map(u32::from);
                    for (sum, part) in colour.iter_mut().zip([r, g, b]) {
                        *sum += part * a;
                    }
                    alpha += a;
                    count += 1;
                }
            }
            rgba.extend(colour.map(|sum| (sum / alpha.max(1)) as u8));
            rgba.push((alpha / count) as u8);
        }
    }
    let hot = |old: u32, side: u32| ((f64::from(old) * scale) as u32).min(side - 1) as u16;
    SentShape {
        width: width as u16,
        height: height as u16,
        hot_x: hot(shape.hot_x, width),
        hot_y: hot(shape.hot_y, height),
        picture: (picture.0 as u16, picture.1 as u16),
        rgba,
    }
}
