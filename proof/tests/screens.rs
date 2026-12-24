use std::time::Duration;
use wr_connect_proof::screen::{Observation, ScreenKind, Seen, classify};

fn seen(desktop: &str, signed_in: bool, locked: bool, uac: bool, fresh_boot: bool) -> Seen {
    classify(&Observation {
        desktop: desktop.into(),
        session: 1,
        signed_in,
        locked,
        uac_prompt: uac,
        login_program: true,
        fresh_boot,
    })
}

#[test]
fn the_three_required_screens() {
    assert_eq!(
        seen("Winlogon", true, false, true, false),
        Seen::Screen(ScreenKind::Uac)
    );
    assert_eq!(
        seen("Winlogon", true, true, false, false),
        Seen::Screen(ScreenKind::Lock)
    );
    assert_eq!(
        seen("Winlogon", false, false, false, true),
        Seen::Screen(ScreenKind::LoginAfterRestart)
    );
}

#[test]
fn similar_screens_are_not_mixed_up() {
    assert_eq!(
        seen("Winlogon", false, false, false, false),
        Seen::Screen(ScreenKind::LoginAfterSignOut)
    );
    assert_eq!(
        seen("Default", true, true, false, false),
        Seen::Screen(ScreenKind::LockCover)
    );
    assert_eq!(
        seen("Winlogon", true, true, true, false),
        Seen::Screen(ScreenKind::Lock),
        "locking while a UAC prompt is open"
    );
    assert_eq!(
        seen("Default", true, false, false, false),
        Seen::Screen(ScreenKind::Desktop)
    );
}

#[test]
fn other_screens_are_never_counted() {
    for other in [
        seen("Winlogon", true, false, false, false), // Ctrl+Alt+Del
        seen("Default", true, false, true, false),   // UAC without the secure screen
        seen("Screen-saver", true, true, false, false),
        seen("", true, false, false, false),
    ] {
        assert!(matches!(other, Seen::Other(_)));
    }
}

#[test]
fn an_empty_screen_during_start_up_is_not_the_login_screen() {
    for desktop in ["Default", "Winlogon"] {
        for fresh_boot in [true, false] {
            let o = Observation {
                desktop: desktop.into(),
                session: 1,
                signed_in: false,
                locked: false,
                uac_prompt: false,
                login_program: false,
                fresh_boot,
            };
            assert!(matches!(classify(&o), Seen::Other(_)), "{o:?}");
        }
    }
}

const fn secs(s: u64) -> Duration {
    Duration::from_secs(s)
}

#[test]
fn login_screens_must_settle_for_longer() {
    for kind in [ScreenKind::LoginAfterRestart, ScreenKind::LoginAfterSignOut] {
        assert!(!kind.ready(secs(19), None));
        assert!(kind.ready(secs(20), None));
    }
    for kind in [ScreenKind::Uac, ScreenKind::Lock, ScreenKind::Desktop] {
        assert!(!kind.ready(Duration::from_millis(900), None));
        assert!(kind.ready(secs(1), None));
    }
}

#[test]
fn login_retries_are_spaced_out() {
    let login = ScreenKind::LoginAfterRestart;
    assert!(!login.ready(secs(60), Some(secs(0))));
    assert!(!login.ready(secs(60), Some(secs(14))));
    assert!(login.ready(secs(60), Some(secs(15))));
    assert!(!login.ready(secs(5), Some(secs(15))), "still settling");
    // A UAC prompt closes by itself, so its retry comes at once.
    assert!(ScreenKind::Uac.ready(secs(30), Some(secs(0))));
}
