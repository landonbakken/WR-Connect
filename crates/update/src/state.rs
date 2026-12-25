//! What the keeper remembers between starts, and its decisions about which version to run.
//!
//! Only the keeper writes this. The host may read it, for example to tell a client about a
//! rollback. NOT BUILT YET: every function here fails.
//!
//! # How the keeper uses it
//!
//! 1. At service start, [`State::load`]. If the file is missing or damaged, [`State::recover`].
//!    If that finds no usable version, keep running: download the latest release, whatever its
//!    version, write its folder, and recover again.
//! 2. Before every host start, [`State::next_start`], then [`State::save`], then start it.
//!    Saving first means a crash of the whole PC still counts as a failed start. If saving
//!    fails, log it and start the host anyway. A program that is missing or does not match its
//!    recorded hash is not started, and counts as a failed start.
//! 3. While and after the host runs, exactly as [`crate::contract`] defines them:
//!    - [`State::healthy`] once it has run for [`crate::contract::HEALTHY_AFTER`] after `READY`
//!    - [`State::stopped`] after a clean stop
//!    - [`State::failed`] after a crash, a hang or no `READY` in time
//! 4. For an update, [`State::check_newer`] before downloading. Once its version folder is
//!    written and flushed (see [`crate::layout`]), [`State::installed`], then save, then restart
//!    the host. If saving fails, go on with the old state and do not restart.
//!
//! # Which version folders may be deleted
//!
//! The keeper deletes version folders at one moment only: after [`State::healthy`] has been
//! saved, while that host is still `current`. It then deletes every folder except `current` and
//! `previous`, each one's hash file first. As `current` has just been proven, the last proven
//! version is always kept, even if the state was rebuilt by a scan. Never delete to make room
//! for a download.

use crate::layout::Layout;
use crate::{Outcome, Version, not_built_yet};
use serde::{Deserialize, Serialize};
// Used once the reading and writing is written. Remove this line then.
use serde_json as _;
use std::time::Duration;

/// The only state format this version understands. Any other counts as damaged.
pub const STATE_FORMAT: u32 = 1;

/// A larger `state.json` counts as damaged. Stop reading as soon as this is passed.
pub const MAX_STATE_BYTES: u64 = 64 * 1024;

/// Longest [`Failure::reason`] in bytes.
pub const MAX_REASON_BYTES: usize = 500;

/// Wait before each start once every installed version has failed.
pub const BOTH_FAILED_WAIT: Duration = Duration::from_secs(10 * 60);

/// Contents of `state.json`. Unknown fields are ignored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    /// Always [`STATE_FORMAT`].
    pub format: u32,
    /// The version to run.
    pub current: Version,
    /// The other version to switch to when `current` keeps failing. `None` after a first
    /// install. Never the same as `current`.
    pub previous: Option<Version>,
    /// The last version that ran for [`crate::contract::HEALTHY_AFTER`]. `current` is proven
    /// when this equals it. Always `current`, `previous` or `None`. Set by
    /// [`State::healthy`], [`State::recover`] and a roll back in [`State::next_start`].
    pub proven: Option<Version>,
    /// Starts of `current` since it was last healthy or cleanly stopped, counted before each
    /// start.
    pub attempts: u32,
    /// Why a start last failed. Cleared once the host is healthy.
    pub last_failure: Option<Failure>,
    /// Set when a version was given up on. Only something newer than it is accepted.
    pub rolled_back: Option<Failure>,
}

/// A version that failed, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    pub version: Version,
    /// Plain English to show to the owner, at most [`MAX_REASON_BYTES`]. Longer text is cut
    /// between characters, not refused.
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
    /// Reads the saved state. `Ok(None)` if there is no file, an error if it is damaged.
    ///
    /// Also damaged: a file over [`MAX_STATE_BYTES`], fields that break the rules above, and a
    /// `current` whose program is missing or does not match its recorded hash. If only
    /// `previous` is missing or does not match, it is dropped (with `proven`, if equal).
    pub fn load(_layout: &Layout) -> Outcome<Option<State>> {
        not_built_yet("Reading the saved update state")
    }

    /// Builds a fresh state from the installed version folders whose recorded hash matches:
    /// the newest is `current` and the next one, if any, is `previous`. Fails if none is usable.
    ///
    /// `proven` is set to `previous`: which one was proven is no longer known, and an untested
    /// newest version must not push out the older one.
    pub fn recover(_layout: &Layout) -> Outcome<State> {
        not_built_yet("Finding the installed versions")
    }

    /// Writes and flushes a new file, then swaps it in, so a crash never leaves half a file.
    pub fn save(&self, _layout: &Layout) -> Outcome<()> {
        not_built_yet("Saving the update state")
    }

    /// Chooses the version to start and counts the attempt:
    /// - Fewer than [`crate::contract::MAX_FAILURES`] attempts: `current`, at once.
    /// - Otherwise, with no `previous`: `current` again, after [`BOTH_FAILED_WAIT`].
    /// - Otherwise, if `rolled_back` is neither `current` nor `previous`: roll back. Swap the
    ///   two, record the version given up on in `rolled_back`, start at once with `attempts` 1.
    ///   The reason is `last_failure` if it is about that version, or else that it did not keep
    ///   running.
    /// - Otherwise both have failed: swap the two and start after [`BOTH_FAILED_WAIT`]. Leave
    ///   `rolled_back` alone and `attempts` at the limit, so that the next start swaps again.
    ///
    /// If the version given up on by a roll back is `proven` and the newer of the two, `proven`
    /// becomes the older one, which was kept because it worked before. Otherwise `proven` never
    /// changes here. So 1.1 that worked for weeks and then broke is not kept in place of 1.0.
    pub fn next_start(&mut self) -> Outcome<NextStart> {
        not_built_yet("Choosing which version to start")
    }

    /// Records that `version` ran for [`crate::contract::HEALTHY_AFTER`]: it becomes `proven`,
    /// and `attempts`, `last_failure` and a `rolled_back` about it are cleared.
    ///
    /// Like [`State::stopped`] and [`State::failed`], does nothing if `version` is not
    /// `current`, because the old host still runs for a moment after [`State::installed`].
    pub fn healthy(&mut self, _version: Version) -> Outcome<()> {
        not_built_yet("Recording a healthy host")
    }

    /// Records a clean stop of `version`: clears `attempts` and nothing else. It proves nothing.
    pub fn stopped(&mut self, _version: Version) -> Outcome<()> {
        not_built_yet("Recording a clean stop")
    }

    /// Stores why `version` failed in `last_failure`. The attempt was already counted.
    pub fn failed(&mut self, _version: Version, _reason: &str) -> Outcome<()> {
        not_built_yet("Recording a failed host")
    }

    /// Succeeds only if `version` is newer than both `current` and `rolled_back`.
    /// Otherwise says why not.
    pub fn check_newer(&self, _version: Version) -> Outcome<()> {
        not_built_yet("Comparing versions")
    }

    /// Makes a newly written version `current` and clears `attempts`, `last_failure` and
    /// `rolled_back`.
    ///
    /// `previous` becomes `proven`, so an unproven `current` never replaces a proven version:
    /// with 1.0 proven and 1.1 crashing, installing 1.2 leaves 1.0 as `previous`. Only if
    /// nothing was ever proven does it become the old `current`, which is better than nothing.
    pub fn installed(&mut self, _version: Version) -> Outcome<()> {
        not_built_yet("Switching to the new version")
    }

    /// Clears `rolled_back` and nothing else, so [`State::check_newer`] accepts that version
    /// again if it is newer than `current`. For [`crate::contract::ToKeeper::Retry`].
    pub fn allow_retry(&mut self) -> Outcome<()> {
        not_built_yet("Allowing another try")
    }
}
