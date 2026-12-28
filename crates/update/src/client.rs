//! What the Windows client's programs agree on: the starter, the setup program and the client. The
//! folders are in [`crate::layout::ClientLayout`].
//!
//! # Hard to change after the first install
//!
//! An update does not replace the starter, because a broken one could not be rolled back. Only a
//! setup program that the user starts replaces it. So the starter may be older than the client, or
//! newer after going back, and all of this must stay as it is:
//!
//! - The names `WR-Connect.exe`, `current.txt`, `trial.txt`, `refused.txt`, `setup.lock` and
//!   `versions\<version>\wr-connect-client.exe`, and what is in the three texts, each at most 100
//!   bytes. Who installs or removes something has `setup.lock` open alone meanwhile.
//! - The starter starts the version in `current.txt`, with all words that it got. Only
//!   `--uninstall` as the first word is for the starter itself.
//! - While `trial.txt` names the current version, that version is on trial. The client deletes the
//!   file once its window was drawn and it could look for an update, whatever came of that, at most
//!   [`START_WITHIN`] after its start. If it ends before
//!   that with another exit code than 0, or takes longer, that start failed. After [`MAX_TRIES`] the
//!   starter goes back.
//! - The starter also uninstalls, and deletes only what it knows. A name added later stays behind,
//!   and so does the folder that it is in:
//!   - Folders in `versions` that are named after a version, also with `.new` or `.old` after it.
//!     In each, the files that `contents.txt` lists: one `<SHA-256>  <name>` on each line, with two
//!     spaces, plain names without a path (`is_plain` in the setup's `package.rs`), and at most
//!     64 KiB in all. A client is open while Windows lets nobody write to its
//!     `wr-connect-client.exe` or, if it has one, its `wr-connect-guest.exe`.
//!   - `current.txt`, `trial.txt`, `refused.txt` and `tried.txt`, each also with `.new` after it,
//!     and `WR-Connect.exe.new`.
//!   - `update\WR-Connect-Setup.exe`, also with `.new` after it.
//!   - If the user wants that, in `%LOCALAPPDATA%\WR-Connect`: `client.txt`, `client.new`,
//!     `host.key`, `host.new-key`, `guest.lock` and the folders `Copied` and `guest`.
//!   - The shortcut `WR-Connect.lnk` in the user's Start menu, if it starts this starter, and the
//!     entry `WR-Connect` in Windows' list of apps for this user, which starts it with
//!     `--uninstall`.
//! - The old client writes `tried.txt` before it starts the new setup program, and that deletes it
//!   once it is done, also if installing failed.
//! - The old client starts the new setup program with [`UPDATE_WORD`] and then the words for the
//!   client, which begin with [`UPDATED_WORD`]. The setup program gives those to the starter. The new
//!   client reads what the old one wrote, or the other way round after going back, so
//!   [`CONNECT_WORD`] and [`ASK_KEY_WORD`] keep their meaning.
//!
//! # Going to a new version and back
//!
//! Power can fail after any step, and each file is replaced as a whole:
//! 1. Write the new version's folder. *The old version starts.*
//! 2. Write `trial.txt`. *It does not name the current version yet, so it means nothing.*
//! 3. Write `current.txt`. *The new version starts, on trial.*
//!
//! And back:
//! 1. Write `refused.txt`. *The new version is still current and has no tries left, so this is done
//!    again.*
//! 2. Write `current.txt`. *The old version starts.*
//! 3. Delete `trial.txt`. If it stays, it does not name the current version.

use crate::Version;
use std::fmt;
use std::str::FromStr;
use std::time::Duration;

/// Tells the setup program to install without questions, and then to start the client with the words
/// that follow.
pub const UPDATE_WORD: &str = "--update";

/// The client's first word after an update, also after one that failed: do not look for one again
/// before going on. The words that follow are as the user gave them, or one of the next two.
pub const UPDATED_WORD: &str = "--updated";
/// Connect from the window to the host that follows, with the saved key.
pub const CONNECT_WORD: &str = "--menu-connect";
/// Ask for the key of the host that follows, because it was typed and is not saved.
pub const ASK_KEY_WORD: &str = "--menu-ask-key";

/// How often the setup program of a version may end without a word before that version is left out.
/// Not once, because a power cut or signing out also does that, and is not the version's fault.
pub const MAX_CUT_OFF: u32 = 2;

/// What is in `tried.txt`: the version and the number, with a space between them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tried {
    pub version: Version,
    /// Counted before each start of its setup program.
    pub times: u32,
}

impl fmt::Display for Tried {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{} {}", self.version, self.times)
    }
}

impl FromStr for Tried {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let (version, times) = text.split_once(' ').ok_or("a part is missing")?;
        Ok(Self {
            version: version.parse()?,
            times: times.parse().map_err(|_| "the number is wrong")?,
        })
    }
}

/// How often a version on trial is started. More than once, because a virus scanner or a power cut
/// can stop a good one.
pub const MAX_TRIES: u32 = 3;
/// Long, because the first start of a new program is slow while it is scanned.
pub const START_WITHIN: Duration = Duration::from_secs(60);

/// What is in `trial.txt`: the two versions and the number, with a space between them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Trial {
    /// Has not shown yet that it starts.
    pub version: Version,
    /// The one to go back to.
    pub previous: Version,
    /// Counted before each start.
    pub tries: u32,
}

impl fmt::Display for Trial {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{} {} {}", self.version, self.previous, self.tries)
    }
}

impl FromStr for Trial {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let mut parts = text.split(' ');
        let mut next = || parts.next().ok_or("a part is missing");
        let trial = Self {
            version: next()?.parse()?,
            previous: next()?.parse()?,
            tries: next()?.parse().map_err(|_| "the number is wrong")?,
        };
        match parts.next() {
            None => Ok(trial),
            Some(_) => Err("there is too much".into()),
        }
    }
}
