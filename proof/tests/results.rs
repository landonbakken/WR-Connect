use wr_connect_proof::cli::Previous;
use wr_connect_proof::results::{ClipCheck, EncodeStats, Results, State, Step};
use wr_connect_proof::screen::{Observation, ScreenKind};

fn observation() -> Observation {
    Observation {
        desktop: "Winlogon".into(),
        session: 1,
        signed_in: true,
        locked: false,
        uac_prompt: true,
        login_program: false,
        fresh_boot: false,
    }
}

fn next(r: &mut Results, kind: ScreenKind, visit: u32) -> Option<(usize, Step)> {
    r.begin_next(kind, visit, &observation(), "now")
}

/// Runs every check the results ask for, failing the listed ones. Returns the order.
fn run_all(r: &mut Results, kind: ScreenKind, visit: u32, failing: &[Step]) -> Vec<Step> {
    let mut order = Vec::new();
    while let Some((attempt, step)) = next(r, kind, visit) {
        let state = if failing.contains(&step) {
            State::Fail
        } else {
            State::Pass
        };
        r.finish(attempt, step, state, String::new());
        order.push(step);
        assert!(order.len() < 100, "never ends");
    }
    order
}

#[test]
fn software_encoding_runs_only_if_hardware_fails() {
    let mut r = Results::default();
    assert_eq!(
        run_all(&mut r, ScreenKind::Uac, 1, &[]),
        [
            Step::Mouse,
            Step::Keyboard,
            Step::Capture,
            Step::HardwareEncode
        ]
    );
    let a = r.best(ScreenKind::Uac).unwrap();
    assert!(a.perfect() && !a.open);
    assert_eq!(a.state(Step::SoftwareEncode), Some(State::NotNeeded));
    assert_eq!(next(&mut r, ScreenKind::Uac, 2), None, "done for good");

    let mut r = Results::default();
    let order = run_all(&mut r, ScreenKind::Lock, 1, &[Step::HardwareEncode]);
    assert_eq!(order[4], Step::SoftwareEncode);
}

#[test]
fn one_failure_does_not_hide_the_others() {
    let mut r = Results::default();
    let order = run_all(&mut r, ScreenKind::Uac, 1, &Step::ORDER);
    assert_eq!(order[..5], Step::ORDER);
    assert_eq!(order.len(), 10, "tried twice while the screen stays up");
}

#[test]
fn attempts_are_limited() {
    let mut r = Results::default();
    for visit in 1..50 {
        run_all(&mut r, ScreenKind::Uac, visit, &[Step::Mouse]);
    }
    assert_eq!(r.attempts.len(), 6);

    let mut r = Results::default();
    for visit in 1..50 {
        if let Some((a, step)) = next(&mut r, ScreenKind::Uac, visit) {
            r.finish(a, step, State::Interrupted, String::new());
        }
    }
    assert_eq!(r.attempts.len(), 20);
}

#[test]
fn an_interrupted_screen_is_tested_again() {
    let mut r = Results::default();
    let (a, step) = next(&mut r, ScreenKind::Uac, 1).unwrap();
    r.finish(a, step, State::Interrupted, String::new());
    assert!(r.best(ScreenKind::Uac).unwrap().interrupted());
    run_all(&mut r, ScreenKind::Uac, 2, &[]);
    let best = r.best(ScreenKind::Uac).unwrap();
    assert!(best.perfect());
    assert_eq!(best.number, 2);
}

#[test]
fn switching_screens_between_checks_closes_the_attempt() {
    let mut r = Results::default();
    let (a, step) = next(&mut r, ScreenKind::Uac, 1).unwrap();
    r.finish(a, step, State::Pass, String::new());
    run_all(&mut r, ScreenKind::Desktop, 2, &[]);
    let uac = r.best(ScreenKind::Uac).unwrap();
    assert!(!uac.open && uac.interrupted());
}

fn died_during_hardware(previous: Previous, session: u32) -> Results {
    let mut r = Results::default();
    loop {
        let (a, step) = next(&mut r, ScreenKind::Lock, 7).unwrap();
        if step == Step::HardwareEncode {
            break;
        }
        r.finish(a, step, State::Pass, String::new());
    }
    r.recover(previous, session);
    r
}

#[test]
fn a_crash_is_a_failure_and_the_rest_still_runs() {
    for previous in [Previous::Crashed, Previous::Hung] {
        let mut r = died_during_hardware(previous, 1);
        let a = &r.attempts[0];
        assert_eq!(a.state(Step::HardwareEncode), Some(State::Fail));
        assert!(a.open);
        assert_eq!(
            next(&mut r, ScreenKind::Lock, 1),
            Some((0, Step::SoftwareEncode))
        );
    }
}

#[test]
fn a_restart_or_new_session_is_not_a_failure() {
    for r in [
        died_during_hardware(Previous::Stopped, 1),
        died_during_hardware(Previous::Crashed, 2),
    ] {
        let a = &r.attempts[0];
        assert_eq!(a.state(Step::HardwareEncode), Some(State::Interrupted));
        assert!(!a.open);
    }
}

#[test]
fn results_survive_saving() {
    let r = died_during_hardware(Previous::Crashed, 1);
    let text = serde_json::to_string(&r).unwrap();
    assert_eq!(serde_json::from_str::<Results>(&text).unwrap(), r);
}

fn stats() -> EncodeStats {
    EncodeStats {
        encoder: "Test encoder".into(),
        source: "the real screen".into(),
        frames_in: 600,
        frames_out: 600,
        bytes: 1_000_000,
        average_ms: 5.0,
        max_ms: 9.0,
        fps: 60.0,
        clip: ClipCheck::ShowsPicture,
    }
}

#[test]
fn encoding_is_judged_by_what_came_out() {
    assert_eq!(stats().outcome(None).0, State::Pass);
    let bad = [
        EncodeStats {
            frames_out: 0,
            ..stats()
        },
        EncodeStats {
            bytes: 0,
            ..stats()
        },
        EncodeStats {
            frames_out: 500,
            ..stats()
        },
        EncodeStats {
            fps: 41.0,
            ..stats()
        },
        EncodeStats {
            clip: ClipCheck::Black,
            ..stats()
        },
    ];
    for s in bad {
        assert_eq!(s.outcome(None).0, State::Fail, "{s:?}");
    }
    let (state, detail) = stats().outcome(Some("capture broke"));
    assert_eq!(state, State::Fail);
    assert!(detail.contains("capture broke"));
}

#[test]
fn a_clip_that_was_not_checked_is_not_a_pass() {
    let unchecked = EncodeStats {
        clip: ClipCheck::NotChecked("no headers".into()),
        ..stats()
    };
    let (state, detail) = unchecked.outcome(None);
    assert_eq!(state, State::Unverified);
    assert!(detail.starts_with("encoded but not verified"), "{detail}");
    assert!(detail.contains("no headers"), "{detail}");

    let slow = EncodeStats {
        fps: 41.0,
        ..unchecked
    };
    assert_eq!(slow.outcome(None).0, State::Fail, "a real fault wins");
}

#[test]
fn a_black_screen_is_not_blamed_on_the_encoder() {
    let black = EncodeStats {
        clip: ClipCheck::SourceBlack,
        ..stats()
    };
    let (state, detail) = black.outcome(None);
    assert_eq!(state, State::Pass);
    assert!(detail.contains("as the captured screen was"), "{detail}");
}

#[test]
fn unverified_hardware_encoding_also_tries_software() {
    let mut r = Results::default();
    loop {
        let (a, step) = next(&mut r, ScreenKind::Lock, 1).unwrap();
        if step == Step::HardwareEncode {
            r.finish(a, step, State::Unverified, String::new());
            break;
        }
        r.finish(a, step, State::Pass, String::new());
    }
    assert_eq!(
        next(&mut r, ScreenKind::Lock, 1),
        Some((0, Step::SoftwareEncode))
    );
    r.finish(0, Step::SoftwareEncode, State::Pass, String::new());
    assert!(!r.attempts[0].perfect());
    assert_eq!(
        next(&mut r, ScreenKind::Lock, 1),
        Some((1, Step::Mouse)),
        "tried again"
    );
}

#[test]
fn a_login_screen_that_was_not_ready_gets_more_tries_but_not_endless_ones() {
    let login = ScreenKind::LoginAfterRestart;
    let mut r = Results::default();
    run_all(&mut r, login, 1, &Step::ORDER);
    assert_eq!(r.attempts.len(), 3);
    for visit in 2..50 {
        run_all(&mut r, login, visit, &Step::ORDER);
    }
    assert_eq!(r.attempts.len(), 6);
}

#[test]
fn a_new_agent_starts_counting_showings_again() {
    let mut r = Results::default();
    for _ in 0..2 {
        let (a, step) = next(&mut r, ScreenKind::Lock, 2).unwrap();
        r.finish(a, step, State::Interrupted, String::new());
    }
    assert_eq!(next(&mut r, ScreenKind::Lock, 2), None);
    r.recover(Previous::Stopped, 1);
    assert!(next(&mut r, ScreenKind::Lock, 2).is_some());
}
