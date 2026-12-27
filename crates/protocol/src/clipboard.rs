//! How what was copied travels, the same in both directions: first what it is and how long, then its
//! bytes in pieces.
//!
//! The pieces are small, so that they never hold up anything that shares a pipe or a stream with
//! them. A new beginning takes the place of whatever is unfinished.

use serde::{Deserialize, Serialize};

use crate::files::{MAX_OFFER_LEN, Transfer};
use crate::framing::{Error, Message};

/// The most text, as UTF-8.
pub const MAX_TEXT_LEN: usize = 1024 * 1024;
/// The most of a picture, as PNG.
pub const MAX_IMAGE_LEN: usize = 20 * 1024 * 1024;
/// With the largest one, a message still fits in the 4 KiB that the host's pipes allow.
pub const MAX_PIECE_LEN: usize = 4000;

/// What can be sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    /// UTF-8.
    Text,
    /// A PNG file.
    Image,
    /// The same of a picture that was taken of the screen, which the client also saves as a file.
    Screenshot,
    /// An [`Offer`](crate::files::Offer) as postcard, without what is in the files.
    Files,
}

impl Kind {
    /// The most bytes of it.
    pub fn most(self) -> usize {
        match self {
            Self::Text => MAX_TEXT_LEN,
            Self::Image | Self::Screenshot => MAX_IMAGE_LEN,
            Self::Files => MAX_OFFER_LEN,
        }
    }
}

/// No `Debug`, because it holds what somebody copied.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Clip {
    /// This many bytes of it follow.
    Begin { kind: Kind, length: u32 },
    /// The next bytes of what was begun. Those that belong to nothing are ignored.
    Piece(Vec<u8>),
    /// Something was copied that is too large to send, or files that cannot be sent.
    TooLarge(Kind),
    /// Something was copied that is not sent, so what was sent before may be gone there. It says
    /// nothing about what that was.
    Changed,
    /// About what is in copied files. It may come between the pieces of anything else.
    File(Transfer),
}

impl Message for Clip {
    const LIMIT: usize = MAX_PIECE_LEN + 16;

    fn check(&self) -> Result<(), Error> {
        let good = match self {
            Self::Begin { kind, length } => (1..=kind.most()).contains(&(*length as usize)),
            Self::Piece(bytes) => (1..=MAX_PIECE_LEN).contains(&bytes.len()),
            Self::TooLarge(_) | Self::Changed => true,
            Self::File(transfer) => return transfer.check(),
        };
        if good { Ok(()) } else { Err(Error::OutOfRange) }
    }
}
