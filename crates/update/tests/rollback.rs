//! Which version runs next. Every start here goes through the disk, as in the keeper.

mod common;

use common::{TestInstall, state, version};
use std::time::Duration;
use wr_connect_update::contract::MAX_FAILURES;
use wr_connect_update::state::{BOTH_FAILED_WAIT, NextStart, State};

const AT_ONCE: Duration = Duration::ZERO;

/// A keeper that loads the state before, and saves it after, every decision.
struct Keeper(TestInstall);

impl Keeper {
    /// Installed by hand: no state yet.
    fn new(versions: &[&str]) -> Self {
        Self(TestInstall::new(versions))
    }

    fn state(&self) -> State {
        self.0.restart()
    }

    fn change<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        let mut state = self.state();
        let result = change(&mut state);
        state.save(&self.0).unwrap();
        result
    }

    fn next_start(&self) -> NextStart {
        self.change(|state| state.next_start(&self.0))
    }

    #[track_caller]
    fn starts(&self, expected: &str, wait: Duration, switched: bool) {
        let expected = NextStart {
            version: version(expected),
            wait,
            switched,
        };
        assert_eq!(self.next_start(), expected);
    }

    /// Starts `expected` at once, without switching, and it crashes.
    #[track_caller]
    fn crashes(&self, expected: &str, times: u32) {
        for _ in 0..times {
            self.starts(expected, AT_ONCE, false);
            self.fail(expected);
        }
    }

    fn fail(&self, text: &str) {
        self.change(|state| state.failed(version(text), &format!("{text} crashed.")));
    }

    #[track_caller]
    fn runs_well(&self, expected: &str) {
        assert_eq!(self.next_start().version, version(expected));
        self.change(|state| state.healthy(version(expected)));
    }

    fn update(&self, text: &str) -> Result<(), String> {
        self.state().check_newer(version(text))?;
        self.0.add(text);
        self.change(|state| state.installed(version(text)))
    }

    #[track_caller]
    fn refuses(&self, text: &str, reason: &str) {
        let before = self.state();
        let why = self.update(text).expect_err("it was accepted");
        assert!(why.contains(reason), "{why}");
        // The function that switches refuses it as well, and changes nothing.
        let mut state = before.clone();
        assert!(state.installed(version(text)).is_err());
        assert_eq!(state, before);
    }

    /// Current, previous, proven, given up on.
    #[track_caller]
    fn is(&self, current: &str, previous: &str, proven: &str, rolled_back: &str) {
        let state = self.state();
        let text = |version: Option<_>| version.map_or(String::new(), |v| format!("{v}"));
        assert_eq!(
            [
                text(Some(state.current)),
                text(state.previous),
                text(state.proven),
                text(state.rolled_back.map(|failure| failure.version)),
            ],
            [current, previous, proven, rolled_back]
        );
    }
}

/// 1.0 works, then 1.1 is installed and given up on.
fn after_rollback() -> Keeper {
    let keeper = Keeper::new(&["1.0.0"]);
    keeper.runs_well("1.0.0");
    keeper.update("1.1.0").unwrap();
    keeper.is("1.1.0", "1.0.0", "1.0.0", "");
    keeper.crashes("1.1.0", MAX_FAILURES);
    keeper.starts("1.0.0", AT_ONCE, true);
    keeper
}

#[test]
fn a_crashing_update_is_rolled_back_and_not_installed_again() {
    let keeper = after_rollback();
    keeper.is("1.0.0", "1.1.0", "1.0.0", "1.1.0");
    let state = keeper.state();
    assert_eq!(state.attempts, 1);
    assert_eq!(state.rolled_back.unwrap().reason, "1.1.0 crashed.");

    keeper.refuses("1.1.0", "failed on this PC: 1.1.0 crashed.");
    keeper.refuses("1.0.5", "failed on this PC");
    keeper.refuses("1.0.0", "not newer than the installed");
    keeper.refuses("0.9.0", "not newer than the installed");
    keeper.change(|state| state.healthy(version("1.0.0")));
    keeper.refuses("1.1.0", "failed on this PC");

    keeper.update("1.2.0").unwrap();
    keeper.is("1.2.0", "1.0.0", "1.0.0", "");
}

#[test]
fn a_bad_update_after_a_bad_update_returns_to_the_good_version() {
    let keeper = Keeper::new(&["1.0.0"]);
    keeper.runs_well("1.0.0");
    keeper.update("1.1.0").unwrap();
    keeper.crashes("1.1.0", 2);
    // 1.2 arrives before 1.1 is rolled back.
    keeper.update("1.2.0").unwrap();
    keeper.is("1.2.0", "1.0.0", "1.0.0", "");
    keeper.crashes("1.2.0", MAX_FAILURES);
    keeper.starts("1.0.0", AT_ONCE, true);
    keeper.is("1.0.0", "1.2.0", "1.0.0", "1.2.0");
    keeper.refuses("1.1.0", "failed on this PC");
}

#[test]
fn when_both_fail_they_alternate_slowly() {
    let keeper = after_rollback();
    keeper.fail("1.0.0");
    keeper.crashes("1.0.0", MAX_FAILURES - 1);
    for _ in 0..3 {
        keeper.starts("1.1.0", BOTH_FAILED_WAIT, true);
        keeper.fail("1.1.0");
        keeper.refuses("1.1.0", "not newer");
        keeper.starts("1.0.0", BOTH_FAILED_WAIT, true);
        keeper.fail("1.0.0");
        keeper.refuses("1.1.0", "1.1.0 crashed.");
    }
    // One of them works after all, and is then started at once again.
    keeper.runs_well("1.1.0");
    keeper.is("1.1.0", "1.0.0", "1.1.0", "");
    keeper.starts("1.1.0", AT_ONCE, false);
    // Or a fix arrives.
    keeper.update("1.2.0").unwrap();
    keeper.is("1.2.0", "1.1.0", "1.1.0", "");
}

/// The PC goes down before the host can say anything, so only the saved attempts tell.
#[test]
fn a_crash_of_the_whole_pc_counts_as_a_failed_start() {
    let keeper = Keeper::new(&["1.0.0"]);
    keeper.runs_well("1.0.0");
    keeper.update("1.1.0").unwrap();
    for _ in 0..MAX_FAILURES {
        keeper.starts("1.1.0", AT_ONCE, false);
    }
    keeper.starts("1.0.0", AT_ONCE, true);
    let reason = keeper.state().rolled_back.unwrap().reason;
    assert_eq!(reason, "It did not keep running.");
}

/// An old reason about another version is not used for this one.
#[test]
fn a_reason_is_only_used_for_its_own_version() {
    let keeper = Keeper::new(&["1.0.0", "1.1.0"]);
    keeper.change(|state| {
        state.failed(version("1.1.0"), "Old.");
        state.last_failure.as_mut().unwrap().version = version("1.0.0");
        state.attempts = MAX_FAILURES;
    });
    keeper.starts("1.0.0", AT_ONCE, true);
    let failure = keeper.state().rolled_back.unwrap();
    assert_eq!(failure.version, version("1.1.0"));
    assert_eq!(failure.reason, "It did not keep running.");
}

#[test]
fn a_clean_stop_clears_the_attempts_but_proves_nothing() {
    let keeper = Keeper::new(&["1.0.0"]);
    keeper.runs_well("1.0.0");
    keeper.update("1.1.0").unwrap();
    for _ in 0..10 {
        keeper.crashes("1.1.0", 1);
        keeper.starts("1.1.0", AT_ONCE, false);
        let before = keeper.state();
        keeper.change(|state| state.stopped(version("1.1.0")));
        let after = keeper.state();
        assert_eq!(after.attempts, 0);
        assert_eq!(
            State {
                attempts: before.attempts,
                ..after
            },
            before
        );
    }
    keeper.is("1.1.0", "1.0.0", "1.0.0", "");
    keeper.update("1.2.0").unwrap();
    keeper.is("1.2.0", "1.0.0", "1.0.0", "");
}

#[test]
fn a_first_version_with_no_previous_keeps_trying_slowly() {
    let keeper = Keeper::new(&["1.0.0"]);
    keeper.is("1.0.0", "", "", "");
    keeper.crashes("1.0.0", MAX_FAILURES);
    for _ in 0..3 {
        keeper.starts("1.0.0", BOTH_FAILED_WAIT, false);
        keeper.fail("1.0.0");
    }
    keeper.is("1.0.0", "", "", "");
    // Nothing was ever proven, so the old one is kept as better than nothing.
    keeper.update("1.1.0").unwrap();
    keeper.is("1.1.0", "1.0.0", "", "");
}

#[test]
fn a_version_that_worked_for_weeks_and_broke_is_not_kept_as_the_good_one() {
    let keeper = Keeper::new(&["1.0.0"]);
    keeper.runs_well("1.0.0");
    keeper.update("1.1.0").unwrap();
    keeper.runs_well("1.1.0");
    keeper.is("1.1.0", "1.0.0", "1.1.0", "");
    keeper.crashes("1.1.0", MAX_FAILURES);
    keeper.starts("1.0.0", AT_ONCE, true);
    keeper.is("1.0.0", "1.1.0", "1.0.0", "1.1.0");
    keeper.update("1.2.0").unwrap();
    keeper.is("1.2.0", "1.0.0", "1.0.0", "");
}

#[test]
fn only_the_owner_can_allow_a_failed_version_again() {
    let keeper = after_rollback();
    keeper.change(|state| {
        let before = state.clone();
        state.allow_retry();
        assert_eq!(state.rolled_back, None);
        state.rolled_back = before.rolled_back.clone();
        assert_eq!(*state, before);
        state.allow_retry();
    });
    keeper.refuses("1.0.0", "not newer");
    keeper.update("1.1.0").unwrap();
    keeper.is("1.1.0", "1.0.0", "1.0.0", "");
    // It fails again, and is given up on again.
    keeper.crashes("1.1.0", MAX_FAILURES);
    keeper.starts("1.0.0", AT_ONCE, true);
    keeper.refuses("1.1.0", "failed on this PC");
}

/// The retried version can be the one marked as proven, which must not become its own previous.
#[test]
fn a_retried_version_never_becomes_its_own_previous() {
    let keeper = Keeper::new(&["1.0.0", "1.1.0"]);
    state("1.0.0", Some("1.1.0"), Some("1.1.0"))
        .save(&keeper.0)
        .unwrap();
    keeper.update("1.1.0").unwrap();
    keeper.is("1.1.0", "1.0.0", "", "");
}

#[test]
fn news_about_a_host_that_is_no_longer_current_is_ignored() {
    let keeper = after_rollback();
    let before = keeper.state();
    let old = version("1.1.0");
    keeper.change(|state| {
        state.healthy(old);
        state.stopped(old);
        state.failed(old, "Late.");
    });
    assert_eq!(keeper.state(), before);
}

/// The state was lost with three versions installed, and the two newest are both bad.
#[test]
fn an_older_good_version_is_found_when_both_fail() {
    let keeper = Keeper::new(&["0.8.0", "0.9.0", "1.0.0", "1.1.0", "1.2.0"]);
    keeper.0.damage("1.0.0");
    keeper.is("1.2.0", "1.1.0", "1.1.0", "");
    keeper.crashes("1.2.0", MAX_FAILURES);
    keeper.starts("1.1.0", AT_ONCE, true);
    keeper.fail("1.1.0");
    keeper.crashes("1.1.0", MAX_FAILURES - 1);
    // 1.0 is damaged, so 0.9 is next. 1.2 stays given up on.
    keeper.starts("0.9.0", AT_ONCE, true);
    keeper.is("0.9.0", "1.2.0", "0.9.0", "1.2.0");
    keeper.refuses("1.1.0", "failed on this PC");
    keeper.crashes("0.9.0", MAX_FAILURES - 1);
    keeper.starts("0.8.0", AT_ONCE, true);
    keeper.is("0.8.0", "1.2.0", "0.8.0", "1.2.0");
    keeper.crashes("0.8.0", MAX_FAILURES - 1);
    // Nothing older is left.
    keeper.starts("1.2.0", BOTH_FAILED_WAIT, true);
    keeper.starts("0.8.0", BOTH_FAILED_WAIT, true);
    // The next update keeps the old one, not a version that failed.
    keeper.update("1.3.0").unwrap();
    keeper.is("1.3.0", "0.8.0", "0.8.0", "");
}

/// `previous` was damaged and dropped, but an older version is still there.
#[test]
fn an_older_version_is_found_when_there_is_no_previous() {
    let keeper = Keeper::new(&["0.9.0", "1.0.0", "1.1.0"]);
    keeper.is("1.1.0", "1.0.0", "1.0.0", "");
    keeper.change(|_| ());
    keeper.0.damage("1.0.0");
    keeper.is("1.1.0", "", "", "");
    keeper.crashes("1.1.0", MAX_FAILURES);
    keeper.starts("0.9.0", AT_ONCE, true);
    keeper.is("0.9.0", "1.1.0", "0.9.0", "1.1.0");
}

/// The version given up on was damaged and dropped. It must still not be installed again.
#[test]
fn a_dropped_version_stays_given_up_on() {
    let keeper = after_rollback();
    keeper.0.add("0.9.0");
    keeper.0.damage("1.1.0");
    keeper.is("1.0.0", "", "1.0.0", "1.1.0");
    keeper.crashes("1.0.0", MAX_FAILURES - 1);
    keeper.starts("0.9.0", AT_ONCE, true);
    keeper.is("0.9.0", "", "0.9.0", "1.1.0");
    keeper.refuses("1.1.0", "failed on this PC");
}

/// Tries long random histories against the rules that must always hold.
#[test]
fn random_histories_keep_the_rules() {
    let install = TestInstall::new(&["1.0.0", "1.1.0", "1.2.0"]);
    let mut seed = 1_u32;
    let mut random = |below: u32| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 16) % below
    };
    let mut state = State::recover(&install).unwrap();
    let mut quick_starts = 0;
    for step in 0..2_000 {
        let any = version(&format!("1.{}.0", random(8)));
        match random(20) {
            0 => state.healthy(any),
            1 => state.stopped(any),
            2 => state.failed(any, "It stopped."),
            3 if random(10) == 0 => state.allow_retry(),
            4 if random(10) == 0 => {
                let given_up = state.rolled_back.clone();
                let allowed = any > state.current && given_up.is_none_or(|f| any > f.version);
                assert_eq!(state.installed(any).is_ok(), allowed);
                quick_starts = 0;
            }
            5.. => {
                let before = state.clone();
                let next = state.next_start(&install);
                assert_eq!(next.version, state.current);
                assert_eq!(next.switched, state.current != before.current);
                quick_starts = if next.wait.is_zero() {
                    quick_starts + 1
                } else {
                    0
                };
            }
            _ => {}
        }
        if state.attempts == 0 || state.rolled_back.is_none() {
            quick_starts = 0;
        }
        // At most each of the installed versions gets its three quick starts.
        assert!(quick_starts <= 5 * MAX_FAILURES, "step {step}: {state:?}");
        state.save(&install).expect("the fields no longer agree");
    }
}
