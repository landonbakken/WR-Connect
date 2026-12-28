//! Every decision about hosts and updates, with a pretend clock and pretend hosts.
#![cfg(windows)]

mod common;

use common::sim::{Host, Sim, busy, crashing, good, minutes, seconds};
use common::{Server, TestInstall, program, state, version};
use std::cell::Cell;
use std::fs::{self, File};
use std::os::windows::fs::OpenOptionsExt;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use wr_connect_update::contract::ToKeeper;
use wr_connect_update::layout::Layout;

/// Keeps a file unreadable until dropped.
fn lock(path: &std::path::Path) -> File {
    File::options()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(path)
        .unwrap()
}

/// Publishes a version whose program is `program <version>`.
fn publishing(text: &str) -> Server {
    let server = Server::default();
    server.publish(text, &program(text));
    server
}

#[test]
fn healthy_host_is_started_once_proven_and_stopped_cleanly() {
    let install = TestInstall::new(&["1.0.0"]);
    let story = Sim::new(&install, &publishing("1.0.0"), |_, _| good()).run_for(minutes(60));
    assert_eq!(story.starts(), [(0, "1.0.0")]);
    assert!(story.logged("Version 1.0.0 works."));
    assert_eq!(story.stop_took, seconds(1));
    let saved = install.saved();
    assert_eq!(saved.proven, Some(version("1.0.0")));
    assert_eq!(saved.attempts, 0);
    // At once, then every minute.
    let checks = story.times("check");
    assert_eq!(checks[0], 0);
    assert!((60..70).contains(&checks[1]));
}

#[test]
fn host_that_ignores_stop_is_ended_after_10_seconds_and_counts_as_clean() {
    let install = TestInstall::new(&["1.0.0"]);
    let stubborn = Host {
        stops_in: None,
        ..good()
    };
    let story =
        Sim::new(&install, &publishing("1.0.0"), move |_, _| stubborn.clone()).run_for(minutes(1));
    assert_eq!(story.stop_took, seconds(10));
    assert_eq!(story.times("end host"), [70]);
    let saved = install.saved();
    assert_eq!((saved.attempts, saved.last_failure), (0, None));
}

#[test]
fn clean_stop_is_saved_before_waiting_for_the_host() {
    // Windows may end the keeper during that wait when the PC shuts down.
    let install = TestInstall::new(&["1.0.0"]);
    let seen = Arc::new(Mutex::new(None));
    let (layout, copy): (Layout, _) = ((*install).clone(), seen.clone());
    let stubborn = Host {
        stops_in: None,
        ..good()
    };
    Sim::new(&install, &publishing("1.0.0"), move |_, _| stubborn.clone())
        .at(seconds(61), move || {
            *copy.lock().unwrap() = Some(fs::read_to_string(layout.state_file()).unwrap());
        })
        .run_for(seconds(60));
    let during = seen.lock().unwrap().take().unwrap();
    assert!(during.contains("\"attempts\": 0"), "{during}");
}

#[test]
fn host_that_is_not_ready_in_two_minutes_fails() {
    let install = TestInstall::new(&["1.0.0"]);
    let story = Sim::new(&install, &publishing("1.0.0"), |_, _| Host {
        ready: None,
        ..good()
    })
    .run_for(seconds(122));
    assert_eq!(story.times("end host"), [120]);
    // Ended by force. It is not asked first.
    assert_eq!(story.times("ask to stop"), [0; 0]);
    let failure = install.saved().last_failure.unwrap();
    assert!(failure.reason.contains("not ready"), "{}", failure.reason);
}

#[test]
fn host_that_hangs_fails_after_25_seconds_of_silence() {
    let install = TestInstall::new(&["1.0.0"]);
    let story = Sim::new(&install, &publishing("1.0.0"), |_, count| Host {
        hangs: (count == 0).then_some(seconds(100)),
        ..good()
    })
    .run_for(minutes(10));
    // Its last message came at 91 seconds.
    assert_eq!(story.times("end host")[0], 116);
    assert_eq!(story.starts(), [(0, "1.0.0"), (119, "1.0.0")]);
    // Works again since, so nothing is held against it.
    assert_eq!(install.saved().last_failure, None);
}

#[test]
fn version_that_hangs_three_times_is_rolled_back() {
    let install = TestInstall::new(&["1.0.0", "1.1.0"]);
    state("1.1.0", Some("1.0.0"), Some("1.0.0"))
        .save(&install)
        .unwrap();
    let story = Sim::new(&install, &publishing("1.1.0"), |version, _| Host {
        hangs: (version == "1.1.0").then_some(seconds(100)),
        ..good()
    })
    .run_for(minutes(15));
    assert_eq!(
        story.starts(),
        [(0, "1.1.0"), (119, "1.1.0"), (252, "1.1.0"), (368, "1.0.0")]
    );
    assert_eq!(install.saved().proven, Some(version("1.0.0")));
}

#[test]
fn host_that_reports_every_10_seconds_is_never_ended() {
    // Released hosts do, and so do the ones that they are updated to. One report of each is so late
    // that 24 seconds pass without any.
    let install = TestInstall::new(&["1.0.0"]);
    let server = publishing("1.0.0");
    let later = server.clone();
    let story = Sim::new(&install, &server, |_, _| Host {
        late: Some((minutes(3), seconds(14))),
        ..good()
    })
    .at(minutes(30), move || later.publish("1.1.0", b"new"))
    .run_for(minutes(60));
    let starts = story.starts();
    let versions: Vec<&str> = starts.iter().map(|(_, version)| *version).collect();
    assert_eq!(versions, ["1.0.0", "1.1.0"]);
    assert!(!story.logged("failed"), "{:?}", story.happened);
    assert_eq!(install.saved().proven, Some(version("1.1.0")));
}

#[test]
fn frozen_pc_does_not_end_a_healthy_host_but_a_hung_one_still_is() {
    let install = TestInstall::new(&["1.0.0"]);
    let healthy = Sim::new(&install, &publishing("1.0.0"), |_, _| good())
        .freeze(seconds(200), minutes(1))
        .run_for(minutes(10));
    assert_eq!(healthy.starts(), [(0, "1.0.0")]);

    let hung = |freezes: u64, how_long: u64| {
        let mut sim = Sim::new(&install, &publishing("1.0.0"), |_, count| Host {
            hangs: (count == 0).then_some(seconds(100)),
            ..good()
        });
        for i in 0..freezes {
            sim = sim.freeze(seconds(101 + i * (how_long + 1)), seconds(how_long));
        }
        sim.run_for(minutes(10)).times("end host")[0]
    };
    // Its last message came at 91 seconds. The minute, and the second before it, count as 5.
    assert_eq!(hung(1, 60), 172);
    // A loop that is only slow puts nothing off, and freezes again and again not for ever.
    assert!((116..=120).contains(&hung(100, 4)));
    // Silent for 9 seconds at 100, and then 5 more for each freeze: at 111, 122, 133 and 144.
    assert_eq!(hung(100, 10), 144);
}

#[test]
fn cause_that_passes_within_15_seconds_does_not_roll_back() {
    // For example something that is not ready just after the PC starts.
    let install = TestInstall::new(&["1.0.0", "1.1.0"]);
    state("1.1.0", Some("1.0.0"), Some("1.1.0"))
        .save(&install)
        .unwrap();
    let passed = Rc::new(Cell::new(false));
    let passes = passed.clone();
    let story = Sim::new(&install, &publishing("1.1.0"), move |_, _| Host {
        refuses_to_start: !passed.get(),
        ..good()
    })
    .at(seconds(15), move || passes.set(true))
    .run_for(minutes(10));
    assert_eq!(story.starts(), [(0, "1.1.0"), (3, "1.1.0"), (20, "1.1.0")]);
    let saved = install.saved();
    assert_eq!((saved.attempts, saved.rolled_back), (0, None));
}

#[test]
fn any_exit_counts_and_three_go_back_to_the_previous_version() {
    let install = TestInstall::new(&["1.0.0", "1.1.0"]);
    state("1.1.0", Some("1.0.0"), Some("1.0.0"))
        .save(&install)
        .unwrap();
    let story = Sim::new(&install, &publishing("1.1.0"), |version, _| match version {
        "1.1.0" => crashing(),
        _ => good(),
    })
    .run_for(minutes(40));
    assert_eq!(
        story.starts(),
        [(0, "1.1.0"), (5, "1.1.0"), (24, "1.1.0"), (26, "1.0.0")]
    );
    assert!(story.logged("Switching to version 1.0.0. Version 1.1.0 failed: It ended by itself"));
    // 1.1.0 is still the latest release, and is not taken again.
    let saved = install.saved();
    assert_eq!(saved.current, version("1.0.0"));
    assert_eq!(saved.rolled_back.unwrap().version, version("1.1.0"));
    assert!(story.logged("which failed on this PC"));
}

#[test]
fn a_host_that_cannot_be_started_is_a_failed_start() {
    let install = TestInstall::new(&["1.0.0", "1.1.0"]);
    state("1.1.0", Some("1.0.0"), Some("1.0.0"))
        .save(&install)
        .unwrap();
    let story = Sim::new(&install, &publishing("1.0.0"), |version, _| Host {
        refuses_to_start: version == "1.1.0",
        ..good()
    })
    .run_for(minutes(1));
    assert_eq!(story.starts().last(), Some(&(20, "1.0.0")));
}

#[test]
fn when_both_versions_fail_they_alternate_slowly_and_a_new_one_ends_it() {
    let install = TestInstall::new(&["1.0.0", "1.1.0"]);
    state("1.1.0", Some("1.0.0"), Some("1.0.0"))
        .save(&install)
        .unwrap();
    let server = publishing("1.1.0");
    let later = server.clone();
    let story = Sim::new(&install, &server, |version, _| match version {
        "1.2.0" => good(),
        _ => crashing(),
    })
    .at(minutes(40), move || later.publish("1.2.0", b"good"))
    .run_for(minutes(65));
    let starts = story.starts();
    let versions: Vec<&str> = starts.iter().map(|(_, version)| *version).collect();
    assert_eq!(versions[..3], ["1.1.0"; 3]);
    assert_eq!(versions[3..6], ["1.0.0"; 3]);
    assert_eq!(versions[6..8], ["1.1.0", "1.0.0"]);
    assert!(starts[7].0 - starts[6].0 >= 600, "{starts:?}");
    // It arrives during one of the long waits, and does not wait for its end.
    let (at, last) = *starts.last().unwrap();
    assert_eq!(last, "1.2.0");
    let checked = story.times("check");
    assert!(checked.contains(&(at - 5)), "{checked:?} {starts:?}");
}

#[test]
fn restart_during_a_wait_does_not_use_up_a_turn() {
    let install = TestInstall::new(&["1.0.0"]);
    let server = publishing("1.0.0");
    // Stopped 1 second into the 3 second wait after the first failure.
    Sim::new(&install, &server, |_, _| crashing()).run_for(seconds(3));
    assert_eq!(install.saved().attempts, 1);
    // The first start after that does not wait.
    let story = Sim::new(&install, &server, |_, _| good()).run_for(seconds(5));
    assert_eq!(story.starts(), [(0, "1.0.0")]);
}

#[test]
fn quick_restarts_of_the_pc_never_look_like_failures() {
    let install = TestInstall::new(&["1.0.0", "1.1.0"]);
    state("1.1.0", Some("1.0.0"), Some("1.0.0"))
        .save(&install)
        .unwrap();
    for _ in 0..6 {
        let story = Sim::new(&install, &publishing("1.1.0"), |_, _| good()).run_for(seconds(30));
        assert_eq!(story.starts(), [(0, "1.1.0")]);
    }
}

#[test]
fn update_is_installed_and_the_old_host_stopped_cleanly() {
    let install = TestInstall::new(&["1.0.0"]);
    let server = publishing("1.0.0");
    let later = server.clone();
    let story = Sim::new(&install, &server, |_, _| good())
        .at(minutes(8), move || later.publish("1.1.0", b"new"))
        .run_for(minutes(30));
    let starts = story.starts();
    assert_eq!(starts.len(), 2);
    assert_eq!(starts[1].1, "1.1.0");
    assert_eq!(story.times("ask to stop").len(), 2);
    assert_eq!(
        fs::read(install.host_exe(version("1.1.0"))).unwrap(),
        b"new"
    );
    let saved = install.saved();
    assert_eq!(saved.current, version("1.1.0"));
    assert_eq!(saved.previous, Some(version("1.0.0")));
    assert_eq!(saved.proven, Some(version("1.1.0")));
    assert!(!wr_connect_keeper::update::temporary_file(&install).exists());
}

#[test]
fn old_versions_are_deleted_only_once_the_new_one_works() {
    let install = TestInstall::new(&["0.9.0", "1.0.0", "1.1.0"]);
    state("1.1.0", Some("1.0.0"), Some("1.0.0"))
        .save(&install)
        .unwrap();
    let server = publishing("1.1.0");
    Sim::new(&install, &server, |_, _| good()).run_for(minutes(4));
    assert_eq!(install.folders(), ["0.9.0", "1.0.0", "1.1.0"]);
    Sim::new(&install, &server, |_, _| good()).run_for(minutes(6));
    assert_eq!(install.folders(), ["1.0.0", "1.1.0"]);
}

#[test]
fn busy_host_holds_back_an_update_until_it_is_free() {
    let install = TestInstall::new(&["1.0.0"]);
    let server = publishing("1.0.0");
    let later = server.clone();
    let story = Sim::new(&install, &server, |version, _| match version {
        "1.0.0" => busy(minutes(5), minutes(200)),
        _ => good(),
    })
    .at(minutes(6), move || later.publish("1.1.0", b"new"))
    .run_for(minutes(210));
    assert_eq!(story.times("check")[..1], [0]);
    let second = story.starts()[1];
    assert_eq!(second.1, "1.1.0");
    assert!((12_000..12_030).contains(&second.0), "{second:?}");
}

#[test]
fn update_that_finishes_while_busy_waits_too() {
    let install = TestInstall::new(&["1.0.0"]);
    let server = publishing("1.0.0");
    let later = server.clone();
    let mut sim = Sim::new(&install, &server, |version, _| match version {
        // The check at 6 minutes takes 2 minutes, and a client connects meanwhile.
        "1.0.0" => busy(minutes(7), minutes(60)),
        _ => good(),
    })
    .at(minutes(5), move || later.publish("1.1.0", b"new"));
    sim.check_takes = minutes(2);
    let story = sim.run_for(minutes(70));
    let second = story.starts()[1];
    assert!((3600..3620).contains(&second.0), "{second:?}");
}

#[test]
fn busy_for_12_hours_no_longer_holds_back_updates() {
    let install = TestInstall::new(&["1.0.0"]);
    let server = publishing("1.0.0");
    let later = server.clone();
    let story = Sim::new(&install, &server, |version, _| match version {
        "1.0.0" => busy(minutes(1), Duration::MAX),
        _ => good(),
    })
    .at(minutes(6), move || later.publish("1.1.0", b"new"))
    .run_for(minutes(13 * 60));
    let second = story.starts()[1];
    assert_eq!(second.1, "1.1.0");
    let limit = 12 * 60 * 60;
    assert!((limit..limit + 100).contains(&second.0), "{second:?}");
}

#[test]
fn restarting_the_pc_lets_an_update_past_a_host_that_is_always_busy() {
    let install = TestInstall::new(&["1.0.0"]);
    let server = publishing("1.1.0");
    // No network for the first minutes after the restart.
    server.0.lock().unwrap().down = Some("no network".into());
    let later = server.clone();
    let story = Sim::new(&install, &server, |version, _| match version {
        "1.0.0" => busy(seconds(1), Duration::MAX),
        _ => good(),
    })
    .at(minutes(3), move || later.0.lock().unwrap().down = None)
    .run_for(minutes(10));
    let second = story.starts()[1];
    assert_eq!(second.1, "1.1.0");
    assert!(second.0 < 260, "{second:?}");
}

#[test]
fn check_is_acted_on_at_once_or_remembered_while_busy() {
    let install = TestInstall::new(&["1.0.0"]);
    let story = Sim::new(&install, &publishing("1.0.0"), |_, _| Host {
        says: vec![
            (seconds(30), ToKeeper::Check),
            (seconds(100), ToKeeper::Check),
        ],
        ..busy(seconds(60), seconds(200))
    })
    .run_for(seconds(240));
    let checks = story.times("check");
    assert_eq!(checks[..2], [0, 30]);
    assert!((200..212).contains(&checks[2]), "{checks:?}");
    assert_eq!(checks.len(), 3);
}

#[test]
fn check_during_a_check_is_remembered_and_retry_replaces_it() {
    let install = TestInstall::new(&["1.0.0", "1.1.0"]);
    let mut rolled = state("1.0.0", Some("1.1.0"), Some("1.0.0"));
    rolled.rolled_back = Some(wr_connect_update::state::Failure {
        version: version("1.1.0"),
        reason: "It crashed.".into(),
    });
    rolled.save(&install).unwrap();
    let server = publishing("1.1.0");
    let story = Sim::new(&install, &server, |_, _| Host {
        says: vec![(seconds(2), ToKeeper::Retry), (seconds(3), ToKeeper::Check)],
        ..good()
    })
    .run_for(minutes(1));
    // The first check refuses 1.1.0. The remembered retry accepts it.
    assert_eq!(story.times("check")[..2], [0, 5]);
    assert_eq!(story.starts()[1].1, "1.1.0");
    let saved = install.saved();
    assert_eq!(saved.current, version("1.1.0"));
    assert_eq!(saved.previous, Some(version("1.0.0")));
}

#[test]
fn failed_check_is_repeated_after_a_minute_and_logged_once() {
    let install = TestInstall::new(&["1.0.0"]);
    let server = publishing("1.0.0");
    server.0.lock().unwrap().down = Some("No network.".into());
    let story = Sim::new(&install, &server, |_, _| good()).run_for(minutes(5));
    let checks = story.times("check");
    assert_eq!(checks.len(), 5, "{checks:?}");
    assert!(checks[1] - checks[0] <= 67);
    assert_eq!(
        story
            .times("log: The update check failed. No network.")
            .len(),
        1
    );
}

#[test]
fn check_that_never_ends_restarts_the_keeper_once_no_client_is_connected() {
    let install = TestInstall::new(&["1.0.0"]);
    let run = |host: Host| {
        let mut sim = Sim::new(&install, &publishing("1.0.0"), move |_, _| host.clone());
        sim.bad_checks = (1, 0);
        sim.run_for(minutes(120))
    };
    let story = run(good());
    assert!(story.failed.unwrap().contains("never ended"));
    // The host was asked, so this is not held against it.
    assert_eq!(story.happened.last().unwrap().0, 3601);
    assert_eq!(install.saved().attempts, 0);

    let story = run(busy(minutes(50), minutes(90)));
    assert!(story.failed.is_some());
    let end = story.happened.last().unwrap().0;
    assert!((5400..5415).contains(&end), "{end}");
}

#[test]
fn check_that_cannot_be_started_is_tried_again_after_a_minute() {
    let install = TestInstall::new(&["1.0.0"]);
    let mut sim = Sim::new(&install, &publishing("1.1.0"), |_, _| good());
    sim.bad_checks = (0, 2);
    let story = sim.run_for(minutes(5));
    assert_eq!(story.failed, None);
    assert_eq!(story.times("check")[..3], [0, 60, 120]);
    assert_eq!(story.starts()[1].1, "1.1.0");
}

#[test]
fn failed_installs_of_one_version_are_soon_tried_less_often() {
    let install = TestInstall::new(&["1.0.0"]);
    // A file in the place of its folder.
    let blockers = ["1.1.0", "1.2.0"].map(|text| install.version_folder(version(text)));
    for blocker in &blockers {
        fs::write(blocker, "").unwrap();
    }
    let server = publishing("1.1.0");
    let later = server.clone();
    let story = Sim::new(&install, &server, |_, _| good())
        .at(minutes(20), move || later.publish("1.2.0", b"new"))
        .run_for(minutes(40));
    let checks = story.times("check");
    let gaps: Vec<u64> = checks.windows(2).map(|two| two[1] - two[0]).collect();
    // The second version starts counting afresh.
    let long: Vec<bool> = gaps.iter().map(|gap| *gap >= 900).collect();
    assert_eq!(long, [false, false, true, true, false, false], "{gaps:?}");
}

#[test]
fn damaged_package_is_soon_downloaded_less_often() {
    let damages: [fn(&mut common::Published); 3] = [
        |p| p.package[0] ^= 1,
        |p| p.package.truncate(2),
        |p| p.package.extend(b"more"),
    ];
    for damage in damages {
        let install = TestInstall::new(&["1.0.0"]);
        let server = publishing("1.1.0");
        damage(&mut server.0.lock().unwrap());
        let later = server.clone();
        let story = Sim::new(&install, &server, |_, _| good())
            .at(minutes(20), move || {
                later.publish("1.2.0", b"new");
                damage(&mut later.0.lock().unwrap());
            })
            .run_for(minutes(40));
        let checks = story.times("check");
        let gaps: Vec<u64> = checks.windows(2).map(|two| two[1] - two[0]).collect();
        // The second version starts counting afresh.
        let long: Vec<bool> = gaps.iter().map(|gap| *gap >= 900).collect();
        assert_eq!(long, [false, false, true, true, false, false], "{gaps:?}");
        assert_eq!(story.starts().len(), 1);
        assert_eq!(install.folders(), ["1.0.0"]);
    }
}

#[test]
fn repaired_package_is_installed_after_all() {
    let install = TestInstall::new(&["1.0.0"]);
    let server = publishing("1.1.0");
    server.0.lock().unwrap().package[0] ^= 1;
    let later = server.clone();
    let story = Sim::new(&install, &server, |_, _| good())
        .at(minutes(5), move || {
            later.0.lock().unwrap().package[0] ^= 1;
        })
        .run_for(minutes(30));
    let starts = story.starts();
    assert_eq!(starts.last().unwrap().1, "1.1.0");
    // At the first regular check after it was repaired.
    assert!(
        (900..1200).contains(&starts.last().unwrap().0),
        "{starts:?}"
    );
}

#[test]
fn state_that_cannot_be_saved_keeps_the_old_version_running() {
    let install = TestInstall::new(&["1.0.0"]);
    state("1.0.0", None, None).save(&install).unwrap();
    // A folder in the place of the temporary file makes every save fail.
    let blocker = install.state_file().with_extension("json.new");
    fs::create_dir(&blocker).unwrap();
    let server = publishing("1.1.0");
    let story = Sim::new(&install, &server, |_, _| good())
        .at(seconds(90), move || fs::remove_dir(&blocker).unwrap())
        .run_for(minutes(4));
    assert_eq!(story.starts()[0], (0, "1.0.0"));
    // Not restarted until it could be saved.
    let second = story.starts()[1];
    assert_eq!(second.1, "1.1.0");
    assert!(second.0 > 90);
    assert_eq!(install.saved().current, version("1.1.0"));
}

#[test]
fn nothing_usable_keeps_running_and_downloads_any_version() {
    let install = TestInstall::new(&["1.5.0"]);
    install.damage("1.5.0");
    let server = publishing("1.0.0");
    server.0.lock().unwrap().down = Some("No network.".into());
    let later = server.clone();
    let story = Sim::new(&install, &server, |_, _| good())
        .at(minutes(5), move || later.0.lock().unwrap().down = None)
        .run_for(minutes(8));
    assert!(story.logged("There is no host to run."));
    assert_eq!(story.starts().len(), 1);
    assert_eq!(story.starts()[0].1, "1.0.0");
}

#[test]
fn only_program_damaged_later_is_downloaded_again() {
    let install = TestInstall::new(&["1.0.0"]);
    let exe = install.host_exe(version("1.0.0"));
    let server = publishing("1.0.0");
    let story = Sim::new(&install, &server, |_, count| {
        if count == 0 { crashing() } else { good() }
    })
    .at(seconds(1), move || fs::write(exe, "damaged").unwrap())
    .run_for(minutes(3));
    assert_eq!(story.starts().len(), 2, "{:?}", story.happened);
    assert_eq!(
        fs::read(install.host_exe(version("1.0.0"))).unwrap(),
        program("1.0.0")
    );
}

#[test]
fn locked_state_is_waited_for_and_not_guessed() {
    let install = TestInstall::new(&["1.0.0", "1.1.0"]);
    // A guess would take 1.1.0.
    state("1.0.0", Some("1.1.0"), Some("1.0.0"))
        .save(&install)
        .unwrap();
    let file = lock(&install.state_file());
    let story = Sim::new(&install, &publishing("1.0.0"), |_, _| good())
        .at(seconds(32), move || drop(file))
        .run_for(seconds(40));
    assert_eq!(story.starts(), [(35, "1.0.0")]);
    // Nothing is checked before the state is known.
    assert_eq!(story.times("check"), [35]);
}

#[test]
fn state_locked_for_two_minutes_is_rebuilt() {
    let install = TestInstall::new(&["1.0.0"]);
    state("1.0.0", None, None).save(&install).unwrap();
    let file = lock(&install.state_file());
    let story = Sim::new(&install, &publishing("1.0.0"), |_, _| good())
        .at(seconds(121), move || drop(file))
        .run_for(seconds(130));
    assert_eq!(story.starts(), [(120, "1.0.0")]);
}

#[test]
fn locked_program_is_tried_for_two_minutes_and_then_counts_as_failed() {
    let install = TestInstall::new(&["1.0.0"]);
    let exe = install.host_exe(version("1.0.0"));
    let held = Arc::new(Mutex::new(None));
    let (hold, release) = (held.clone(), held.clone());
    // Locked while the first host runs, so that loading the state still works.
    let story = Sim::new(&install, &publishing("1.0.0"), |_, count| {
        if count == 0 { crashing() } else { good() }
    })
    .at(seconds(1), move || *hold.lock().unwrap() = Some(lock(&exe)))
    .at(seconds(126), move || *release.lock().unwrap() = None)
    .run_for(seconds(160));
    // Tried from 5 until 125 seconds, failed, waited 17 seconds for the last try.
    assert_eq!(story.starts(), [(0, "1.0.0"), (142, "1.0.0")]);
    assert_eq!(install.saved().attempts, 0);
}

#[test]
fn stop_works_in_every_phase() {
    // Loading, with the state locked.
    let install = TestInstall::new(&["1.0.0"]);
    state("1.0.0", None, None).save(&install).unwrap();
    let file = lock(&install.state_file());
    let story = Sim::new(&install, &publishing("1.0.0"), |_, _| good()).run_for(seconds(20));
    assert_eq!((story.starts().len(), story.stop_took), (0, Duration::ZERO));
    drop(file);

    // Nothing to run.
    let empty = TestInstall::new(&[]);
    let server = publishing("1.0.0");
    server.0.lock().unwrap().down = Some("No network.".into());
    let story = Sim::new(&empty, &server, |_, _| good()).run_for(seconds(20));
    assert_eq!((story.starts().len(), story.stop_took), (0, Duration::ZERO));

    // Waiting to start again.
    let story = Sim::new(&install, &publishing("1.0.0"), |_, _| crashing()).run_for(seconds(4));
    assert_eq!(story.stop_took, Duration::ZERO);

    // Not ready yet, and in the middle of a download.
    let mut sim = Sim::new(&install, &publishing("1.1.0"), |_, _| Host {
        ready: None,
        ..good()
    });
    sim.check_takes = minutes(20);
    let story = sim.run_for(seconds(30));
    assert_eq!(story.stop_took, seconds(1));
    assert_eq!(install.saved().current, version("1.0.0"));

    // While the old host is being stopped for an update: the new one is not started.
    let story = Sim::new(&install, &publishing("1.1.0"), |_, _| Host {
        stops_in: None,
        ..good()
    })
    .run_for(seconds(8));
    assert_eq!(story.starts(), [(0, "1.0.0")]);
    assert_eq!(story.stop_took, seconds(7));
    assert_eq!(install.saved().current, version("1.1.0"));
}

#[test]
fn damaged_downloads_are_refused_and_leave_nothing_behind() {
    type Damage = fn(&mut common::Published);
    let damages: [(Damage, &str); 5] = [
        (|p| p.signature = b"nonsense".to_vec(), "signature"),
        (|p| p.manifest[20] ^= 1, "signature"),
        (|p| p.package[0] ^= 1, "SHA-256"),
        (|p| p.package.truncate(2), "incomplete"),
        (|p| p.package.extend(b"more"), "larger"),
    ];
    for (damage, why) in damages {
        let install = TestInstall::new(&["1.0.0"]);
        let server = publishing("1.1.0");
        damage(&mut server.0.lock().unwrap());
        let story = Sim::new(&install, &server, |_, _| good()).run_for(minutes(2));
        assert_eq!(story.starts().len(), 1);
        assert!(story.logged(why), "{why}: {:?}", story.happened);
        assert_eq!(install.folders(), ["1.0.0"]);
        assert!(!wr_connect_keeper::update::temporary_file(&install).exists());
    }
}
