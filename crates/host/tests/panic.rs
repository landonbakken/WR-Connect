//! What a mistake on one of main's side threads does. This test program starts itself to try it.
#![cfg(windows)]

use std::process::{Command, exit};
use std::thread::{sleep, spawn};
use std::time::Duration;

use wr_connect_host::run::end_on_panic;

const PLAY_MAIN: &str = "WR_CONNECT_TEST_PANIC";

#[test]
fn a_panic_on_any_thread_ends_the_program() {
    if std::env::var_os(PLAY_MAIN).is_some() {
        end_on_panic(|line| eprintln!("{line}"), || exit(9));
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
    assert!(log.contains("because of a mistake in it at"), "{log}");
    assert!(log.contains("panic.rs:"), "{log}");
    assert!(!log.contains("secret"), "{log}");
}
