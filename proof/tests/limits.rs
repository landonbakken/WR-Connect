use wr_connect_proof::limits::{InstallState, MAX_HOURS, MAX_STARTS, expired, remaining};

const INSTALLED: u64 = 1_700_000_000;
const DAY: u64 = MAX_HOURS * 3600;

fn state(starts: u32) -> InstallState {
    InstallState {
        installed_at: INSTALLED,
        starts,
        run_folder: "run-1".into(),
    }
}

#[test]
fn runs_until_the_time_limit() {
    assert_eq!(expired(&state(1), INSTALLED, 0), None);
    assert_eq!(expired(&state(1), INSTALLED + DAY - 1, 0), None);
    assert!(expired(&state(1), INSTALLED + DAY, 0).is_some());
}

#[test]
fn runs_until_the_start_limit() {
    assert_eq!(expired(&state(MAX_STARTS), INSTALLED, 0), None);
    assert!(expired(&state(MAX_STARTS + 1), INSTALLED, 0).is_some());
}

#[test]
fn a_clock_set_back_does_not_keep_it_running() {
    assert_eq!(expired(&state(1), INSTALLED - 5000, 60), None);
    assert!(expired(&state(1), INSTALLED - 5000, DAY).is_some());
}

#[test]
fn remaining_never_underflows() {
    assert_eq!(
        remaining(&state(1), INSTALLED + 3600),
        "23 h 0 min or 9 more starts"
    );
    assert_eq!(
        remaining(&state(99), INSTALLED + 9 * DAY),
        "0 h 0 min or 0 more starts"
    );
}
