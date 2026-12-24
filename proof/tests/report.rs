use wr_connect_proof::report::{overall, render, verdict};
use wr_connect_proof::results::{Attempt, Results, State, Step, StepRecord};
use wr_connect_proof::screen::ScreenKind;

fn attempt(kind: ScreenKind, states: [State; 5]) -> Attempt {
    Attempt {
        kind,
        number: 1,
        visit: 1,
        started: "2026-01-02 03:04:05".into(),
        desktop: "Winlogon".into(),
        session: 1,
        signed_in: kind != ScreenKind::LoginAfterRestart,
        open: false,
        steps: Step::ORDER
            .into_iter()
            .zip(states)
            .map(|(step, state)| StepRecord {
                step,
                state,
                detail: format!("detail of {}", step.title()),
            })
            .collect(),
    }
}

use State::{Fail, Interrupted, NotNeeded, Pass, Unverified};
const GOOD: [State; 5] = [Pass, Pass, Pass, Pass, NotNeeded];
const SOFTWARE: [State; 5] = [Pass, Pass, Pass, Fail, Pass];

fn say(states: [State; 5]) -> String {
    verdict(Some(&attempt(ScreenKind::Uac, states)))
}

#[test]
fn verdicts_are_plain() {
    assert_eq!(say(GOOD), "WORKS with hardware encoding");
    assert_eq!(say(SOFTWARE), "WORKS, but only with software encoding");
    assert_eq!(
        say([Fail, Pass, Fail, Fail, Fail]),
        "PROBLEM - did not work: Mouse, Screen capture, Encoding"
    );
    assert!(say([Pass, Pass, Pass, Interrupted, Pass]).starts_with("NOT FINISHED"));
    assert!(say([Pass, Pass, Pass, Fail, Interrupted]).starts_with("NOT FINISHED"));
    assert!(verdict(None).starts_with("NOT TESTED"));
    let mut open = attempt(ScreenKind::Uac, GOOD);
    open.open = true;
    assert!(verdict(Some(&open)).starts_with("STILL RUNNING"));
}

#[test]
fn a_short_attempt_is_not_a_pass() {
    let mut short = attempt(ScreenKind::Uac, GOOD);
    short.steps.truncate(2);
    assert!(verdict(Some(&short)).starts_with("NOT FINISHED"));
}

fn all(states: [[State; 5]; 3]) -> Results {
    Results {
        attempts: ScreenKind::REQUIRED
            .into_iter()
            .zip(states)
            .map(|(kind, s)| attempt(kind, s))
            .collect(),
    }
}

#[test]
fn the_overall_result() {
    assert!(overall(&Results::default()).starts_with("Not complete: 0 of 3"));
    assert_eq!(
        overall(&all([GOOD; 3])),
        "All 3 screens work with hardware encoding."
    );
    assert!(overall(&all([GOOD, SOFTWARE, GOOD])).contains("at least one needs software"));
    let bad = [Pass, Fail, Pass, Pass, NotNeeded];
    assert!(overall(&all([GOOD, bad, GOOD])).starts_with("1 of 3 screens have a problem"));
    let mut missing = all([GOOD; 3]);
    missing.attempts.pop();
    assert!(overall(&missing).starts_with("Not complete: 2 of 3"));
}

#[test]
fn an_extra_screen_never_counts_as_a_required_one() {
    let results = Results {
        attempts: vec![attempt(ScreenKind::LoginAfterSignOut, GOOD)],
    };
    assert!(overall(&results).starts_with("Not complete: 0 of 3"));
}

#[test]
fn every_check_on_every_screen_has_a_line() {
    let text = render(&all([GOOD, SOFTWARE, GOOD]), &["About this PC".into()]);
    for kind in ScreenKind::REQUIRED {
        for step in Step::ORDER {
            let line = format!("{} - {}: detail of", kind.title(), step.title());
            assert!(text.contains(&line), "{line}");
        }
    }
    assert!(text.contains("PASS         UAC prompt - Mouse"));
    assert!(text.contains("FAIL         Lock screen - Hardware encoding"));
    assert!(text.contains("signed in: no"));
    assert!(text.contains("About this PC"));
}

#[test]
fn the_best_try_is_shown_and_named() {
    let mut results = all([SOFTWARE, GOOD, GOOD]);
    let mut second = attempt(ScreenKind::Uac, GOOD);
    second.number = 2;
    results.attempts.push(second);
    let text = render(&results, &[]);
    assert!(text.contains("This is try 2 of 2"));
    assert!(text.contains("All 3 screens work with hardware encoding."));
}

#[test]
fn unverified_video_is_never_called_working_hardware() {
    let fallback = [Pass, Pass, Pass, Unverified, Pass];
    assert!(say(fallback).starts_with("WORKS with software encoding. Hardware encoding ran"));
    assert!(overall(&all([GOOD, fallback, GOOD])).contains("at least one needs software"));

    for neither in [
        [Pass, Pass, Pass, Unverified, Unverified],
        [Pass, Pass, Pass, Unverified, Fail],
        [Pass, Pass, Pass, Fail, Unverified],
    ] {
        assert!(say(neither).starts_with("NOT VERIFIED"));
        let results = all([GOOD, neither, GOOD]);
        assert!(overall(&results).starts_with("1 of 3 screens made video that could not"));
        assert!(render(&results, &[]).contains("NOT VERIFIED Lock screen - "));
    }
    assert!(say([Pass, Fail, Pass, Unverified, Pass]).starts_with("PROBLEM"));
    assert!(say([Pass, Pass, Pass, Unverified, Interrupted]).starts_with("NOT FINISHED"));
}
