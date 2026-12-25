//! What the keeper remembers between starts, and its decisions about which version to run.
//!
//! Only the keeper writes this. The host may read it, for example to tell a client about a
//! rollback. NOT BUILT YET: every function here fails.
//!
//! How the keeper uses it:
//! 1. At service start, [`State::load`]. If the file is missing or damaged, [`State::recover`].
//! 2. Before every host start, [`State::next_start`], then [`State::save`], then start it.
//!    Saving first means a crash of the whole PC still counts as a failed start.
//! 3. [`State::healthy`] after [`crate::contract::HEALTHY_AFTER`], or after a stop that the
//!    keeper asked for. [`State::failed`] when the host crashes, hangs or is never ready.
//! 4. For an update, [`State::check_newer`] before downloading. Once its version folder is
//!    written and flushed, [`State::installed`], then save, then restart the host.

use crate::layout::Layout;
use crate::{Outcome, Version, not_built_yet};
use serde::{Deserialize, Serialize};
// Used once the reading and writing is written. Remove this line then.
use serde_json as _;
use std::path::Path;
use std::time::Duration;

/// The only state format this version understands. Any other counts as damaged.
pub const STATE_FORMAT: u32 = 1;

/// Wait between starts once both versions have failed.
pub const BOTH_FAILED_WAIT: Duration = Duration::from_secs(10 * 60);

/// Contents of `state.json`. Unknown fields are ignored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    /// Always [`STATE_FORMAT`].
    pub format: u32,
    /// The version to run.
    pub current: Version,
    /// The version to go back to, if one is still installed.
    pub previous: Option<Version>,
    /// Starts of `current` since it was last healthy, counted before each start.
    pub attempts: u32,
    /// Set when a version was given up on. Only something newer than it is accepted.
    pub rolled_back: Option<RolledBack>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RolledBack {
    pub version: Version,
    /// Plain English, short enough to show to the owner.
    pub reason: String,
}

/// The decision made by [`State::next_start`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NextStart {
    pub version: Version,
    /// Wait this long first, still checking for updates meanwhile.
    pub wait: Duration,
    /// True when this start switches to the other version, which should be logged.
    pub switched: bool,
}

impl State {
    /// Reads a saved state. `Ok(None)` if there is no file, an error if it is damaged.
    pub fn load(_file: &Path) -> Outcome<Option<State>> {
        not_built_yet("Reading the saved update state")
    }

    /// Builds a fresh state from the installed version folders whose recorded hash matches:
    /// the newest is current and the next one is previous. Fails if none is usable.
    pub fn recover(_layout: &Layout) -> Outcome<State> {
        not_built_yet("Finding the installed versions")
    }

    /// Writes and flushes a new file, then swaps it in, so a crash never leaves half a file.
    pub fn save(&self, _file: &Path) -> Outcome<()> {
        not_built_yet("Saving the update state")
    }

    /// Chooses the version to start and counts the attempt. After
    /// [`crate::contract::MAX_FAILURES`] failed attempts it goes back to the previous version
    /// and records why. If both have failed, it alternates them [`BOTH_FAILED_WAIT`] apart.
    pub fn next_start(&mut self) -> Outcome<NextStart> {
        not_built_yet("Choosing which version to start")
    }

    /// Clears the attempt count.
    pub fn healthy(&mut self) -> Outcome<()> {
        not_built_yet("Recording a healthy host")
    }

    /// Notes why the last start failed, for the rollback reason.
    pub fn failed(&mut self, _reason: &str) -> Outcome<()> {
        not_built_yet("Recording a failed host")
    }

    /// Succeeds only if `version` is newer than the current one and any rolled back one.
    /// Otherwise says why not.
    pub fn check_newer(&self, _version: Version) -> Outcome<()> {
        not_built_yet("Comparing versions")
    }

    /// Makes a newly written version current and the old current one previous.
    pub fn installed(&mut self, _version: Version) -> Outcome<()> {
        not_built_yet("Switching to the new version")
    }

    /// Forgets the rollback, so the version that failed may be tried again.
    /// For [`crate::contract::ToKeeper::Retry`].
    pub fn allow_retry(&mut self) -> Outcome<()> {
        not_built_yet("Allowing another try")
    }
}
