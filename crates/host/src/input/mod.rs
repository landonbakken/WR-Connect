//! Replays the client's keyboard and mouse input on this PC.
//!
//! `Replay` decides what to press and release, `keys` turns keys into Windows ones, and `windows`
//! hands the result to Windows. Nothing here logs input, and types that hold keys have no `Debug`.

pub mod keys;
mod replay;
#[cfg(windows)]
pub mod windows;

pub use replay::{RELEASE_AFTER, RETRY_AFTER, Replay};

use keys::WindowsKey;
use wr_connect_protocol::messages::Button;
use wr_connect_update::Outcome;

/// Something that is pressed and later released.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Press {
    Key(WindowsKey),
    Button(Button),
}

/// One thing to do on this PC.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Down(Press),
    Up(Press),
    /// A place on the primary monitor, on the same scale as `Input::MouseMove`.
    MoveTo {
        x: u16,
        y: u16,
    },
    /// So far to the right and down, as if by a real mouse.
    MoveBy {
        dx: i16,
        dy: i16,
    },
    /// In 120ths of a notch. Positive is up, away from the user.
    ScrollUp(i16),
    /// In 120ths of a notch. Positive is right.
    ScrollRight(i16),
}

pub trait Injector {
    /// Does one thing. An error means it did not happen.
    fn inject(&mut self, event: Event) -> Outcome<()>;
}
