//! Reading, writing and rebuilding `state.json`, and power cuts between steps.

mod common;

use common::{TestInstall, state, version};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use wr_connect_update::installed::{Problem, check_program};
use wr_connect_update::layout::Layout;
use wr_connect_update::state::{Loaded, MAX_REASON_BYTES, MAX_STATE_BYTES, State};

fn valid() -> Value {
    serde_json::to_value(state("1.1.0", Some("1.0.0"), Some("1.0.0"))).unwrap()
}

/// A link to a folder. On Windows a junction, because it needs no special rights.
fn link_folder(target: &Path, link: &Path) {
    #[cfg(windows)]
    {
        let done = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([link, target])
            .output()
            .unwrap();
        assert!(done.status.success(), "{done:?}");
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
}

#[test]
fn a_saved_state_is_read_back() {
    let install = TestInstall::new(&["1.0.0", "1.1.0"]);
    let mut saved = state("1.1.0", Some("1.0.0"), Some("1.0.0"));
    saved.failed(version("1.1.0"), "It \"stopped\"\n\0 é.");
    for attempts in 0..3 {
        saved.attempts = attempts;
        saved.save(&install).unwrap();
        assert_eq!(install.restart(), saved);
    }
    let files: Vec<_> = fs::read_dir(&install.data_folder).unwrap().collect();
    assert_eq!(files.len(), 1, "{files:?}");
}

#[test]
fn a_state_can_be_replaced_while_it_is_being_read() {
    let install = TestInstall::new(&["1.0.0"]);
    let mut saved = state("1.0.0", None, None);
    saved.save(&install).unwrap();
    let _reader = fs::File::open(install.state_file()).unwrap();
    saved.attempts = 1;
    saved.save(&install).unwrap();
    assert_eq!(install.restart(), saved);
}

#[test]
fn a_missing_state_is_not_a_problem() {
    let install = TestInstall::new(&["1.0.0"]);
    let expected = Loaded {
        state: state("1.0.0", None, None),
        problem: None,
    };
    assert_eq!(State::load(&install), Ok(expected.clone()));
    fs::remove_dir(&install.data_folder).unwrap();
    assert_eq!(State::load(&install), Ok(expected));
}

#[test]
fn an_inconsistent_state_or_missing_folder_cannot_be_saved() {
    let install = TestInstall::new(&["1.0.0"]);
    let good = state("1.0.0", None, None);
    good.save(&install).unwrap();
    let bad = state("1.0.0", Some("1.0.0"), None);
    assert!(bad.save(&install).unwrap_err().contains("the same"));
    let mut large = good.clone();
    large.failed(version("1.0.0"), "");
    large.last_failure.as_mut().unwrap().reason = "x".repeat(MAX_STATE_BYTES as usize);
    assert!(large.save(&install).unwrap_err().contains("too large"));
    assert_eq!(install.restart(), good);

    let nowhere = Layout::new(Path::new("no-such-folder"), Path::new("no-such-folder"));
    assert!(good.save(&nowhere).unwrap_err().contains("not be saved"));
}

#[test]
fn damaged_states_are_refused_and_rebuilt() {
    let install = TestInstall::new(&["1.0.0", "1.1.0"]);
    let whole = valid().to_string();
    install.write_state(&whole);
    assert_eq!(State::load(&install).unwrap().problem, None);

    let mut damaged: Vec<Vec<u8>> = (0..whole.len())
        .map(|length| whole.as_bytes()[..length].to_vec())
        .collect();
    damaged.push(vec![0; whole.len()]);
    damaged.push(b"\xff\xfe".to_vec());
    damaged.push("[".repeat(60_000).into_bytes());
    damaged.push(format!("{whole}x").into_bytes());
    let mut large = whole.clone().into_bytes();
    large.resize(MAX_STATE_BYTES as usize, b' ');
    install.write_state(&large);
    assert_eq!(State::load(&install).unwrap().problem, None);
    large.push(b' ');
    damaged.push(large);
    for (field, value) in [
        ("format", json!(0)),
        ("format", json!(2)),
        ("current", json!(null)),
        ("current", json!("..")),
        ("current", json!("1.0.0")),
        ("previous", json!("1.1.0")),
        ("proven", json!("0.9.0")),
        ("attempts", json!(-1)),
        ("attempts", json!(4_294_967_296_u64)),
        ("last_failure", json!({"version": "1.0.0"})),
        ("rolled_back", json!("1.0.0")),
    ] {
        let mut json = valid();
        json[field] = value;
        damaged.push(json.to_string().into_bytes());
    }
    for content in damaged {
        install.write_state(&content);
        let loaded = State::load(&install).unwrap();
        let why = loaded.problem.expect("the damage was not noticed");
        assert!(why.contains("damaged") && why.len() < 200, "{why}");
        assert_eq!(loaded.state, state("1.1.0", Some("1.0.0"), Some("1.0.0")));
    }
}

#[test]
fn a_long_reason_is_cut_between_characters() {
    let install = TestInstall::new(&["1.0.0"]);
    let long = "é".repeat(MAX_REASON_BYTES) + "x";
    let mut kept = state("1.0.0", None, None);
    kept.failed(version("1.0.0"), &format!("x{long}"));
    let reason = kept.last_failure.clone().unwrap().reason;
    assert_eq!(reason.len(), MAX_REASON_BYTES - 1);

    let mut json = serde_json::to_value(&kept).unwrap();
    json["last_failure"]["reason"] = format!("x{long}").into();
    install.write_state(json.to_string());
    assert_eq!(install.restart(), kept);
}

/// The reason, which must not be a temporary one.
#[track_caller]
fn why_unusable(install: &TestInstall, text: &str) -> String {
    match check_program(install, version(text)) {
        Err(Problem::Damaged(why)) => why,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_program_that_is_missing_or_changed_is_not_usable() {
    let install = TestInstall::new(&["1.0.0"]);
    let v = version("1.0.0");
    let good_hash = fs::read_to_string(install.host_hash(v)).unwrap();
    check_program(&install, v).unwrap();
    for bad in [
        String::new(),
        good_hash[1..].into(),
        format!("{good_hash}\n"),
        good_hash.to_uppercase(),
        "0".repeat(64),
        "0".repeat(100_000),
    ] {
        fs::write(install.host_hash(v), bad).unwrap();
        why_unusable(&install, "1.0.0");
    }
    fs::write(install.host_hash(v), good_hash).unwrap();
    check_program(&install, v).unwrap();
    install.damage("1.0.0");
    assert!(why_unusable(&install, "1.0.0").contains("match"));
    fs::remove_file(install.host_exe(v)).unwrap();
    why_unusable(&install, "1.0.0");
    fs::create_dir(install.host_exe(v)).unwrap();
    why_unusable(&install, "1.0.0");
    why_unusable(&install, "2.0.0");
}

#[test]
fn a_damaged_current_program_is_replaced_by_the_previous_one() {
    // The older one is found too. The newer one was never recorded, so it comes last.
    let install = TestInstall::new(&["0.9.0", "1.0.0", "1.1.0"]);
    install.write_state(valid().to_string());
    install.damage("1.1.0");
    let loaded = State::load(&install).unwrap();
    assert!(loaded.problem.unwrap().contains("1.1.0"));
    let expected = state("1.0.0", Some("0.9.0"), Some("1.0.0"));
    assert_eq!(loaded.state, expected);
}

/// 1.0 is current and proven. 1.1 was rolled back and is still there.
fn rolled_back_state() -> State {
    let mut saved = state("1.1.0", Some("1.0.0"), Some("1.0.0"));
    saved.failed(version("1.1.0"), "It crashed.");
    saved.attempts = 3;
    let nowhere = Layout::new(Path::new("no-such-folder"), Path::new("no-such-folder"));
    saved.next_start(&nowhere, false);
    assert_eq!(saved.current, version("1.0.0"));
    assert_eq!(saved.rolled_back, saved.last_failure);
    saved
}

#[test]
fn a_rolled_back_version_is_chosen_only_if_there_is_no_other() {
    let install = TestInstall::new(&["0.9.0", "1.0.0", "1.1.0"]);
    let saved = rolled_back_state();
    saved.save(&install).unwrap();
    fs::remove_file(install.host_exe(version("1.0.0"))).unwrap();
    let mut expected = saved.clone();
    expected.attempts = 0;
    expected.current = version("0.9.0");
    expected.proven = None;
    assert_eq!(install.restart(), expected);
    assert_eq!(State::load_anyway(&install).unwrap().state, expected);

    install.damage("0.9.0");
    (expected.current, expected.previous) = (version("1.1.0"), None);
    let mut loaded = install.restart();
    assert_eq!(loaded, expected);
    // It is still not downloaded again.
    assert!(loaded.check_newer(version("1.1.0")).is_err());
    loaded.allow_retry();
    assert!(loaded.check_newer(version("1.1.0")).is_err());
}

/// Real locks, as antivirus and backup programs make them.
#[cfg(windows)]
mod locks {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;
    use std::time::Duration;

    /// Nothing else can open, replace or delete the file until this is dropped.
    fn lock(path: &Path) -> fs::File {
        let mut options = fs::File::options();
        options.read(true).share_mode(0).open(path).unwrap()
    }

    #[track_caller]
    fn assert_temporary(install: &TestInstall) {
        let result = State::load(install);
        assert!(matches!(result, Err(Problem::Temporary(_))), "{result:?}");
    }

    #[test]
    fn a_locked_state_file_does_not_bring_back_a_rolled_back_version() {
        let install = TestInstall::new(&["1.0.0", "1.1.0"]);
        let saved = rolled_back_state();
        saved.save(&install).unwrap();
        let held = lock(&install.state_file());
        assert_temporary(&install);
        // Only when asked for is it treated as lost.
        let guess = State::load_anyway(&install).unwrap();
        assert_eq!(guess.state.current, version("1.1.0"));
        assert!(guess.problem.unwrap().contains("cannot be read"));
        drop(held);
        assert_eq!(install.restart(), saved);
    }

    #[test]
    fn a_locked_current_program_does_not_lose_the_rollback() {
        let install = TestInstall::new(&["1.0.0", "1.1.0"]);
        let saved = rolled_back_state();
        saved.save(&install).unwrap();
        for file in [
            install.host_exe(version("1.0.0")),
            install.host_hash(version("1.0.0")),
        ] {
            let held = lock(&file);
            assert_temporary(&install);
            // The only other version is the one that failed. The good one is kept for later.
            let mut expected = saved.clone();
            expected.attempts = 0;
            expected.current = version("1.1.0");
            expected.previous = Some(version("1.0.0"));
            assert_eq!(State::load_anyway(&install).unwrap().state, expected);
            // An older one that works is better.
            install.add("0.9.0");
            expected.current = version("0.9.0");
            assert_eq!(State::load_anyway(&install).unwrap().state, expected);
            fs::remove_dir_all(install.version_folder(version("0.9.0"))).unwrap();
            drop(held);
            assert_eq!(install.restart(), saved);
        }
    }

    #[test]
    fn a_locked_previous_program_is_kept() {
        let install = TestInstall::new(&["1.0.0", "1.1.0"]);
        install.write_state(valid().to_string());
        let _held = lock(&install.host_exe(version("1.0.0")));
        let expected = state("1.1.0", Some("1.0.0"), Some("1.0.0"));
        assert_eq!(install.restart(), expected);
    }

    #[test]
    fn a_rebuild_waits_for_a_locked_version() {
        let install = TestInstall::new(&["1.0.0", "1.1.0"]);
        let held = lock(&install.host_exe(version("1.1.0")));
        assert_temporary(&install);
        let guess = State::load_anyway(&install).unwrap().state;
        assert_eq!(guess, state("1.0.0", None, None));
        drop(held);
        let expected = state("1.1.0", Some("1.0.0"), Some("1.0.0"));
        assert_eq!(install.restart(), expected);

        let _both = ["1.0.0", "1.1.0"].map(|v| lock(&install.host_exe(version(v))));
        assert!(State::load_anyway(&install).is_err());
    }

    #[test]
    fn saving_waits_for_a_short_lock_and_fails_after_a_long_one() {
        let install = TestInstall::new(&["1.0.0"]);
        let old = state("1.0.0", None, None);
        old.save(&install).unwrap();
        let new = state("1.0.0", None, Some("1.0.0"));
        let held = lock(&install.state_file());
        assert!(new.save(&install).unwrap_err().contains("not be saved"));
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(held);
        });
        new.save(&install).unwrap();
        release.join().unwrap();
        assert_eq!(install.restart(), new);
    }

    #[test]
    fn a_failed_save_leaves_the_old_state() {
        let install = TestInstall::new(&["1.0.0"]);
        let old = state("1.0.0", None, None);
        old.save(&install).unwrap();
        let held = lock(&install.state_file());
        let new = state("1.0.0", None, Some("1.0.0"));
        new.save(&install).unwrap_err();
        drop(held);
        assert_eq!(install.restart(), old);
    }
}

#[test]
fn a_damaged_previous_program_is_only_dropped() {
    let install = TestInstall::new(&["1.0.0", "1.1.0"]);
    let mut json = valid();
    json["attempts"] = 2.into();
    install.write_state(json.to_string());
    install.damage("1.0.0");
    let mut expected = state("1.1.0", None, None);
    expected.attempts = 2;
    assert_eq!(install.restart(), expected);

    json["proven"] = "1.1.0".into();
    install.write_state(json.to_string());
    expected.proven = Some(version("1.1.0"));
    assert_eq!(install.restart(), expected);
}

#[test]
fn recovery_picks_the_two_newest_usable_versions() {
    let install = TestInstall::new(&["0.9.0", "0.10.0", "0.2.0", "1.0.0"]);
    install.damage("1.0.0");
    assert_eq!(
        install.rebuilt().unwrap().state,
        state("0.10.0", Some("0.9.0"), Some("0.9.0"))
    );
}

#[test]
fn recovery_ignores_odd_names_files_and_links() {
    let install = TestInstall::new(&["1.0.0", "9.0.0"]);
    let versions = install.versions_folder();
    for odd in ["v9.0.1", "9.0", "09.0.1", "9.0.1-beta", "backup"] {
        fs::create_dir(versions.join(odd)).unwrap();
        for file in ["wr-connect-host.exe", "host.sha256"] {
            fs::copy(
                install.version_folder(version("9.0.0")).join(file),
                versions.join(odd).join(file),
            )
            .unwrap();
        }
    }
    fs::write(versions.join("9.0.2"), "a file").unwrap();
    let elsewhere = install.data_folder.join("elsewhere");
    fs::rename(versions.join("9.0.0"), &elsewhere).unwrap();
    link_folder(&elsewhere, &versions.join("9.0.0"));
    assert!(install.host_exe(version("9.0.0")).exists());

    let mut recovered = install.rebuilt().unwrap().state;
    assert_eq!(recovered, state("1.0.0", None, None));
    assert!(check_program(&install, version("9.0.0")).is_err());

    // Cleaning up leaves them alone too.
    recovered.healthy(version("1.0.0"));
    recovered.delete_old_versions(&install).unwrap();
    assert!(elsewhere.join("host.sha256").exists());
    assert_eq!(fs::read_dir(&versions).unwrap().count(), 8);
}

#[test]
fn recovery_with_nothing_usable_fails() {
    let install = TestInstall::new(&["1.0.0"]);
    install.damage("1.0.0");
    let Err(Problem::Damaged(why)) = State::load(&install) else {
        panic!("it was accepted");
    };
    assert!(why.contains("No installed version"), "{why}");
    assert_eq!(State::load_anyway(&install), Err(why.clone()));
    fs::remove_dir_all(&install.program_folder).unwrap();
    assert_eq!(State::load(&install), Err(Problem::Damaged(why)));
}

#[test]
fn a_power_cut_while_saving_keeps_the_old_state() {
    let install = TestInstall::new(&["1.0.0", "1.1.0"]);
    let old = state("1.0.0", None, None);
    old.save(&install).unwrap();
    // The new file was cut off before the swap.
    let half = install.state_file().with_extension("json.new");
    fs::write(&half, "{\"format\": 1, \"cur").unwrap();
    assert_eq!(install.restart(), old);
    // The leftover does not stop the next save.
    let new = state("1.1.0", Some("1.0.0"), None);
    new.save(&install).unwrap();
    assert!(!half.exists());
    assert_eq!(install.restart(), new);
}

#[test]
fn a_power_cut_during_an_update_keeps_a_working_version() {
    let install = TestInstall::new(&["1.0.0"]);
    let (old, new) = (version("1.0.0"), version("1.1.0"));
    let mut state = state("1.0.0", None, None);
    state.healthy(old);
    state.save(&install).unwrap();

    // With and without a saved state, after each step of writing the folder.
    let check = |step: &str| {
        assert_eq!(install.restart(), state, "{step}");
        assert_eq!(install.rebuilt().unwrap().state.current, old, "{step}");
        assert!(check_program(&install, new).is_err(), "{step}");
        state.check_newer(new).expect(step);
    };
    fs::create_dir(install.version_folder(new)).unwrap();
    check("empty folder");
    fs::write(install.host_exe(new), "prog").unwrap();
    check("half a program");
    fs::write(install.host_exe(new), "program 1.1.0").unwrap();
    check("no hash");
    fs::write(install.host_hash(new), "0123").unwrap();
    check("half a hash");

    // The folder is whole, but the state is not saved: the old one still runs.
    install.add("1.1.0");
    assert_eq!(install.restart(), state);
    state.check_newer(new).unwrap();
    // Without a state, the new one runs and the old one is kept.
    let recovered = install.rebuilt().unwrap().state;
    assert_eq!((recovered.current, recovered.previous), (new, Some(old)));

    state.installed(new).unwrap();
    state.save(&install).unwrap();
    assert_eq!(install.restart(), state);
    assert_eq!((state.current, state.previous), (new, Some(old)));
}

#[test]
fn old_versions_are_deleted_only_once_the_current_one_is_proven() {
    let install = TestInstall::new(&["0.8.0", "0.9.0", "1.0.0", "1.1.0", "2.0.0"]);
    install.damage("0.8.0");
    let exists = |text: &str| install.version_folder(version(text)).exists();
    let mut state = state("1.1.0", Some("1.0.0"), Some("1.0.0"));
    state.delete_old_versions(&install).unwrap();
    assert!(exists("0.9.0"));
    state.healthy(version("1.1.0"));
    state.delete_old_versions(&install).unwrap();
    for (text, kept) in [
        ("0.8.0", false),
        ("0.9.0", false),
        ("1.0.0", true),
        ("1.1.0", true),
        ("2.0.0", false),
    ] {
        assert_eq!(exists(text), kept, "{text}");
    }
    state.delete_old_versions(&install).unwrap();
}

#[test]
fn a_folder_that_cannot_be_deleted_does_not_stop_the_others() {
    let install = TestInstall::new(&["0.8.0", "0.9.0", "1.0.0"]);
    // A folder in place of the hash file is unexpected, so that version is left alone.
    let hash = install.host_hash(version("0.9.0"));
    fs::remove_file(&hash).unwrap();
    fs::create_dir(&hash).unwrap();
    let mut state = state("1.0.0", None, None);
    state.healthy(version("1.0.0"));
    let why = state.delete_old_versions(&install).unwrap_err();
    assert!(why.contains("0.9.0"), "{why}");
    assert!(install.host_exe(version("0.9.0")).exists());
    assert!(!install.version_folder(version("0.8.0")).exists());
}
