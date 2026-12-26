//! The log file's limit, and that a slow disk holds up nobody.
#![cfg(windows)]

use std::fs;
use std::sync::mpsc;
use std::time::Duration;
use wr_connect_host::roles::log::*;

#[test]
fn the_file_stays_small() {
    let folder = std::env::temp_dir().join(format!("wr-connect-log-{}", std::process::id()));
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join(LOG_FILE), vec![b'x'; MAX_LOG_BYTES as usize]).unwrap();
    add_line(&folder, "12:00", "first");
    add_line(&folder, "12:01", "second");
    let text = fs::read_to_string(folder.join(LOG_FILE)).unwrap();
    assert_eq!(text, "12:00 first\r\n12:01 second\r\n");
    let old = fs::metadata(folder.join(OLD_LOG_FILE)).unwrap().len();
    assert_eq!(old, MAX_LOG_BYTES);
    // The next time, that one is replaced.
    fs::write(folder.join(LOG_FILE), vec![b'y'; MAX_LOG_BYTES as usize]).unwrap();
    add_line(&folder, "12:02", "third");
    assert_eq!(fs::read(folder.join(OLD_LOG_FILE)).unwrap()[0], b'y');
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 2);
    fs::remove_dir_all(&folder).unwrap();
    // No folder is no reason to fail.
    add_line(&folder, "12:03", "fourth");
}

#[test]
fn a_disk_that_hangs_costs_lines_and_no_time() {
    let (go, wait) = mpsc::channel::<()>();
    let (send, lines) = mpsc::channel();
    let write = move |line: &str| {
        let _ = wait.recv();
        send.send(line.to_owned()).unwrap();
    };
    let (log, thread) = Log::new(write).unwrap();
    log.write("two\nlines");
    log.write("x".repeat(10_000));
    for _ in 0..10_000 {
        log.write("more");
    }
    drop((go, log));
    thread.join().unwrap();
    let lines: Vec<_> = lines.try_iter().collect();
    assert_eq!(lines[0], "two lines");
    assert_eq!(lines[1].len(), 2000);
    assert!(lines.len() < 1000, "{}", lines.len());
}

#[test]
fn a_problem_is_said_once_until_it_changes() {
    let (send, lines) = mpsc::channel();
    let (log, _) = Log::new(move |line| send.send(line.to_owned()).unwrap()).unwrap();
    let mut once = Once::default();
    for problem in [None, Some("a"), Some("a"), Some("b"), None, Some("b")] {
        once.say(&log, problem.map(String::from));
    }
    let said: Vec<_> = (0..3)
        .map(|_| lines.recv_timeout(Duration::from_secs(5)).unwrap())
        .collect();
    assert_eq!(said, ["a", "b", "b"]);
}
