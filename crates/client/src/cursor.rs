//! The host's cursor, which the client shows as its own mouse cursor so that it moves with no
//! network delay.
//!
//! Only the shape and whether it is hidden are used. The host's place for it is not: the cursor
//! stays under this computer's mouse even if a program on the host moves the host's pointer. In
//! game mouse mode it is the other way round, and `window` draws the shape at the host's place.
//!
//! Nothing here touches SDL; `window` does that.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use wr_connect_protocol::framing::Message;
use wr_connect_protocol::messages::{Cursor, CursorShape, Place};

/// The widest and tallest cursor that is made for this computer, in pixels. A large host cursor
/// in a large window is shrunk to this.
pub const MAX_BUILT: u32 = 512;

/// What the host has said about its cursor.
#[derive(Default)]
pub struct HostCursor {
    shape: Option<CursorShape>,
    hidden: bool,
    place: Option<Place>,
    /// Goes up when the shape changes.
    version: u64,
}

impl HostCursor {
    /// Takes one message. A broken one changes nothing.
    pub fn set(&mut self, cursor: &Cursor) -> Result<(), String> {
        cursor
            .check()
            .map_err(|e| format!("The host sent a broken cursor: {e}"))?;
        match cursor {
            Cursor::Shape(shape) if self.shape.as_ref() != Some(shape) => {
                self.shape = Some(shape.clone());
                self.version += 1;
            }
            Cursor::Shape(_) => {}
            Cursor::Place(place) => {
                self.hidden = place.is_none();
                self.place = *place;
            }
        }
        Ok(())
    }

    /// The last good shape.
    pub fn shape(&self) -> Option<&CursorShape> {
        self.shape.as_ref()
    }

    /// Where the host shows its cursor, on the picture that the shape is measured on. `None` if it
    /// shows none.
    pub fn place(&self) -> Option<Place> {
        self.place.filter(|_| self.choose(true) == Shown::Host)
    }

    /// Differs whenever `shape` does.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// What the mouse cursor should be. Away from the picture it is always the normal arrow.
    pub fn choose(&self, over_picture: bool) -> Shown {
        // A program can also hide the cursor by giving it a shape with nothing in it.
        let blank = |shape: &CursorShape| {
            shape
                .rgba
                .iter()
                .skip(3)
                .step_by(4)
                .all(|alpha| *alpha == 0)
        };
        match &self.shape {
            _ if !over_picture => Shown::Arrow,
            _ if self.hidden => Shown::Nothing,
            Some(shape) if blank(shape) => Shown::Nothing,
            Some(_) => Shown::Host,
            None => Shown::Arrow,
        }
    }
}

/// The mouse cursor on this computer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Shown {
    /// This computer's normal cursor.
    #[default]
    Arrow,
    Nothing,
    /// The host's shape.
    Host,
}

/// The size to make the cursor, `(width, height)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sizes {
    /// In window points, which is what SDL sizes cursors in.
    pub points: (u32, u32),
    /// In pixels, for a display where a point is several.
    pub pixels: (u32, u32),
}

/// Scales a shape as much as the picture is scaled: `picture` is the size that the shape belongs to
/// and `drawn` the picture's size in the window, in pixels. `window` and `output` are the window's size in points and in
/// pixels. No side of the result is nothing or more than `MAX_BUILT`.
pub fn sizes(
    shape: (u16, u16),
    picture: (u32, u32),
    drawn: (u32, u32),
    window: (u32, u32),
    output: (u32, u32),
) -> Sizes {
    // `value * to / from`, to the nearest whole number.
    let scale = |value: u64, to: u32, from: u32| {
        let from = u64::from(from.max(1));
        (value.saturating_mul(u64::from(to)) + from / 2) / from
    };
    let mut pixels = (
        scale(shape.0.into(), drawn.0, picture.0).max(1),
        scale(shape.1.into(), drawn.1, picture.1).max(1),
    );
    let longest = pixels.0.max(pixels.1);
    if longest > u64::from(MAX_BUILT) {
        let cap = |side: u64| (side * u64::from(MAX_BUILT) / longest).max(1);
        pixels = (cap(pixels.0), cap(pixels.1));
    }
    let pixels = (pixels.0 as u32, pixels.1 as u32);
    let points = |side: u32, window: u32, output: u32| {
        scale(side.into(), window, output).clamp(1, MAX_BUILT.into()) as u32
    };
    Sizes {
        points: (
            points(pixels.0, window.0, output.0),
            points(pixels.1, window.1, output.1),
        ),
        pixels,
    }
}

/// A cursor shape at the size it will be shown.
#[derive(Debug, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub hot_x: u32,
    pub hot_y: u32,
    /// Like `CursorShape::rgba`.
    pub rgba: Vec<u8>,
}

/// Resizes a shape that passes `check`. Each new pixel is the average of the part of the shape
/// that it covers, so edges stay sharp when enlarged and thin lines survive shrinking. `None`
/// if the shape is broken or the size is nothing or too large.
pub fn resize(shape: &CursorShape, width: u32, height: u32) -> Option<Image> {
    let sides = 1..=MAX_BUILT;
    if shape.check().is_err() || !sides.contains(&width) || !sides.contains(&height) {
        return None;
    }
    let (from_w, from_h) = (u64::from(shape.width), u64::from(shape.height));
    let (to_w, to_h) = (u64::from(width), u64::from(height));
    // Along one axis an old pixel is `to` units long and a new one `from`. This gives the old
    // pixels under a new one, with how many units of each it covers.
    let under = |at: u64, from: u64, to: u64| {
        let (start, end) = (at * from, (at + 1) * from);
        (start / to..end.div_ceil(to))
            .map(move |old| (old, end.min((old + 1) * to) - start.max(old * to)))
    };
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..to_h {
        for x in 0..to_w {
            // Colours count by their opacity, so clear pixels do not darken the edges.
            let (mut colour, mut alpha) = ([0u64; 3], 0u64);
            for (old_y, tall) in under(y, from_h, to_h) {
                for (old_x, wide) in under(x, from_w, to_w) {
                    let at = ((old_y * from_w + old_x) * 4) as usize;
                    let pixel = &shape.rgba[at..at + 4];
                    let weight = u64::from(pixel[3]) * tall * wide;
                    alpha += weight;
                    for (sum, value) in colour.iter_mut().zip(pixel) {
                        *sum += u64::from(*value) * weight;
                    }
                }
            }
            let area = from_w * from_h;
            rgba.extend(colour.map(|sum| (sum + alpha / 2).checked_div(alpha).unwrap_or(0) as u8));
            rgba.push(((alpha + area / 2) / area) as u8);
        }
    }
    // The middle of the pointing pixel, so it stays on it.
    let hot = |hot: u16, from: u64, to: u64| {
        ((u64::from(hot) * 2 + 1) * to / (2 * from)).min(to - 1) as u32
    };
    Some(Image {
        width,
        height,
        hot_x: hot(shape.hot_x, from_w, to_w),
        hot_y: hot(shape.hot_y, from_h, to_h),
        rgba,
    })
}

/// The newest of each kind of message that has not been taken.
#[derive(Default)]
struct Slot {
    shape: Option<Cursor>,
    place: Option<Cursor>,
    /// The receiver has been woken and has not looked yet.
    woken: bool,
}

fn lock(slot: &Mutex<Slot>) -> MutexGuard<'_, Slot> {
    slot.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The network thread's end of the slot.
#[derive(Clone)]
pub struct CursorSender {
    slot: Arc<Mutex<Slot>>,
    wake: Arc<dyn Fn() -> bool + Send + Sync>,
}

/// The window's end of the slot.
pub struct CursorReceiver {
    slot: Arc<Mutex<Slot>>,
}

/// A slot for the newest shape and place. `wake` is as for `window::slot`.
pub fn slot(wake: impl Fn() -> bool + Send + Sync + 'static) -> (CursorSender, CursorReceiver) {
    let slot = Arc::new(Mutex::new(Slot::default()));
    let sender = CursorSender {
        slot: slot.clone(),
        wake: Arc::new(wake),
    };
    (sender, CursorReceiver { slot })
}

impl CursorSender {
    /// Replaces a message of the same kind that has not been taken. A broken one is dropped, so
    /// it cannot push out a good one.
    pub fn send(&self, cursor: &Cursor) {
        if cursor.check().is_err() {
            return;
        }
        let copy = cursor.clone();
        let mut slot = lock(&self.slot);
        match cursor {
            Cursor::Shape(_) => slot.shape = Some(copy),
            Cursor::Place(_) => slot.place = Some(copy),
        }
        if !slot.woken {
            slot.woken = (self.wake)();
        }
    }
}

impl CursorReceiver {
    /// The waiting messages: at most a shape and a place.
    pub fn take(&mut self) -> impl Iterator<Item = Cursor> + use<> {
        let mut slot = lock(&self.slot);
        slot.woken = false;
        slot.shape.take().into_iter().chain(slot.place.take())
    }
}
