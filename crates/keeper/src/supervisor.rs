//! Every decision of the keeper, on one thread and without touching Windows directly.
//!
//! The rules come from [`wr_connect_update::contract`] (how the host is watched) and
//! [`wr_connect_update::state`] (which version runs). Files are read and written here, but never
//! for long: downloads run elsewhere and arrive as [`Event::Checked`].

use crate::update::{self, Found, Release};
use std::path::Path;
use std::time::Duration;
use wr_connect_update::contract::{
    BUSY_LIMIT, CHECK_EVERY, CHECK_RETRY, HEALTHY_AFTER, INSTALL_AGAIN, READY_WITHIN, SILENT_FOR,
    STOP_WITHIN, ToKeeper,
};
use wr_connect_update::installed::{Problem, RETRY_EVERY, RETRY_FOR, check_program};
use wr_connect_update::layout::Layout;
use wr_connect_update::state::{NextStart, State};
use wr_connect_update::{Outcome, Version};

/// How often everything is looked at when nothing happens.
const TICK: Duration = Duration::from_secs(1);
/// Time until a state that could not be saved is saved again.
const SAVE_AGAIN: Duration = Duration::from_secs(60);
/// While no version is usable, time between looks for one.
const LOOK_AGAIN: Duration = Duration::from_secs(60);
/// A check that runs this long will never end. Every download has a time limit, and together they
/// are well below this.
const CHECK_LIMIT: Duration = Duration::from_secs(60 * 60);
/// After this many failed installs of one version in a row, the next try, which downloads it all
/// again, waits for the next regular check. A download with a wrong size or hash counts too.
const INSTALL_TRIES: u32 = 3;
/// The longest that the host counts as silent between two looks at it. If this program did not run
/// for longer, for example because the whole PC froze, the host could not be heard either.
const MOST_SILENCE: Duration = Duration::from_secs(5);
/// At most this many events are handled before the clock is looked at again, so that a host that
/// never stops talking cannot hold everything up.
const MOST_EVENTS: usize = 1000;

#[derive(Debug)]
pub enum Event {
    /// From the host with this start number.
    Message { start: u64, message: ToKeeper },
    /// The host with this start number has ended.
    Ended { start: u64, code: u32 },
    /// The check begun by [`World::start_check`] is done.
    Checked(Outcome<Found>),
}

/// Everything outside the supervisor.
pub trait World {
    /// Time since some fixed moment, not counting time asleep. Otherwise every host would seem
    /// to have hung when the PC wakes up.
    fn now(&self) -> Duration;
    /// Waits for the next event. May return `None` early.
    fn wait(&mut self, limit: Duration) -> Option<Event>;
    /// True once the service must stop.
    fn stopping(&self) -> bool;
    /// Starts a host. Its events carry the `start` number.
    fn start_host(&mut self, start: u64, exe: &Path) -> Outcome<()>;
    /// Sends `STOP` to the host.
    fn ask_to_stop(&mut self);
    /// Ends the host and everything it left behind, by force if needed. Does nothing if there
    /// is none.
    fn end_host(&mut self);
    /// Runs [`update::check`] in the background. Only one runs at a time. After an error none
    /// runs, and no [`Event::Checked`] comes.
    fn start_check(&mut self, state: Option<State>) -> Outcome<()>;
    fn log(&mut self, text: &str);
}

struct Host {
    version: Version,
    started: Duration,
    ready: Option<Duration>,
    /// When `READY`, `ALIVE` or `BUSY` last came.
    heard: Duration,
    busy_since: Option<Duration>,
    healthy: bool,
}

enum Phase {
    /// The saved state cannot be read for now.
    Loading {
        since: Duration,
        at: Duration,
    },
    /// There is nothing to run until a version is downloaded.
    Nothing {
        at: Duration,
    },
    /// `state` is the saved state after [`State::next_start`]. It counts only once the wait is
    /// over, so that a restart of the PC during the wait does not use up a version's turn.
    Waiting {
        until: Duration,
        start: NextStart,
        state: State,
    },
    /// The start is counted and saved. The program is checked, more than once if needed.
    Starting {
        version: Version,
        since: Duration,
        at: Duration,
    },
    Running(Host),
}

pub struct Supervisor<W> {
    world: W,
    layout: Layout,
    /// `None` until it is loaded, and while no version is usable.
    state: Option<State>,
    phase: Phase,
    /// When everything was last looked at.
    looked: Duration,
    /// True until the first host start.
    first: bool,
    /// Number of the latest host start. Events with another number are old.
    start: u64,
    /// Since when a check has been running.
    checking: Option<Duration>,
    next_check: Duration,
    /// A `CHECK` or `RETRY` not yet acted on.
    asked: Option<ToKeeper>,
    /// Downloaded and checked, but not installed yet.
    downloaded: Option<Release>,
    /// The version that could not be installed last, and how often in a row. A failed connection
    /// in between changes nothing.
    failed_installs: Option<(Version, u32)>,
    /// True until the first update check since the keeper started has worked. Until then a busy
    /// host does not hold back updates. So *Restart* in Windows always lets one in, even if a
    /// faulty host always says it is busy. *Shut down* may not start the keeper afresh.
    fresh: bool,
    /// When to save a state that could not be saved.
    save_at: Option<Duration>,
    last_note: String,
}

impl<W: World> Supervisor<W> {
    pub fn new(world: W, layout: Layout) -> Self {
        let now = world.now();
        Self {
            world,
            layout,
            state: None,
            phase: Phase::Loading {
                since: now,
                at: now,
            },
            looked: now,
            first: true,
            start: 0,
            checking: None,
            failed_installs: None,
            next_check: now,
            asked: None,
            downloaded: None,
            fresh: true,
            save_at: None,
            last_note: String::new(),
        }
    }

    /// Runs until the service must stop, and stops the host. An error means that the keeper has to
    /// be started afresh. Also returns the world, for tests.
    pub fn run(mut self) -> (W, Outcome<()>) {
        update::delete_temporary_file(&self.layout);
        let mut result = Ok(());
        while !self.world.stopping() {
            if self.check_is_stuck() {
                result = Err("An update check never ended.".into());
                break;
            }
            let more = self.step();
            let mut limit = if more { Duration::ZERO } else { TICK };
            for _ in 0..MOST_EVENTS {
                let Some(event) = self.world.wait(limit) else {
                    break;
                };
                self.handle(event);
                limit = Duration::ZERO;
            }
        }
        if let Phase::Running(host) = &self.phase {
            let version = host.version;
            self.stop_host(version);
        } else if self.save_at.is_some() {
            self.save();
        }
        if result.is_ok() {
            self.world.log("The service stopped.");
        }
        (self.world, result)
    }

    /// Only a new process is sure to be rid of a stuck check, which could otherwise still write to
    /// the file of the next one. That restarts the host too, so it waits until no client is
    /// connected, within the usual limit.
    fn check_is_stuck(&self) -> bool {
        let now = self.world.now();
        self.checking
            .is_some_and(|since| now.saturating_sub(since) >= CHECK_LIMIT)
            && !self.busy(now)
    }

    /// Does what is due now. Returns true if there may be more to do at once.
    fn step(&mut self) -> bool {
        let now = self.world.now();
        let away = now.saturating_sub(std::mem::replace(&mut self.looked, now));
        if let Phase::Running(host) = &mut self.phase {
            host.heard = now.min(host.heard + away.saturating_sub(MOST_SILENCE));
        }
        if self.save_at.is_some_and(|at| now >= at) {
            self.save();
        }
        if self.update(now) {
            return true;
        }
        match &self.phase {
            Phase::Loading { since, at } if now >= *at => self.load(*since),
            Phase::Nothing { at } if now >= *at => self.load(now),
            Phase::Waiting { until, .. } if now >= *until => self.count_start(now),
            Phase::Starting { version, since, at } if now >= *at => {
                self.start_host(*version, *since);
            }
            Phase::Running(_) => return self.watch_host(now),
            _ => return false,
        }
        true
    }

    fn handle(&mut self, event: Event) {
        match event {
            Event::Message { start, message } if start == self.start => self.heard(message),
            Event::Ended { start, code } if start == self.start => {
                if let Phase::Running(host) = &self.phase {
                    let version = host.version;
                    self.failed(version, &format!("It ended by itself with code {code:#x}."));
                }
            }
            // Left over from an earlier host.
            Event::Message { .. } | Event::Ended { .. } => {}
            Event::Checked(result) => {
                self.checking = None;
                let now = self.world.now();
                match result {
                    Ok(Found::Nothing(why)) => {
                        self.fresh = false;
                        // With nothing to run, this was still checked against an earlier state.
                        let idle = matches!(self.phase, Phase::Nothing { .. });
                        self.next_check = now + if idle { CHECK_RETRY } else { CHECK_EVERY };
                        self.note(&format!("No update to install. {why}"));
                    }
                    Ok(Found::Ready(release)) => {
                        self.note(&format!("Downloaded version {}.", release.version));
                        self.downloaded = Some(release);
                    }
                    Ok(Found::Refused(version, why)) => self.install_failed(version, &why),
                    Err(why) => self.check_failed(now, &why),
                }
            }
        }
    }

    // Loading and starting

    fn load(&mut self, since: Duration) {
        let now = self.world.now();
        let loaded = match State::load(&self.layout) {
            Err(Problem::Temporary(why)) if now.saturating_sub(since) < RETRY_FOR => {
                self.note(&format!("{why} Trying again."));
                let at = now + RETRY_EVERY;
                self.phase = Phase::Loading { since, at };
                return;
            }
            Err(Problem::Temporary(_)) => State::load_anyway(&self.layout),
            result => result.map_err(String::from),
        };
        match loaded {
            Ok(loaded) => {
                if let Some(problem) = loaded.problem {
                    self.world.log(&problem);
                }
                self.state = Some(loaded.state);
                self.next_start();
            }
            Err(why) => self.nothing_to_run(&why),
        }
    }

    fn nothing_to_run(&mut self, why: &str) {
        self.note(&format!("There is no host to run. {why}"));
        let now = self.world.now();
        if !matches!(self.phase, Phase::Nothing { .. }) {
            self.next_check = now;
        }
        self.state = None;
        self.phase = Phase::Nothing {
            at: now + LOOK_AGAIN,
        };
    }

    fn next_start(&mut self) {
        let Some(mut state) = self.state.clone() else {
            return;
        };
        let start = state.next_start(&self.layout, self.first);
        self.first = false;
        if !start.wait.is_zero() {
            let (version, wait) = (start.version, start.wait.as_secs());
            self.world.log(&format!(
                "Version {version} will be started in {wait} seconds."
            ));
        }
        self.phase = Phase::Waiting {
            until: self.world.now() + start.wait,
            start,
            state,
        };
    }

    /// The wait is over: the start counts from here.
    fn count_start(&mut self, now: Duration) {
        let Phase::Waiting { start, state, .. } = &self.phase else {
            return;
        };
        let version = start.version;
        if start.switched {
            let why = match &state.rolled_back {
                Some(failure) if failure.version != version => {
                    format!(" Version {} failed: {}", failure.version, failure.reason)
                }
                _ => String::new(),
            };
            self.world
                .log(&format!("Switching to version {version}.{why}"));
        }
        self.state = Some(state.clone());
        self.save();
        self.phase = Phase::Starting {
            version,
            since: now,
            at: now,
        };
    }

    fn start_host(&mut self, version: Version, since: Duration) {
        let checked = check_program(&self.layout, version);
        let now = self.world.now();
        match checked {
            Ok(()) => {
                self.start += 1;
                let exe = self.layout.host_exe(version);
                match self.world.start_host(self.start, &exe) {
                    Ok(()) => {
                        self.world.log(&format!("Started version {version}."));
                        self.phase = Phase::Running(Host {
                            version,
                            started: now,
                            ready: None,
                            heard: now,
                            busy_since: None,
                            healthy: false,
                        });
                    }
                    Err(why) => self.failed(version, &format!("It could not be started: {why}")),
                }
            }
            Err(Problem::Temporary(why)) if now.saturating_sub(since) < RETRY_FOR => {
                self.note(&format!("{why} Trying again."));
                self.phase = Phase::Starting {
                    version,
                    since,
                    at: now + RETRY_EVERY,
                };
            }
            Err(problem) => {
                let damaged = matches!(problem, Problem::Damaged(_));
                self.failed(version, &String::from(problem));
                // With no usable version at all, no saved state can be of use, and only a
                // download helps. That must not have to wait for a newer release.
                if damaged && let Err(Problem::Damaged(why)) = State::load(&self.layout) {
                    self.nothing_to_run(&why);
                }
            }
        }
    }

    // Watching the host

    fn heard(&mut self, message: ToKeeper) {
        let now = self.world.now();
        let Phase::Running(host) = &mut self.phase else {
            return;
        };
        match message {
            ToKeeper::Ready => {
                if host.ready.is_none() {
                    host.ready = Some(now);
                    host.heard = now;
                    let version = host.version;
                    self.world.log(&format!("Version {version} is ready."));
                }
            }
            ToKeeper::Alive => {
                host.heard = now;
                host.busy_since = None;
            }
            ToKeeper::Busy => {
                host.heard = now;
                host.busy_since.get_or_insert(now);
            }
            ToKeeper::Check => {
                self.asked.get_or_insert(ToKeeper::Check);
            }
            ToKeeper::Retry => self.asked = Some(ToKeeper::Retry),
        }
    }

    fn watch_host(&mut self, now: Duration) -> bool {
        let Phase::Running(host) = &mut self.phase else {
            return false;
        };
        let version = host.version;
        let Some(ready) = host.ready else {
            if now.saturating_sub(host.started) < READY_WITHIN {
                return false;
            }
            let seconds = READY_WITHIN.as_secs();
            self.failed(
                version,
                &format!("It was not ready within {seconds} seconds."),
            );
            return true;
        };
        if now.saturating_sub(host.heard) >= SILENT_FOR {
            let seconds = SILENT_FOR.as_secs();
            self.failed(
                version,
                &format!("It stopped responding for {seconds} seconds."),
            );
            return true;
        }
        if !host.healthy && now.saturating_sub(ready) >= HEALTHY_AFTER {
            host.healthy = true;
            self.healthy(version);
        }
        false
    }

    fn healthy(&mut self, version: Version) {
        self.world.log(&format!("Version {version} works."));
        if let Some(state) = &mut self.state {
            state.healthy(version);
        }
        // Never in the middle of an install, which runs whole on this same thread. A check that is
        // still running writes only its temporary file.
        if self.save()
            && let Some(state) = &self.state
            && let Err(why) = state.delete_old_versions(&self.layout)
        {
            self.world.log(&why);
        }
    }

    /// Counts a failure, whether the host was running or never started, and plans the next start.
    fn failed(&mut self, version: Version, reason: &str) {
        self.world.end_host();
        self.world
            .log(&format!("Version {version} failed: {reason}"));
        if let Some(state) = &mut self.state {
            state.failed(version, reason);
        }
        self.save();
        self.next_start();
    }

    /// A clean stop, whether or not the host manages to end in time.
    fn stop_host(&mut self, version: Version) {
        let end = self.world.now() + STOP_WITHIN;
        self.world.ask_to_stop();
        // Saved before waiting, because Windows allows little time when the PC shuts down.
        // Several quick restarts of the PC would otherwise look like a host that crashes.
        if let Some(state) = &mut self.state
            && state.current == version
        {
            state.stopped(version);
            self.save();
        }
        loop {
            let left = end.saturating_sub(self.world.now());
            if left.is_zero() {
                self.world
                    .log(&format!("Version {version} did not stop in time."));
                break;
            }
            match self.world.wait(left) {
                Some(Event::Ended { start, .. }) if start == self.start => break,
                Some(event) => self.handle(event),
                None => {}
            }
        }
        self.world.end_host();
    }

    // Updates

    fn busy(&self, now: Duration) -> bool {
        match &self.phase {
            Phase::Running(host) => host
                .busy_since
                .is_some_and(|since| now.saturating_sub(since) < BUSY_LIMIT),
            _ => false,
        }
    }

    /// Installs a waiting update or begins a check, if allowed now. Returns true if it
    /// installed or tried to.
    fn update(&mut self, now: Duration) -> bool {
        // While the state cannot be read, it is not known which versions are acceptable.
        if self.checking.is_some()
            || matches!(self.phase, Phase::Loading { .. })
            || (self.busy(now) && !self.fresh)
        {
            return false;
        }
        if let Some(release) = self.downloaded.take() {
            self.install(&release);
            return true;
        }
        if self.asked.is_none() && now < self.next_check {
            return false;
        }
        if self.asked.take() == Some(ToKeeper::Retry)
            && let Some(state) = &mut self.state
        {
            state.allow_retry();
            if let Phase::Waiting { state, .. } = &mut self.phase {
                state.allow_retry();
            }
            self.save();
        }
        match self.world.start_check(self.state.clone()) {
            Ok(()) => self.checking = Some(now),
            Err(why) => self.check_failed(now, &why),
        }
        false
    }

    fn check_failed(&mut self, now: Duration, why: &str) {
        self.next_check = now + CHECK_RETRY;
        self.note(&format!("The update check failed. {why}"));
    }

    fn install(&mut self, release: &Release) {
        let version = release.version;
        let result = self.write_and_save(release);
        update::delete_temporary_file(&self.layout);
        if let Err(why) = result {
            self.install_failed(version, &why);
            return;
        }
        let now = self.world.now();
        self.failed_installs = None;
        self.fresh = false;
        self.next_check = now + CHECK_EVERY;
        self.world.log(&format!("Installed version {version}."));
        if let Phase::Running(host) = &self.phase {
            let old = host.version;
            self.stop_host(old);
        }
        if self.state.is_some() {
            self.next_start();
        } else {
            self.load(now);
        }
    }

    /// Plans the next try, later if this version has already failed several times.
    fn install_failed(&mut self, version: Version, why: &str) {
        let tries = match self.failed_installs {
            Some((failed, count)) if failed == version => count.saturating_add(1),
            _ => 1,
        };
        self.failed_installs = Some((version, tries));
        let wait = if tries < INSTALL_TRIES {
            CHECK_RETRY
        } else {
            INSTALL_AGAIN
        };
        self.next_check = self.world.now() + wait;
        self.note(&format!("Version {version} was not installed. {why}"));
    }

    /// Writes the version folder, then makes it the current version, in memory only if that
    /// could be saved.
    fn write_and_save(&mut self, release: &Release) -> Outcome<()> {
        let mut changed = self.state.clone();
        if let Some(state) = &mut changed {
            // Checked again first, because the state may have changed since the check.
            state.installed(release.version)?;
        }
        for step in update::INSTALL_STEPS {
            step(&self.layout, release)?;
        }
        if let Some(state) = &changed {
            state.save(&self.layout)?;
            self.save_at = None;
        }
        self.state = changed;
        Ok(())
    }

    // Small helpers

    /// Returns whether it worked. If not, it is tried again later.
    fn save(&mut self) -> bool {
        let Some(state) = &self.state else {
            self.save_at = None;
            return true;
        };
        match state.save(&self.layout) {
            Ok(()) => {
                self.save_at = None;
                true
            }
            Err(why) => {
                self.note(&why);
                self.save_at = Some(self.world.now() + SAVE_AGAIN);
                false
            }
        }
    }

    /// Logs something that can happen again and again, but not twice in a row.
    fn note(&mut self, text: &str) {
        if self.last_note != text {
            self.last_note = text.into();
            self.world.log(text);
        }
    }
}
