//! What a client does with a host of another version. The host and the clock are made up.

use std::collections::VecDeque;
use std::time::Duration;

use wr_connect_client::attempt::{ASK_EVERY, GIVE_UP, OLD_NEWS, Outside, Trouble, Waiting, follow};
use wr_connect_net::NotConnected;
use wr_connect_protocol::handshake::{Answer, Refused, Request, Status};
use wr_connect_update::Version;

type Reply = Result<&'static str, NotConnected>;

/// Gives each reply once, and the last one for ever.
struct Host {
    replies: VecDeque<Reply>,
    newest: Option<Version>,
    now: Duration,
    cancel_at: Duration,
    asked: Vec<Request>,
    shown: Vec<Waiting>,
}

impl Host {
    fn new(replies: impl IntoIterator<Item = Reply>) -> Self {
        Self {
            replies: replies.into_iter().collect(),
            newest: None,
            now: Duration::ZERO,
            cancel_at: Duration::MAX,
            asked: Vec::new(),
            shown: Vec::new(),
        }
    }

    fn follow(&mut self, first: Request) -> Result<&'static str, Trouble> {
        follow(self, version("0.2.0"), first)
    }
}

impl Outside for Host {
    type Connected = &'static str;

    fn connect(&mut self, request: Request) -> Reply {
        self.asked.push(request);
        match self.replies.len() {
            1 => self.replies[0].clone(),
            _ => self.replies.pop_front().unwrap(),
        }
    }

    fn newest(&mut self) -> Option<Version> {
        self.newest
    }

    fn now(&self) -> Duration {
        self.now
    }

    fn pause(&mut self, time: Duration) {
        self.now += time;
    }

    fn cancelled(&self) -> bool {
        self.now >= self.cancel_at
    }

    fn show(&mut self, waiting: Waiting) {
        if self.shown.last() != Some(&waiting) {
            self.shown.push(waiting);
        }
    }
}

fn version(text: &str) -> Version {
    text.parse().unwrap()
}

fn says(host: &str, status: Option<Status>, text: &str) -> Reply {
    Err(NotConnected::OtherVersion {
        host: version(host),
        answer: Some(Answer {
            status,
            text: text.into(),
        }),
    })
}

fn fine() -> Reply {
    says("0.1.6", Some(Status::Fine), "Looking.")
}

fn away() -> Reply {
    Err(NotConnected::Unreachable(([127, 0, 0, 1], 1).into()))
}

fn failure(result: Result<&'static str, Trouble>) -> String {
    match result {
        Err(Trouble::HostUpdate(why)) => why,
        other => panic!("{other:?}"),
    }
}

#[test]
fn it_connects_by_itself_once_the_host_is_back() {
    let in_use = says("0.1.6", Some(Status::InUse), "In use.");
    let ended = Err(NotConnected::Failed("It ended.".into()));
    let mut host = Host::new([in_use, fine(), ended, away(), Ok("connected")]);
    host.newest = Some(version("0.2.0"));
    assert_eq!(host.follow(Request::Check), Ok("connected"));
    // One request, and then only how it goes.
    assert_eq!(host.asked[0], Request::Check);
    assert!(host.asked[1..].iter().all(|it| *it == Request::Status));
    let shown = [Waiting::InUse, Waiting::Updating, Waiting::Restarting];
    assert_eq!(host.shown, shown);
}

#[test]
fn it_gives_up_after_three_minutes_and_says_what_it_waited_for() {
    let in_use = says("0.1.6", Some(Status::InUse), "In use.");
    for (last, words) in [
        (fine(), "still has version 0.1.6"),
        (in_use, "once nobody is connected"),
        (away(), "not back after 3 minutes"),
    ] {
        let mut host = Host::new([fine(), last]);
        let why = failure(host.follow(Request::Check));
        assert!(why.contains(words), "{why}");
        assert!(host.now >= GIVE_UP && host.now <= GIVE_UP + ASK_EVERY);
    }
}

#[test]
fn the_user_can_cancel() {
    let mut host = Host::new([fine()]);
    host.cancel_at = Duration::from_secs(7);
    assert_eq!(host.follow(Request::Check), Err(Trouble::Cancelled));
    assert!(host.now < Duration::from_secs(10));
}

#[test]
fn a_failure_is_shown_at_once_and_try_again_does_not_repeat_it() {
    let failed = || says("0.1.6", Some(Status::Failed), "It did not start.");
    let mut host = Host::new([failed()]);
    let why = failure(host.follow(Request::Check));
    assert!(why.ends_with("0.1.6. It did not start."), "{why}");
    assert_eq!(host.asked.len(), 1);

    // An answer from before the new try does not count, but one that stays does.
    let mut host = Host::new([fine(), failed(), fine(), Ok("connected")]);
    assert_eq!(host.follow(Request::Retry), Ok("connected"));
    assert_eq!(host.asked[..2], [Request::Retry, Request::Status]);
    let mut host = Host::new([fine(), failed()]);
    failure(host.follow(Request::Retry));
    assert!(host.now >= OLD_NEWS && host.now <= OLD_NEWS + ASK_EVERY);

    // What a later version may answer is shown as it is.
    for status in [Some(Status::UnknownRequest), None] {
        let why = failure(Host::new([says("0.1.6", status, "News.")]).follow(Request::Check));
        assert!(why.ends_with("News."), "{why}");
    }
}

/// A test build. The host can never get its version, so nobody waits for that.
#[test]
fn a_client_newer_than_every_release_says_so_at_once() {
    let mut host = Host::new([fine()]);
    host.newest = Some(version("0.1.9"));
    let why = failure(host.follow(Request::Check));
    assert!(why.contains("newest release is 0.1.9"), "{why}");
    assert_eq!((host.asked.len(), host.now), (1, Duration::ZERO));
}

#[test]
fn a_host_that_updated_only_halfway_is_asked_again() {
    let halfway = || says("0.1.9", Some(Status::Fine), "Looking.");
    let mut host = Host::new([fine(), halfway(), halfway(), Ok("connected")]);
    assert_eq!(host.follow(Request::Check), Ok("connected"));
    let (check, status) = (Request::Check, Request::Status);
    assert_eq!(host.asked, [check, status, check, status]);
}

/// Waiting would not help with any of these, also not in the middle of an update.
#[test]
fn everything_else_ends_it() {
    let newer = NotConnected::OtherVersion {
        host: version("0.3.0"),
        answer: None,
    };
    let wrong = NotConnected::Refused(Refused::WrongKey);
    for why in [newer, wrong, NotConnected::InUse] {
        for before in [None, Some(fine())] {
            let mut host = Host::new(before.into_iter().chain([Err(why.clone())]));
            let trouble = Trouble::NotConnected(why.clone());
            assert_eq!(host.follow(Request::Check), Err(trouble));
        }
    }
    let result = Host::new([away()]).follow(Request::Check);
    assert!(matches!(result, Err(Trouble::NotConnected(_))));
}
