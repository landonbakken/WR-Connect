//! What the keeper remembers between starts, and its decisions about which version to run.
//!
//! Only the keeper writes this. The host may read it, for example to tell a client about a
//! rollback.
//!
//! # How the keeper uses it
//!
//! 1. At service start, [`State::load`]. If the file is missing or damaged, [`State::recover`].
//!    If that finds no usable version, keep running: download the latest release, whatever its
//!    version, write its folder, and recover again.
//! 2. Before every host start, [`State::next_start`], then [`State::save`], then start it.
//!    Saving first means a crash of the whole PC still counts as a failed start. If saving
//!    fails, log it and start the host anyway. A program that fails
//!    [`crate::installed::check_program`] is not started, and counts as a failed start.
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
//! saved, while that host is still `current`. [`State::delete_old_versions`] then deletes every folder except `current` and
//! `previous`, each one's hash file first. As `current` has just been proven, the last proven
//! version is always kept, even if the state was rebuilt by a scan. Never delete to make room
//! for a download.

use crate::contract::MAX_FAILURES;
use crate::installed::{check_program, usable_versions, version_folders};
use crate::layout::Layout;
use crate::{Outcome, Version};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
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

impl Failure {
    fn new(version: Version, reason: &str) -> Self {
        let end = reason.floor_char_boundary(MAX_REASON_BYTES);
        Self {
            version,
            reason: reason[..end].into(),
        }
    }
}

impl State {
    /// Reads the saved state. `Ok(None)` if there is no file, an error if it is damaged.
    ///
    /// Also damaged: a file over [`MAX_STATE_BYTES`], fields that break the rules above, and a
    /// `current` whose program is missing or does not match its recorded hash. If only
    /// `previous` is missing or does not match, it is dropped (with `proven`, if equal).
    pub fn load(layout: &Layout) -> Outcome<Option<State>> {
        let unreadable = |e| format!("The saved update state cannot be read: {e}.");
        let file = match File::open(layout.state_file()) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(unreadable(e)),
        };
        let mut bytes = Vec::new();
        file.take(MAX_STATE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(unreadable)?;
        if bytes.len() as u64 > MAX_STATE_BYTES {
            return Err("The saved update state is damaged: it is too large.".into());
        }
        // The error's own text is left out, because it can repeat a long piece of the file.
        let mut state: State = serde_json::from_slice(&bytes).map_err(|e| {
            format!(
                "The saved update state is damaged at line {}, column {}.",
                e.line(),
                e.column()
            )
        })?;
        state.check()?;
        for failure in [&mut state.last_failure, &mut state.rolled_back]
            .into_iter()
            .flatten()
        {
            *failure = Failure::new(failure.version, &failure.reason);
        }
        check_program(layout, state.current)?;
        if let Some(previous) = state.previous
            && check_program(layout, previous).is_err()
        {
            state.previous = None;
            state.proven = state.proven.filter(|proven| *proven != previous);
        }
        Ok(Some(state))
    }

    /// The rules between the fields.
    fn check(&self) -> Outcome<()> {
        let problem = if self.format != STATE_FORMAT {
            "it has an unknown format"
        } else if self.previous == Some(self.current) {
            "the current and previous versions are the same"
        } else if self.proven.is_some()
            && self.proven != Some(self.current)
            && self.proven != self.previous
        {
            "the proven version is neither the current nor the previous one"
        } else {
            return Ok(());
        };
        Err(format!("The saved update state is damaged: {problem}."))
    }

    /// Builds a fresh state from the installed version folders whose recorded hash matches:
    /// the newest is `current` and the next one, if any, is `previous`. Fails if none is usable.
    ///
    /// `proven` is set to `previous`: which one was proven is no longer known, and an untested
    /// newest version must not push out the older one.
    ///
    /// Any older usable version is found later by [`State::next_start`], if both of these fail.
    pub fn recover(layout: &Layout) -> Outcome<State> {
        let mut versions = usable_versions(layout)?;
        let current = versions
            .next()
            .ok_or("No installed version is complete and undamaged.")?;
        let previous = versions.next();
        Ok(State {
            format: STATE_FORMAT,
            current,
            previous,
            proven: previous,
            attempts: 0,
            last_failure: None,
            rolled_back: None,
        })
    }

    /// Writes and flushes a new file, then swaps it in, so a crash never leaves half a file.
    ///
    /// Does not create the data folder, whose permissions are the installer's job.
    pub fn save(&self, layout: &Layout) -> Outcome<()> {
        self.check()?;
        let bytes = serde_json::to_vec_pretty(self)
            .map_err(|e| format!("The update state could not be written: {e}."))?;
        if bytes.len() as u64 > MAX_STATE_BYTES {
            return Err("The update state is too large to save.".into());
        }
        let path = layout.state_file();
        let new_path = path.with_extension("json.new");
        let swap = || {
            let mut file = File::create(&new_path)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            fs::rename(&new_path, &path)?;
            // Asks the disk to keep the rename too. If it is lost anyway, the old file is whole.
            file.sync_all()?;
            #[cfg(unix)]
            File::open(&layout.data_folder)?.sync_all()?;
            Ok(())
        };
        swap().map_err(|e: std::io::Error| format!("The update state could not be saved: {e}."))
    }

    /// Chooses the version to start and counts the attempt:
    /// - Fewer than [`crate::contract::MAX_FAILURES`] attempts: `current`, at once.
    /// - Otherwise, if there is a `previous`, and `rolled_back` is neither `current` nor
    ///   `previous`: roll back. Swap the two, record the version given up on in `rolled_back`,
    ///   start at once with `attempts` 1. The reason is `last_failure` if it is about that
    ///   version, or else that it did not keep running.
    /// - Otherwise every known version has failed. If a usable version folder older than them
    ///   exists, which happens after [`State::recover`], switch to the newest such one at once
    ///   with `attempts` 1. It becomes `proven`, as below. The version in `rolled_back`, which
    ///   is `current` if there was none, stays as `previous` if it is installed.
    /// - Otherwise, with no `previous`: `current` again, after [`BOTH_FAILED_WAIT`].
    /// - Otherwise both have failed: swap the two and start after [`BOTH_FAILED_WAIT`]. Leave
    ///   `rolled_back` alone and `attempts` at the limit, so that the next start swaps again.
    ///
    /// If the version given up on by a roll back is `proven` and the newer of the two, `proven`
    /// becomes the older one, which was kept because it worked before. Otherwise a roll back or
    /// swap never changes `proven`. So 1.1 that worked for weeks and then broke is not kept in
    /// place of 1.0.
    pub fn next_start(&mut self, layout: &Layout) -> NextStart {
        let failed = self.current;
        let mut wait = Duration::ZERO;
        if self.attempts < MAX_FAILURES {
            self.attempts += 1;
        } else if let Some(previous) = self.previous
            && !self.gave_up_on(previous)
            && !self.gave_up_on(failed)
        {
            self.rolled_back = Some(self.why_failed());
            if self.proven == Some(failed) && failed > previous {
                self.proven = Some(previous);
            }
            self.current = previous;
            self.previous = Some(failed);
            self.attempts = 1;
        } else if let Some(older) = self.older_version(layout) {
            if self.rolled_back.is_none() {
                self.rolled_back = Some(self.why_failed());
            }
            if self.gave_up_on(failed) {
                self.previous = Some(failed);
            }
            self.current = older;
            self.proven = Some(older);
            self.attempts = 1;
        } else {
            wait = BOTH_FAILED_WAIT;
            if let Some(previous) = self.previous {
                self.current = previous;
                self.previous = Some(failed);
            }
        }
        NextStart {
            version: self.current,
            wait,
            switched: self.current != failed,
        }
    }

    fn gave_up_on(&self, version: Version) -> bool {
        self.rolled_back
            .as_ref()
            .is_some_and(|failure| failure.version == version)
    }

    fn why_failed(&self) -> Failure {
        self.last_failure
            .clone()
            .filter(|failure| failure.version == self.current)
            .unwrap_or_else(|| Failure::new(self.current, "It did not keep running."))
    }

    /// The newest usable version older than both `current` and `previous`.
    fn older_version(&self, layout: &Layout) -> Option<Version> {
        let oldest = self.previous.unwrap_or(self.current).min(self.current);
        version_folders(layout)
            .ok()?
            .into_iter()
            .find(|version| *version < oldest && check_program(layout, *version).is_ok())
    }

    /// Records that `version` ran for [`crate::contract::HEALTHY_AFTER`]: it becomes `proven`,
    /// and `attempts`, `last_failure` and a `rolled_back` about it are cleared.
    ///
    /// Like [`State::stopped`] and [`State::failed`], does nothing if `version` is not
    /// `current`, because the old host still runs for a moment after [`State::installed`].
    pub fn healthy(&mut self, version: Version) {
        if version != self.current {
            return;
        }
        self.proven = Some(version);
        self.attempts = 0;
        self.last_failure = None;
        if self.gave_up_on(version) {
            self.rolled_back = None;
        }
    }

    /// Deletes every version folder except `current` and `previous`. Call it only after
    /// [`State::healthy`] and a successful [`State::save`]; does nothing unless `current` is
    /// `proven`. Links and folders not named after a version are left alone.
    ///
    /// Tries every folder even if one fails, and then returns the first problem.
    pub fn delete_old_versions(&self, layout: &Layout) -> Outcome<()> {
        if self.proven != Some(self.current) {
            return Ok(());
        }
        let mut result = Ok(());
        for version in version_folders(layout)? {
            if version == self.current || Some(version) == self.previous {
                continue;
            }
            let deleted = match fs::remove_file(layout.host_hash(version)) {
                Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
                _ => fs::remove_dir_all(layout.version_folder(version)),
            };
            result = result.and(
                deleted.map_err(|e| format!("Old version {version} could not be deleted: {e}.")),
            );
        }
        result
    }

    /// Records a clean stop of `version`: clears `attempts` and nothing else. It proves nothing.
    pub fn stopped(&mut self, version: Version) {
        if version == self.current {
            self.attempts = 0;
        }
    }

    /// Stores why `version` failed in `last_failure`. The attempt was already counted.
    pub fn failed(&mut self, version: Version, reason: &str) {
        if version == self.current {
            self.last_failure = Some(Failure::new(version, reason));
        }
    }

    /// Succeeds only if `version` is newer than both `current` and `rolled_back`.
    /// Otherwise says why not.
    pub fn check_newer(&self, version: Version) -> Outcome<()> {
        if version <= self.current {
            return Err(format!(
                "Version {version} is not newer than the installed version {}.",
                self.current
            ));
        }
        match &self.rolled_back {
            Some(failure) if version <= failure.version => Err(format!(
                "Version {version} is not newer than version {}, which failed on this PC: {}",
                failure.version, failure.reason
            )),
            _ => Ok(()),
        }
    }

    /// Makes a newly written version `current` and clears `attempts`, `last_failure` and
    /// `rolled_back`. Changes nothing if [`State::check_newer`] refuses it.
    ///
    /// `previous` becomes `proven`, so an unproven `current` never replaces a proven version:
    /// with 1.0 proven and 1.1 crashing, installing 1.2 leaves 1.0 as `previous`. Only if
    /// nothing was ever proven does it become the old `current`, which is better than nothing.
    pub fn installed(&mut self, version: Version) -> Outcome<()> {
        self.check_newer(version)?;
        // After a retry, `version` can be the old `previous`, whose folder was just rewritten.
        self.proven = self.proven.filter(|proven| *proven != version);
        self.previous = self.proven.or(Some(self.current));
        self.current = version;
        self.attempts = 0;
        self.last_failure = None;
        self.rolled_back = None;
        Ok(())
    }

    /// Clears `rolled_back` and nothing else, so [`State::check_newer`] accepts that version
    /// again if it is newer than `current`. For [`crate::contract::ToKeeper::Retry`].
    pub fn allow_retry(&mut self) {
        self.rolled_back = None;
    }
}
