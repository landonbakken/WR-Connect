//! The input, control and cursor messages, and the client's queue of input waiting to be sent.
//!
//! Types that hold keys or keystrokes have no `Debug`, so they cannot end up in a log.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

use crate::framing::{Error, Message};

/// The keyboard usages accepted, from the USB HID keyboard page (0x07). SDL scancodes are the
/// same numbers.
pub const FIRST_KEY: u8 = 0x04;
pub const LAST_KEY: u8 = 0xE7;
/// The most keys a heartbeat names.
pub const MAX_HELD_KEYS: usize = 32;
/// The most one scroll message moves, either way. One notch of a wheel is 120.
pub const MAX_SCROLL: i16 = 120 * 100;
/// The most one message moves the mouse in game mode, either way, in the mouse's own steps.
pub const MAX_MOTION: i16 = 10_000;
/// The limit until the client asks for another, in kilobits each second.
pub const FIRST_LIMIT_KBPS: u32 = 15_000;
/// The least video on a slow connection. With less, a picture of text takes too long to be of use.
pub const MIN_VIDEO_KBPS: u32 = 300;
/// The range of the video bitrate limit, in kilobits each second.
pub const MIN_BITRATE_KBPS: u32 = 2_000;
pub const MAX_BITRATE_KBPS: u32 = 40_000;
/// The longest a time in the statistics can be, in microseconds.
pub const MAX_STAT_US: u32 = 10_000_000;
/// The most packets that one statistics message counts.
pub const MAX_STAT_PACKETS: u32 = 1_000_000;
/// The widest and tallest cursor shape, in pixels.
pub const MAX_CURSOR: u16 = 256;
/// The largest video picture, which the cursor's place is measured on.
pub const MAX_WIDTH: i16 = 1920;
pub const MAX_HEIGHT: i16 = 1080;

fn in_range(ok: bool) -> Result<(), Error> {
    if ok { Ok(()) } else { Err(Error::OutOfRange) }
}

/// Whether the host can aim for this much video.
pub fn check_target(kbps: u32) -> Result<(), Error> {
    in_range((MIN_VIDEO_KBPS..=MAX_BITRATE_KBPS).contains(&kbps))
}

/// A key by its position on the keyboard. The host's layout decides the character.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Key {
    /// A usage from the keyboard page. Volume and mute are on it too.
    Board(u8),
    /// The media keys, which HID keeps on another page.
    PlayPause,
    Stop,
    NextTrack,
    PreviousTrack,
}

impl Key {
    pub fn check(self) -> Result<(), Error> {
        match self {
            Self::Board(usage) => in_range((FIRST_KEY..=LAST_KEY).contains(&usage)),
            _ => Ok(()),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Button {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

/// What the client sends on the input stream.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Input {
    Key {
        key: Key,
        down: bool,
    },
    /// A place on the host's picture: 0 is the left or top edge, 65535 the right or bottom one.
    MouseMove {
        x: u16,
        y: u16,
    },
    /// How far the mouse went, in its own steps, for game mode. Positive is right and down.
    MouseMotion {
        dx: i16,
        dy: i16,
    },
    Button {
        button: Button,
        down: bool,
    },
    /// In 120ths of a notch. Positive is right and up (away from the user).
    Scroll {
        x: i16,
        y: i16,
    },
    ReleaseAll,
    /// Sent all the time, with everything that is held right now.
    Heartbeat {
        keys: Vec<Key>,
        buttons: Vec<Button>,
    },
}

impl Message for Input {
    const LIMIT: usize = 1024;

    fn check(&self) -> Result<(), Error> {
        match self {
            Self::Key { key, .. } => key.check(),
            Self::Scroll { x, y } => {
                let range = -MAX_SCROLL..=MAX_SCROLL;
                in_range(range.contains(x) && range.contains(y))
            }
            Self::MouseMotion { dx, dy } => {
                let range = -MAX_MOTION..=MAX_MOTION;
                in_range(range.contains(dx) && range.contains(dy))
            }
            Self::Heartbeat { keys, buttons } => {
                // There are five buttons, so a longer list repeats one.
                in_range(keys.len() <= MAX_HELD_KEYS && buttons.len() <= 5)?;
                keys.iter().try_for_each(|key| key.check())
            }
            Self::MouseMove { .. } | Self::Button { .. } | Self::ReleaseAll => Ok(()),
        }
    }
}

/// The most characters in the name of a computer's user.
const MAX_NAME: usize = 32;

/// A user's name as it may be sent and shown: letters, digits, spaces and `.-_'`, so that it
/// cannot break a line or turn the text around. "Someone" if nothing is left.
pub fn clean_name(name: &str) -> String {
    let kept: String = name
        .chars()
        .filter(|c| c.is_alphanumeric() || " .-_'".contains(*c))
        .collect();
    let joined = kept.split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = joined.chars().take(MAX_NAME).collect();
    match short.trim_end() {
        "" => "Someone".into(),
        name => name.into(),
    }
}

/// A received name must be one that its sender has cleaned.
fn check_name(name: &str) -> Result<(), Error> {
    in_range(clean_name(name) == name)
}

/// The first message on the control stream, from the client. Only then does the client count as
/// connected, if the host answers with [`Welcome::Started`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opening {
    /// Disconnect another computer if one is connected. Only when the owner has agreed.
    pub take_over: bool,
    /// Who uses the client, as its computer says. Only to be shown, never to decide anything.
    pub name: String,
}

impl Message for Opening {
    const LIMIT: usize = 160;

    fn check(&self) -> Result<(), Error> {
        check_name(&self.name)
    }
}

/// The host's answer to [`Opening`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Welcome {
    Started,
    /// Another computer is connected. Nothing follows. To take over, connect again.
    InUse {
        /// Of whoever is connected.
        name: String,
    },
}

impl Message for Welcome {
    const LIMIT: usize = 160;

    fn check(&self) -> Result<(), Error> {
        match self {
            Self::Started => Ok(()),
            Self::InUse { name } => check_name(name),
        }
    }
}

/// What the client sends on the control stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientControl {
    Settings {
        /// The most video to send, in kilobits each second.
        bitrate_kbps: u32,
    },
    KeyframeRequest,
    /// Lock the host's screen. The session goes on.
    LockHost,
}

impl Message for ClientControl {
    const LIMIT: usize = 4 * 1024;

    fn check(&self) -> Result<(), Error> {
        match self {
            Self::Settings { bitrate_kbps } => {
                in_range((MIN_BITRATE_KBPS..=MAX_BITRATE_KBPS).contains(bitrate_kbps))
            }
            Self::KeyframeRequest | Self::LockHost => Ok(()),
        }
    }
}

/// What the host sends on the control stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum HostControl {
    /// Sent all the time, so a still screen is not taken for a dead connection.
    Heartbeat {
        /// The newest video frame sent, if any has been.
        last_frame: Option<u32>,
    },
    /// What only the host knows. Sent about once a second.
    Stats {
        /// How long a frame takes to encode, in microseconds. `None` before the first one.
        encode_us: Option<u32>,
        /// How many packets the host sent since the message before.
        sent: u32,
        /// How many packets it found to be lost in that time. They may be older ones.
        lost: u32,
    },
    /// How much video the host aims for now, in kilobits each second. It is less than the limit
    /// while the connection cannot carry that.
    Target { kbps: u32 },
    /// The last message: another computer took over. Do not connect again without being asked.
    TakenOver {
        /// Of whoever did.
        name: String,
    },
}

impl Message for HostControl {
    const LIMIT: usize = 4 * 1024;

    fn check(&self) -> Result<(), Error> {
        match self {
            Self::Heartbeat { .. } => Ok(()),
            Self::TakenOver { name } => check_name(name),
            Self::Stats {
                encode_us,
                sent,
                lost,
            } => in_range(
                encode_us.is_none_or(|us| us <= MAX_STAT_US)
                    && *sent <= MAX_STAT_PACKETS
                    && *lost <= MAX_STAT_PACKETS,
            ),
            Self::Target { kbps } => check_target(*kbps),
        }
    }
}

/// What the host sends on the cursor stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Cursor {
    Shape(CursorShape),
    /// Where the top-left corner of the shape is (not the hot spot), in pixels of the video
    /// picture. `None` while the cursor is hidden.
    Place(Option<Place>),
}

impl Message for Cursor {
    const LIMIT: usize = 300 * 1024;

    fn check(&self) -> Result<(), Error> {
        match self {
            Self::Shape(shape) => shape.check(),
            Self::Place(place) => place.map_or(Ok(()), Place::check),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CursorShape {
    pub width: u16,
    pub height: u16,
    /// The pixel of the shape that points, counted from its top-left corner.
    pub hot_x: u16,
    pub hot_y: u16,
    /// The size of the picture that this is measured on. The video may be smaller for a while.
    pub picture: (u16, u16),
    /// Rows from the top, four bytes a pixel: red, green, blue, alpha.
    pub rgba: Vec<u8>,
}

impl CursorShape {
    pub fn check(&self) -> Result<(), Error> {
        let sides = 1..=MAX_CURSOR;
        in_range(sides.contains(&self.width) && sides.contains(&self.height))?;
        in_range(self.hot_x < self.width && self.hot_y < self.height)?;
        in_range(self.picture.0 > 0 && self.picture.1 > 0)?;
        in_range(self.rgba.len() == usize::from(self.width) * usize::from(self.height) * 4)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    pub x: i16,
    pub y: i16,
}

impl Place {
    /// The corner can be left of or above the picture, by up to the size of a shape.
    pub fn check(self) -> Result<(), Error> {
        let low = -(MAX_CURSOR as i16);
        in_range((low..=MAX_WIDTH).contains(&self.x) && (low..=MAX_HEIGHT).contains(&self.y))
    }
}

/// The most input that waits to be sent.
pub const INPUT_QUEUE: usize = 256;

/// The client's input that has not been written to the stream yet, oldest first.
///
/// A mouse move replaces a move that is last in line, so a slow link gets the newest place and no
/// move ever passes a key, button, scroll or release-all. A motion is added to one that is last in
/// line, for the same reasons.
///
/// The queue only fills if the link has stalled. Then everything waiting is thrown away and a
/// release-all goes first, so a release that was thrown away cannot leave anything stuck. The
/// newest mouse place and the sum of the motions are kept, so later clicks land where they should,
/// and the next heartbeat presses again whatever is still held.
#[derive(Default)]
pub struct InputQueue {
    waiting: VecDeque<Input>,
}

impl InputQueue {
    pub fn push(&mut self, input: Input) {
        if self.merge(&input) {
            return;
        }
        if self.waiting.len() >= INPUT_QUEUE {
            self.shorten();
            if self.merge(&input) {
                return;
            }
        }
        self.waiting.push_back(input);
    }

    /// Whether the last in line could take it in.
    fn merge(&mut self, input: &Input) -> bool {
        match (self.waiting.back_mut(), input) {
            (Some(last @ Input::MouseMove { .. }), Input::MouseMove { .. }) => {
                *last = input.clone();
                true
            }
            (Some(Input::MouseMotion { dx, dy }), Input::MouseMotion { dx: x, dy: y }) => {
                let sum = (dx.saturating_add(*x), dy.saturating_add(*y));
                let range = -MAX_MOTION..=MAX_MOTION;
                // What is too much for one message begins another.
                let fits = range.contains(&sum.0) && range.contains(&sum.1);
                if fits {
                    (*dx, *dy) = sum;
                }
                fits
            }
            _ => false,
        }
    }

    /// Leaves a release-all, and where the mouse went.
    fn shorten(&mut self) {
        let (mut place, mut motion) = (None, (0i32, 0i32));
        for input in self.waiting.drain(..) {
            match input {
                Input::MouseMove { .. } => (place, motion) = (Some(input), (0, 0)),
                Input::MouseMotion { dx, dy } => {
                    motion = (motion.0 + i32::from(dx), motion.1 + i32::from(dy));
                }
                _ => {}
            }
        }
        self.waiting.push_back(Input::ReleaseAll);
        self.waiting.extend(place);
        if motion != (0, 0) {
            let most = i32::from(MAX_MOTION);
            let limited = |sum: i32| sum.clamp(-most, most) as i16;
            self.waiting.push_back(Input::MouseMotion {
                dx: limited(motion.0),
                dy: limited(motion.1),
            });
        }
    }

    /// The next input to send.
    pub fn pop(&mut self) -> Option<Input> {
        self.waiting.pop_front()
    }
}
