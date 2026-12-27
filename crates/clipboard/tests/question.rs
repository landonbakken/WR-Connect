//! The question before a long paste: what it says, when it comes and what the answers do.

mod common;

use std::fs::{self, File};
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::Duration;

use common::{Pair, folder};
use wr_connect_clipboard::files::{Remote, Trouble};
use wr_connect_clipboard::question::{Question, text};

#[test]
fn it_says_how_much_and_how_long() {
    const MB: u64 = 1024 * 1024;
    for (files, bytes, seconds, wanted) in [
        (3, 850 * MB, 70, "3 files, 850 MB, about 1 min 10 s. Paste?"),
        (1, 6 * MB, 6, "1 file, 6.0 MB, about 6 s. Paste?"),
        (900, 1, 45, "900 files, 1 KB, about 45 s. Paste?"),
        (2, 1500 * MB, 119, "2 files, 1.5 GB, about 2 min. Paste?"),
        (
            2,
            1024 * MB - 1,
            599,
            "2 files, 1.0 GB, about 10 min. Paste?",
        ),
        (2, 40 * 1024 * MB, 3599, "2 files, 40 GB, about 1 h. Paste?"),
        (
            2,
            90_000 * MB,
            7500,
            "2 files, 88 GB, about 2 h 5 min. Paste?",
        ),
    ] {
        assert_eq!(text(files, bytes, Duration::from_secs(seconds)), wanted);
    }
    // The most that an offer allows, at the slowest.
    text(10_000, 10_000 << 50, Duration::MAX);
}

/// Answers what the test says, or no once the connection is over.
struct Pretend {
    asked: Sender<String>,
    answers: Mutex<Receiver<bool>>,
}

impl Question for Pretend {
    fn ask(&self, text: &str, is_over: Box<dyn Fn() -> bool>) -> bool {
        self.asked.send(text.into()).unwrap();
        let answers = self.answers.lock().unwrap();
        loop {
            match answers.recv_timeout(Duration::from_millis(5)) {
                Ok(answer) => return answer,
                Err(_) if is_over() => return false,
                Err(_) => {}
            }
        }
    }
}

fn read(remote: &Remote, number: usize) -> Result<usize, Trouble> {
    remote.open(number).unwrap().read(&mut [0; 1000])
}

/// Two files of this size together, and the question.
fn offer(name: &str, bytes: u64) -> (Pair, Remote, Receiver<String>, Sender<bool>) {
    let from = folder(name);
    let paths = ["one", "two"].map(|name| from.join(name));
    for path in &paths {
        File::create(path).unwrap().set_len(bytes / 2).unwrap();
    }
    let pair = Pair::new();
    let ((asked, questions), (answer, answers)) = (channel(), channel());
    let answers = Mutex::new(answers);
    let remote = pair.offer(&paths);
    let remote = remote.with_question(Pretend { asked, answers });
    (pair, remote, questions, answer)
}

/// Before anything is measured, a second is for 1 MB.
#[test]
fn a_long_paste_asks_once() {
    let (_pair, remote, questions, answer) = offer("asks", 6_000_000);
    answer.send(false).unwrap();
    remote.pasting(true);
    assert_eq!(remote.allowed(), Err(Trouble::Cancelled));
    for number in [0, 1, 0] {
        assert_eq!(read(&remote, number), Err(Trouble::Cancelled));
    }
    remote.pasting(false);
    let text = questions.try_recv().unwrap();
    assert_eq!(text, "2 files, 5.7 MB, about 6 s. Paste?");
    assert!(questions.try_recv().is_err());

    answer.send(true).unwrap();
    remote.pasting(true);
    for number in [0, 1] {
        assert_eq!(read(&remote, number), Ok(1000));
    }
    assert!(questions.try_recv().is_ok() && questions.try_recv().is_err());
}

#[test]
fn a_short_paste_does_not_ask() {
    let (_pair, remote, questions, _answer) = offer("short", 4_800_000);
    assert_eq!(read(&remote, 0), Ok(1000));
    assert!(questions.try_recv().is_err());
}

/// As if the user paused it in Explorer.
#[test]
fn a_pause_does_not_count_as_slow() {
    let (_pair, remote, _questions, answer) = offer("pause", 12_000_000);
    answer.send(true).unwrap();
    let mut file = remote.open(0).unwrap();
    assert_eq!(file.read(&mut [0; 1000]), Ok(1000));
    thread::sleep(Duration::from_secs(3));
    assert_eq!(file.read(&mut vec![0; 6_000_000]), Ok(5_999_000));
    // With the pause it would be 6 seconds.
    assert!(remote.time() < Duration::from_secs(3));
}

#[test]
fn a_lost_connection_ends_the_question() {
    let (pair, remote, questions, _answer) = offer("question-lost", 6_000_000);
    let reads = thread::spawn(move || read(&remote, 0));
    questions.recv().unwrap();
    pair.disconnect();
    assert_eq!(reads.join().unwrap(), Err(Trouble::Lost));
    // It hangs up once it is closed.
    assert!(questions.recv().is_err());
    let _ = fs::remove_dir_all(folder("question-lost"));
}
