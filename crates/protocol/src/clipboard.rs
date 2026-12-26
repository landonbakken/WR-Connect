//! How what was copied travels, the same in both directions: first what it is and how long, then its
//! bytes in pieces.
//!
//! The pieces are small, so that they never hold up anything that shares a pipe or a stream with
//! them. A new beginning takes the place of whatever is unfinished.

use serde::{Deserialize, Serialize};

use crate::framing::{Error, Message};

/// The most text, as UTF-8.
pub const MAX_TEXT_LEN: usize = 1024 * 1024;
/// With the largest one, a message still fits in the 4 KiB that the host's pipes allow.
pub const MAX_PIECE_LEN: usize = 4000;

/// No `Debug`, because it holds what somebody copied.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Clip {
    /// Text with this many bytes of UTF-8 follows.
    Text { length: u32 },
    /// The next bytes of what was begun. Those that belong to nothing are ignored.
    Piece(Vec<u8>),
    /// Something was copied that is too large to send.
    TooLarge,
    /// Something was copied that is not sent, so what was sent before may be gone there. It says
    /// nothing about what that was.
    Changed,
}

impl Message for Clip {
    const LIMIT: usize = MAX_PIECE_LEN + 16;

    fn check(&self) -> Result<(), Error> {
        let good = match self {
            Self::Text { length } => (1..=MAX_TEXT_LEN).contains(&(*length as usize)),
            Self::Piece(bytes) => (1..=MAX_PIECE_LEN).contains(&bytes.len()),
            Self::TooLarge | Self::Changed => true,
        };
        if good { Ok(()) } else { Err(Error::OutOfRange) }
    }
}
