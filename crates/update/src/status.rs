//! What the host tells clients about its own update.
//!
//! The keeper tells the host nothing, so the host reads the keeper's files: `state.json` for a
//! version that was rolled back, and the end of `keeper.log` for how the last check went. An
//! installed keeper stays when the host is updated, so [`CheckResult::read`] must go on
//! understanding the lines of every released keeper. They were the same from 0.1.0 to 0.1.6. A line
//! that it does not know is left out, and then clients hear only that the host is looking.

use crate::Version;
use crate::state::{Failure, MAX_REASON_BYTES};
use serde::{Deserialize, Serialize};

/// In [`crate::layout::Layout::logs_folder`].
pub const KEEPER_LOG_FILE: &str = "keeper.log";
/// In the program folder, only while the keeper downloads and checks a new version.
pub const DOWNLOAD_FILE: &str = "wr-connect-host.exe.new";
/// The time in front of each line of the keeper's log, `2026-01-31 12:00:00 `.
const TIME_BYTES: usize = 20;

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateStatus {
    /// The version that was given up on, if any.
    pub rolled_back: Option<Failure>,
    pub check: CheckResult,
}

/// How the keeper's last check for an update went. It can be from before a client asked, because the
/// keeper does not say when a check begins, or that it ended like the one before.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CheckResult {
    /// Not known, or it was followed by an update.
    #[default]
    Unknown,
    /// There is a newer version, which is being downloaded or checked now.
    Installing,
    /// The newest release is not newer than the host, or is the one that was given up on.
    Nothing,
    /// Why, in plain English, at most [`MAX_REASON_BYTES`].
    Failed(String),
}

impl CheckResult {
    /// The newest result in the end of the keeper's log. The first and the last line may be cut off,
    /// and do not count then.
    pub fn newest(log: &[u8]) -> Option<Self> {
        let end = log.iter().rposition(|byte| *byte == b'\n')?;
        let mut lines = log[..end].rsplit(|byte| *byte == b'\n');
        lines.find_map(|line| {
            let line = String::from_utf8_lossy(line);
            Self::read(line.trim_end().get(TIME_BYTES..)?)
        })
    }

    /// `None` for a line about something else.
    pub fn read(text: &str) -> Option<Self> {
        if let Some(why) = text.strip_prefix("No update to install. ") {
            return Some(match why {
                "Updates are turned off." => Self::Failed(why.into()),
                _ => Self::Nothing,
            });
        }
        if let Some(why) = text.strip_prefix("The update check failed. ") {
            return Some(Self::Failed(plain(why)));
        }
        let version = |text: &str| text.parse::<Version>().ok();
        if let Some(rest) = text.strip_prefix("Version ")
            && let Some((number, _)) = rest.split_once(" was not installed. ")
            && version(number).is_some()
        {
            return Some(Self::Failed(plain(text)));
        }
        ["Downloaded version ", "Installed version "]
            .iter()
            .find_map(|start| text.strip_prefix(start))
            .and_then(|rest| version(rest.strip_suffix('.')?))
            .map(|_| Self::Unknown)
    }
}

/// A reason as a client may see it: without the paths of files on this PC, and not too long.
pub fn plain(reason: &str) -> String {
    let mut text = String::new();
    let mut rest = reason;
    while let Some(slash) = rest.find('\\') {
        // From the drive, as in `C:\`, or else from the start of the word.
        let start = match rest[..slash].strip_suffix(':') {
            Some(drive) => drive
                .char_indices()
                .next_back()
                .map_or(0, |(letter, _)| letter),
            None => rest[..slash]
                .char_indices()
                .rfind(|(_, letter)| letter.is_whitespace())
                .map_or(0, |(at, space)| at + space.len_utf8()),
        };
        // Folders can have spaces in their names, so it goes on to the word after the last `\`.
        let last = rest.rfind('\\').unwrap_or(slash);
        let end = rest[last..]
            .find(|c: char| c.is_whitespace() || ":,;)\"'".contains(c))
            .map_or(rest.len(), |length| last + length);
        text.push_str(&rest[..start]);
        text.push_str("a file");
        rest = &rest[end..];
    }
    text.push_str(rest);
    text.truncate(text.floor_char_boundary(MAX_REASON_BYTES));
    text
}
