//! Copied files and folders. Copying sends an [`Offer`] with only names and sizes, as a
//! [`Clip`](crate::clipboard::Clip) of its own [`Kind`](crate::clipboard::Kind). The contents go when they
//! are pasted, as [`Transfer`]s between the other clips.
//!
//! The side that pastes asks for one file at a time, by its number in the offer and never by a path. The
//! other one sends no more than it was allowed to, so nothing queues up when the disk is slow, and other
//! clips never wait for it.
//!
//! Nothing here has `Debug`, because names are as private as what is in the files.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::clipboard::MAX_PIECE_LEN;
use crate::framing::{Error, Message};

/// The most files and folders in one offer.
pub const MAX_ENTRIES: usize = 10_000;
pub const MAX_OFFER_LEN: usize = 2 * 1024 * 1024;
/// The longest path in UTF-16 units. Windows has room for this one and a zero.
pub const MAX_PATH_LEN: usize = 259;
/// The most bytes of one file on their way, and what each transfer may send from the start.
pub const WINDOW: u32 = 2 * 1024 * 1024;
/// The most files on their way at once, in each direction.
pub const MAX_TRANSFERS: usize = 8;
/// The largest file, 1 PiB. All sizes of an offer together fit in 64 bits.
const MAX_SIZE: u64 = 1 << 50;
/// The end of the year 9999.
const MAX_TIME_MS: u64 = 253_402_300_799_999;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Below the folder where it is pasted, with `/` between the names.
    pub path: String,
    pub folder: bool,
    /// 0 for a folder.
    pub size: u64,
    /// When it was last changed, since 1970.
    pub modified_ms: Option<u64>,
}

/// Every folder comes before what is in it, and no two paths are the same, also if case does not count.
#[derive(PartialEq, Eq, Serialize, Deserialize)]
pub struct Offer {
    /// A new one for everything that is copied, also after a restart.
    pub id: u64,
    pub entries: Vec<Entry>,
}

impl Message for Offer {
    const LIMIT: usize = MAX_OFFER_LEN;

    fn check(&self) -> Result<(), Error> {
        let mut folders = HashSet::new();
        let mut paths = HashSet::new();
        let mut good = (1..=MAX_ENTRIES).contains(&self.entries.len());
        for entry in &self.entries {
            good = good
                && is_safe(&entry.path)
                && paths.insert(entry.path.to_lowercase())
                && entry.size <= if entry.folder { 0 } else { MAX_SIZE }
                && entry.modified_ms.is_none_or(|time| time <= MAX_TIME_MS)
                && entry
                    .path
                    .rsplit_once('/')
                    .is_none_or(|(parent, _)| folders.contains(parent));
            if entry.folder {
                folders.insert(entry.path.as_str());
            }
        }
        if good { Ok(()) } else { Err(Error::OutOfRange) }
    }
}

/// Whether this path stays in the folder where it is pasted, and names ordinary files on every system.
fn is_safe(path: &str) -> bool {
    path.encode_utf16().count() <= MAX_PATH_LEN && path.split('/').all(is_safe_name)
}

fn is_safe_name(name: &str) -> bool {
    // Windows ignores what follows the first dot, and spaces before it.
    let device = name.split('.').next().unwrap_or_default().trim_end();
    let device = device.to_uppercase();
    let is_numbered = |rest: &str| {
        let mut rest = rest.chars();
        rest.next().is_some_and(|c| "0123456789¹²³".contains(c)) && rest.next().is_none()
    };
    let is_device = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&device.as_str())
        || ["COM", "LPT"]
            .iter()
            .any(|port| device.strip_prefix(port).is_some_and(is_numbered));
    // The end also refuses `.` and `..`.
    !name.is_empty()
        && name.encode_utf16().count() <= 255
        && !name.ends_with(['.', ' '])
        && !name.contains(|c: char| c.is_control() || r#"<>:"/\|?*"#.contains(c))
        && !is_device
}

/// Why the other computer cannot send a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Why {
    /// Something else was copied there since.
    NotOffered,
    /// It was changed or removed since it was copied.
    Changed,
    Unreadable,
    /// Too many at once.
    Busy,
}

/// `id` is a number that the side that pastes gives to each file it asks for.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Transfer {
    /// From the side that pastes: send this file from here on, at first [`WINDOW`] bytes at most.
    Ask {
        id: u32,
        offer: u64,
        file: u32,
        from: u64,
    },
    /// So many bytes more may follow.
    More {
        id: u32,
        bytes: u32,
    },
    /// It is not wanted any more.
    Stop {
        id: u32,
    },
    /// From the side where it was copied. What belongs to nothing is ignored.
    Data {
        id: u32,
        bytes: Vec<u8>,
    },
    /// That was all, and the file did not change in the meantime.
    Done {
        id: u32,
    },
    Failed {
        id: u32,
        why: Why,
    },
}

impl Transfer {
    pub(crate) fn check(&self) -> Result<(), Error> {
        let good = match self {
            Self::Ask { from, .. } => *from <= MAX_SIZE,
            Self::More { bytes, .. } => (1..=WINDOW).contains(bytes),
            Self::Data { bytes, .. } => (1..=MAX_PIECE_LEN).contains(&bytes.len()),
            Self::Stop { .. } | Self::Done { .. } | Self::Failed { .. } => true,
        };
        if good { Ok(()) } else { Err(Error::OutOfRange) }
    }
}
