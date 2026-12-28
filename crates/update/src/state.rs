//! What the keeper remembers between starts, and its decisions about which version to run.
//!
//! Only the keeper writes this. The host may read it, for example to tell a client about a
//! rollback.
//!
//! # How the keeper uses it
//!
//! Keep the [`State`] in memory and never load it again after the first success, above all not
//! after a failed save: the file would then be older than what the keeper knows.
//!
//! 1. At service start, [`State::load`], and log its `problem`.
//!    - [`Problem::Temporary`]: call it again every [`RETRY_EVERY`]. Once [`RETRY_FOR`] has
//!      passed, call [`State::load_anyway`] instead. Going there directly could bring back a
//!      version that was rolled back, just because a file was open for a moment.
//!    - [`Problem::Damaged`], or an error from `load_anyway`: there is nothing to run. Keep
//!      running and trying. Download the latest release, whatever its version, write its folder,
//!      and start again at `load`.
//! 2. For every host start, in this order:
//!    1. [`State::next_start`], with `first` true only for the first one since the keeper
//!       started.
//!    2. Wait for [`NextStart::wait`]. If an update is installed meanwhile, begin again at 2.1.
//!    3. [`State::save`]. Saving just before the start means a crash of the whole PC counts as a
//!       failed start, but a restart during the wait does not use up a version's turn. If saving
//!       fails, log it and start the host anyway.
//!    4. [`check_program`]. For [`Problem::Temporary`], try again as in step 1. If it still
//!       fails, do not start the program, and count it as a failed start.
//!    5. Start it.
//! 3. While and after the host runs, exactly as [`crate::contract`] defines them, each followed
//!    by a save:
//!    - [`State::healthy`] once it has run for [`crate::contract::HEALTHY_AFTER`] after `READY`
//!    - [`State::stopped`] after a clean stop
//!    - [`State::failed`] after a crash, a hang or no `READY` in time
//! 4. For an update, install only what a [`crate::manifest::VerifiedManifest`] lists.
//!    [`State::check_newer`] before downloading. Once its version folder is written and flushed
//!    (see [`crate::layout`]), call [`State::installed`] on a copy of the state and save the
//!    copy. If that works, the copy becomes the state, and the host is restarted. If not, drop
//!    the copy and do not restart.
//!
//! A host that is healthy and crashes later starts again after [`RESTART_WAIT`], however often
//! that happens. It is not rolled back, and the wait does not grow: it ran for at least
//! [`crate::contract::HEALTHY_AFTER`] each time, so it is still of use, and updates still arrive.
//!
//! # Which version folders may be deleted
//!
//! The keeper deletes version folders at one moment only: after [`State::healthy`] has been
//! saved, while that host is still `current`. [`State::delete_old_versions`] then deletes every
//! folder except `current` and `previous`, each one's hash file first. As `current` has just been
//! proven, the last proven version is always kept, even if the state was rebuilt by a scan. Never
//! delete to make room for a download. Never call it between starting to write a new version
//! folder and saving [`State::installed`], because it would delete the new folder. Skip it then;
//! the next healthy version cleans up.

use crate::contract::MAX_FAILURES;
use crate::installed::{Problem, check_program, version_folders};
#[cfg(doc)]
use crate::installed::{RETRY_EVERY, RETRY_FOR};
use crate::layout::Layout;
use crate::{Outcome, Version};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::thread::sleep;
use std::time::Duration;

/// The only state format this version understands. Any other counts as damaged.
pub const STATE_FORMAT: u32 = 1;

/// A larger `state.json` counts as damaged. Stop reading as soon as this is passed.
pub const MAX_STATE_BYTES: u64 = 64 * 1024;

/// Longest [`Failure::reason`] in bytes.
pub const MAX_REASON_BYTES: usize = 500;

/// Wait before each start once every installed version has failed.
pub const BOTH_FAILED_WAIT: Duration = Duration::from_secs(10 * 60);

/// Wait before starting a version again after it failed.
pub const RESTART_WAIT: Duration = Duration::from_secs(3);

/// The same before its last try. So three failures span at least 20 seconds, and something
/// that soon passes, for example just after the PC starts, does not roll back a good version.
pub const LAST_TRY_WAIT: Duration = Duration::from_secs(17);

/// While another program has the file open, [`State::save`] tries this often, this far apart.
const SAVE_TRIES: u32 = 20;
const SAVE_RETRY_WAIT: Duration = Duration::from_millis(100);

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
    /// [`State::healthy`], a rebuild in [`State::load`] and a roll back in [`State::next_start`].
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

/// The result of [`State::load`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded {
    pub state: State,
    /// What was wrong and has been worked around, for the log.
    pub problem: Option<String>,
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
    /// Reads the saved state, and repairs it if needed:
    /// - No file, or a damaged one: the newest usable version folder becomes `current` and the
    ///   next one `previous`, which also becomes `proven`. Which one was proven is no longer
    ///   known, and an untested newest version must not push out the older one. A file is also
    ///   damaged if it is over [`MAX_STATE_BYTES`] or its fields break the rules above.
    /// - Only the program of `current` is missing or damaged: keeps `rolled_back` and
    ///   `last_failure`, and switches to `previous`, or else to the newest usable version. The
    ///   version in `rolled_back` is taken only if there is no other.
    /// - Only the program of `previous` is missing or damaged: drops it (with `proven`, if equal).
    ///
    /// Any older usable version is found later by [`State::next_start`].
    ///
    /// Changes nothing on disk. Fails with [`Problem::Temporary`] if a file that matters cannot
    /// be read now: **try again for a while**, as described at the top of this page. Fails with
    /// [`Problem::Damaged`] if no version is usable.
    pub fn load(layout: &Layout) -> Result<Loaded, Problem> {
        Self::load_or_rebuild(layout, true)
    }

    /// Like [`State::load`], but treats files that cannot be read now as damaged. Only for when
    /// `load` has failed for all of [`RETRY_FOR`]: without the saved state, a version that was
    /// rolled back can run again until it has failed again.
    ///
    /// If the state can be read but the program of `current` cannot, that version is kept as
    /// `previous`, to be tried again later. Fails if there is nothing to run.
    pub fn load_anyway(layout: &Layout) -> Outcome<Loaded> {
        Ok(Self::load_or_rebuild(layout, false)?)
    }

    fn load_or_rebuild(layout: &Layout, can_retry: bool) -> Result<Loaded, Problem> {
        let mut state = match Self::read(layout) {
            Ok(Some(state)) => state,
            Ok(None) => return Self::rebuild(layout, None, None, can_retry),
            Err(Problem::Temporary(why)) if can_retry => return Err(Problem::Temporary(why)),
            Err(problem) => return Self::rebuild(layout, None, Some(problem), can_retry),
        };
        match check_program(layout, state.current) {
            Ok(()) => {}
            Err(Problem::Temporary(why)) if can_retry => return Err(Problem::Temporary(why)),
            Err(problem) => return Self::rebuild(layout, Some(state), Some(problem), can_retry),
        }
        let mut problem = None;
        if let Some(previous) = state.previous
            // One that only cannot be read now is kept, because it is not needed yet.
            && let Err(Problem::Damaged(why)) = check_program(layout, previous)
        {
            state.previous = None;
            state.proven = state.proven.filter(|proven| *proven != previous);
            problem = Some(why);
        }
        Ok(Loaded { state, problem })
    }

    /// Reads and checks only the file. `Ok(None)` if there is none.
    fn read(layout: &Layout) -> Result<Option<State>, Problem> {
        let unreadable =
            |e| Problem::Temporary(format!("The saved update state cannot be read: {e}."));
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
            let why = "The saved update state is damaged: it is too large.";
            return Err(Problem::Damaged(why.into()));
        }
        // The error's own text is left out, because it can repeat a long piece of the file.
        let mut state: State = serde_json::from_slice(&bytes).map_err(|e| {
            Problem::Damaged(format!(
                "The saved update state is damaged at line {}, column {}.",
                e.line(),
                e.column()
            ))
        })?;
        state.check().map_err(Problem::Damaged)?;
        for failure in [&mut state.last_failure, &mut state.rolled_back]
            .into_iter()
            .flatten()
        {
            *failure = Failure::new(failure.version, &failure.reason);
        }
        Ok(Some(state))
    }

    /// Chooses new versions to run, as described at [`State::load`]. `saved` is a state whose
    /// `current` cannot be used because of `problem`.
    fn rebuild(
        layout: &Layout,
        saved: Option<State>,
        problem: Option<Problem>,
        can_retry: bool,
    ) -> Result<Loaded, Problem> {
        let unusable = saved.as_ref().map(|state| state.current);
        let saved_previous = saved.as_ref().and_then(|state| state.previous);
        let saved_proven = saved.as_ref().and_then(|state| state.proven);
        let (last_failure, rolled_back) = saved.map_or((None, None), |state| {
            (state.last_failure, state.rolled_back)
        });
        let given_up = rolled_back.as_ref().map(|failure| failure.version);

        let mut versions = version_folders(layout)?;
        versions.retain(|version| Some(*version) != unusable);
        // Otherwise they stay newest first.
        versions.sort_by_key(|v| (Some(*v) == given_up, Some(*v) != saved_previous));
        let mut usable = Vec::new();
        for version in versions {
            match check_program(layout, version) {
                Ok(()) => usable.push(version),
                Err(Problem::Temporary(why)) if can_retry => return Err(Problem::Temporary(why)),
                Err(_) => {}
            }
            if usable.len() == 2 {
                break;
            }
        }
        let current = *usable.first().ok_or_else(|| {
            Problem::Damaged("No installed version is complete and undamaged.".into())
        })?;
        let previous = match problem {
            Some(Problem::Temporary(_)) if unusable.is_some() => unusable,
            _ => usable.get(1).copied(),
        };
        let proven = saved_proven
            .filter(|proven| *proven == current || Some(*proven) == previous)
            .or(previous.filter(|previous| Some(*previous) != given_up));
        let state = State {
            format: STATE_FORMAT,
            current,
            previous,
            proven,
            attempts: 0,
            last_failure,
            rolled_back,
        };
        let problem = problem.map(String::from);
        Ok(Loaded { state, problem })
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

    /// Writes and flushes a new file, then swaps it in, so a crash never leaves half a file.
    /// Tries for about two seconds if another program has the file open. After an error the old
    /// file is still in place.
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
            // Asks the disk to keep the rename too. The new state is in place, so an error here
            // must not be reported as a failed save. If the rename is lost, the old file is whole.
            let _ = file.sync_all();
            #[cfg(unix)]
            let _ = File::open(&layout.data_folder).and_then(|folder| folder.sync_all());
            Ok(())
        };
        let mut tries = 1;
        loop {
            match swap() {
                Err(e) if tries < SAVE_TRIES && in_use(&e) => {
                    tries += 1;
                    sleep(SAVE_RETRY_WAIT);
                }
                result => {
                    return result.map_err(|e: std::io::Error| {
                        format!("The update state could not be saved: {e}.")
                    });
                }
            }
        }
    }

    /// Chooses the version to start and counts the attempt:
    /// - Fewer than [`crate::contract::MAX_FAILURES`] attempts: `current`, at once, or after
    ///   [`RESTART_WAIT`] if `last_failure` is about it, or [`LAST_TRY_WAIT`] if the next failure
    ///   is the last one allowed.
    /// - Otherwise, if there is a `previous`, and `rolled_back` is neither `current` nor
    ///   `previous`: roll back. Swap the two, record the version given up on in `rolled_back`,
    ///   start at once with `attempts` 1. The reason is `last_failure` if it is about that
    ///   version, or else that it did not keep running.
    /// - Otherwise every known version has failed. If a usable version folder older than them
    ///   exists, which happens after a rebuild in [`State::load`], switch to the newest such one at once
    ///   with `attempts` 1. It becomes `proven`, as below. The version in `rolled_back`, which
    ///   is `current` if there was none, stays as `previous` if it is installed.
    /// - Otherwise, with no `previous`: `current` again, after [`BOTH_FAILED_WAIT`].
    /// - Otherwise both have failed: swap the two and start after [`BOTH_FAILED_WAIT`]. Leave
    ///   `rolled_back` alone and `attempts` at the limit, so that the next start swaps again.
    ///
    /// `first` means the first start since the keeper started. It never waits, or a PC that is
    /// restarted often would never start a host once both versions have failed.
    ///
    /// If the version given up on by a roll back is `proven` and the newer of the two, `proven`
    /// becomes the older one, which was kept because it worked before. Otherwise a roll back or
    /// swap never changes `proven`. So 1.1 that worked for weeks and then broke is not kept in
    /// place of 1.0.
    pub fn next_start(&mut self, layout: &Layout, first: bool) -> NextStart {
        let failed = self.current;
        let mut wait = Duration::ZERO;
        if self.attempts < MAX_FAILURES {
            self.attempts += 1;
            if self
                .last_failure
                .as_ref()
                .is_some_and(|f| f.version == failed)
            {
                wait = if self.attempts < MAX_FAILURES {
                    RESTART_WAIT
                } else {
                    LAST_TRY_WAIT
                };
            }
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
            wait: if first { Duration::ZERO } else { wait },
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
    /// [`State::healthy`] and a successful [`State::save`], and never while a new version is being
    /// installed (see the top of this page); does nothing unless `current` is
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

/// Whether another program, such as antivirus or a backup, probably has the file open.
fn in_use(e: &std::io::Error) -> bool {
    // Access denied, sharing violation and lock violation. Windows uses all three for this.
    cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32 | 33))
}
