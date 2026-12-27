//! The real user helper, started as the current user. Another user, and a sign-in or sign-out, need
//! an installed host.
#![cfg(windows)]

use std::path::Path;
use std::time::Duration;

use wr_connect_host::link::messages::{HelperToMain, MainToHelper};
use wr_connect_host::link::pipes::{Pipe, Waiting, connect_helper};
use wr_connect_host::link::{Receiver, Sender};
use wr_connect_host::roles::start::{self, LinkWords, Mode};
use wr_connect_winproc::Child;

const LIMIT: Duration = Duration::from_secs(20);
const HOST: &str = env!("CARGO_BIN_EXE_wr-connect-host");

type Link = (Sender<Pipe, MainToHelper>, Receiver<Pipe, HelperToMain>);

/// As main does it.
fn start_helper() -> (Child, Link) {
    let mode = Mode::Console;
    let session = mode.signed_in().unwrap().unwrap();
    let user = mode.user(session).unwrap().unwrap();
    let waiting = Waiting::for_user(&user).unwrap();
    let words = LinkWords {
        pipe: waiting.name().into(),
        main: std::process::id(),
    };
    let helper = start::helper(Path::new(HOST), mode, &user, &words).unwrap();
    let link = waiting.accept_helper(helper.process(), LIMIT).unwrap();
    (helper, link)
}

#[test]
fn it_says_that_it_is_alive_and_stops_when_told() {
    let (helper, (mut to, mut from)) = start_helper();
    for _ in 0..2 {
        assert!(matches!(
            from.next_message().unwrap(),
            Some(HelperToMain::Alive)
        ));
    }
    to.send(&MainToHelper::Stop).unwrap();
    assert_eq!(helper.process().wait(Some(LIMIT)), Some(0));
}

#[test]
fn it_refuses_a_start_by_hand() {
    for words in [&["user-helper"][..], &["user-helper", "abc", "4"]] {
        let program = std::process::Command::new(HOST)
            .args(words)
            .output()
            .unwrap();
        assert_eq!(program.status.code(), Some(1));
        let why = String::from_utf8(program.stderr).unwrap();
        assert!(why.contains("started by the host"), "{why}");
    }
}

#[test]
fn main_refuses_another_program_of_the_same_user() {
    let user = Mode::Console.user(0).unwrap().unwrap();
    let waiting = Waiting::for_user(&user).unwrap();
    // This program is quicker than the one that was started.
    let _link = connect_helper(waiting.name(), std::process::id()).unwrap();
    let (other, _other_link) = start_helper();
    let why = waiting.accept_helper(other.process(), LIMIT).err().unwrap();
    assert!(why.contains("Another program"), "{why}");
}
