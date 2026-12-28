//! What a mistake on one of main's side threads does. This test program starts itself to try it.
#![cfg(windows)]

use std::process::{Command, exit};
use std::thread::{sleep, spawn};
use std::time::Duration;

use wr_connect_host::run::{contained, end_on_panic};

const PLAY_MAIN: &str = "WR_CONNECT_TEST_PANIC";

#[test]
fn a_panic_on_any_thread_ends_the_program() {
    if std::env::var_os(PLAY_MAIN).is_some() {
        end_on_panic(|line| eprintln!("{line}"), || exit(9));
        // Work that the host can do without ends nothing, and is only for its own thread.
        assert!(contained(|| panic!("a secret")).is_none_or(|()| false));
        assert_eq!(contained(|| 7), Some(7));
        eprintln!("it went on");
        spawn(|| panic!("a secret"));
        // Main itself goes on.
        sleep(Duration::from_secs(30));
        exit(0);
    }
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "a_panic_on_any_thread_ends_the_program"])
        .arg("--nocapture")
        .env(PLAY_MAIN, "")
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(9), "{log}");
    assert!(log.contains("it went on"), "{log}");
    assert!(log.contains("because of a mistake in it at"), "{log}");
    assert!(log.contains("panic.rs:"), "{log}");
    assert!(!log.contains("secret"), "{log}");
}
