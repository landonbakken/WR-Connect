use wr_connect_host::proof_steps::{LOCK, LOGIN, UAC, remaining};

fn numbers(status: &str) -> Vec<String> {
    remaining(status)
        .lines()
        .map(|line| line.trim().split('.').next().unwrap().to_string())
        .collect()
}

#[test]
fn every_step_is_shown_before_it_starts() {
    assert_eq!(numbers(""), ["1", "2", "3", "4", "5", "6", "7"]);
}

#[test]
fn done_screens_are_left_out() {
    let status = "Installed, and running.\r\n\r\nNot complete: 2 of 3 screens are done.\r\n  \
        UAC prompt: WORKS with hardware encoding\r\n  \
        Lock screen: PROBLEM - did not work: Mouse\r\n  \
        Login screen after a restart: NOT TESTED YET - this screen has not been seen\r\n";
    assert_eq!(numbers(status), ["1", "5", "6", "7"]);
    let status = status.replace("NOT TESTED YET", "NOT VERIFIED");
    assert_eq!(numbers(&status), ["7"]);
}

#[test]
fn unfinished_screens_are_repeated() {
    for result in ["NOT FINISHED - too early", "STILL RUNNING - wait"] {
        let status = format!("  {UAC}: {result}\n  {LOCK}: WORKS\n  {LOGIN}: WORKS\n");
        assert_eq!(numbers(&status), ["1", "2", "4", "7"]);
    }
}

/// The proof is a separate program, so this notices if its wording changes.
#[test]
fn the_proof_uses_these_words() {
    let screens = include_str!("../../../proof/src/screen.rs");
    for name in [UAC, LOCK, LOGIN] {
        assert!(screens.contains(&format!("\"{name}\"")), "{name}");
    }
    let results = include_str!("../../../proof/src/report.rs");
    for word in ["\"WORKS", "\"PROBLEM - ", "\"NOT VERIFIED - "] {
        assert!(results.contains(word), "{word}");
    }
}
