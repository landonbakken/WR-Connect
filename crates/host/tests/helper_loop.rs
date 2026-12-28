//! When main starts and ends the user helper, with pretend processes and a pretend clock.

use std::time::{Duration, Instant};

use wr_connect_host::link::messages::{
    AgentToMain, HelperToMain, MainToHelper, MainToNetwork, NetworkToMain,
};
use wr_connect_host::roles::main_loop::*;

const MS: Duration = Duration::from_millis(1);
const SECOND: Duration = Duration::from_secs(1);
const NOTHING: [&str; 0] = [];

/// The actions as text, without the log.
fn name(action: &Action) -> Option<String> {
    Some(match action {
        Action::StartHelper { run, session } => format!("start {run} in {session}"),
        Action::ToHelper(MainToHelper::Stop) => "stop".into(),
        Action::ToHelper(MainToHelper::ClipNext { .. }) => return None,
        Action::ToHelper(_) => "helper".into(),
        Action::Kill { run } => format!("kill {run}"),
        Action::StartAgent { run, .. } => format!("start agent {run}"),
        Action::StartNetwork { run, .. } => format!("start network {run}"),
        Action::ToAgent(_) => "agent".into(),
        Action::Keeper(word) => format!("keeper {word:?}"),
        Action::Exit => "exit".into(),
        Action::ToNetwork(MainToNetwork::UpdateStatus(_)) | Action::Log(_) => return None,
        Action::ToNetwork(_) => "network".into(),
    })
}

struct Test {
    main: MainLoop,
    now: Instant,
    log: Vec<String>,
}

impl Test {
    /// The agent is 1, in session 7. Nobody is signed in.
    fn new() -> Self {
        let now = Instant::now();
        let mut test = Self {
            main: MainLoop::new(now),
            now,
            log: Vec::new(),
        };
        assert_eq!(
            test.event(Event::Console(Some(7))),
            ["keeper Ready", "start agent 1"]
        );
        test
    }

    /// The helper is 2.
    fn signed_in() -> Self {
        let mut test = Self::new();
        assert_eq!(test.event(Event::User(Some(7))), ["start 2 in 7"]);
        test
    }

    fn event(&mut self, event: Event) -> Vec<String> {
        let actions = self.main.handle(event, self.now);
        for action in &actions {
            if let Action::Log(text) = action {
                self.log.push(text.clone());
            }
        }
        actions.iter().filter_map(name).collect()
    }

    fn ended(&mut self, run: u32) -> Vec<String> {
        let why = "it crashed".into();
        self.event(Event::Ended { run, why })
    }

    /// Ticks with the agent alive, and the helper with this number.
    fn wait(&mut self, time: Duration, helper: u32) -> Vec<String> {
        let end = self.now + time;
        let mut all = Vec::new();
        while self.now < end {
            self.now = (self.now + TICK_EVERY).min(end);
            let message = AgentToMain::Alive;
            all.extend(self.event(Event::Agent { run: 1, message }));
            let message = HelperToMain::Alive;
            all.extend(self.event(Event::Helper {
                run: helper,
                message,
            }));
            all.extend(self.event(Event::Tick));
        }
        all.retain(|name| name != "keeper Alive");
        all
    }
}

#[test]
fn it_runs_from_sign_in_to_sign_out() {
    let mut test = Test::new();
    // The login screen, for an hour.
    for _ in 0..3600 {
        assert_eq!(test.event(Event::User(None)), NOTHING);
        assert_eq!(test.wait(SECOND, 0), NOTHING);
    }
    assert_eq!(test.log, ["The session agent works."]);
    assert_eq!(test.event(Event::User(Some(7))), ["start 2 in 7"]);
    assert_eq!(test.event(Event::User(Some(7))), NOTHING);
    assert_eq!(test.wait(SECOND * 60, 2), NOTHING);
    assert_eq!(test.log[1..], ["The user helper works."]);
    assert_eq!(test.event(Event::User(None)), ["stop"]);
    assert_eq!(test.ended(2), ["kill 2"]);
    assert_eq!(test.wait(SECOND * 60, 0), NOTHING);
    assert_eq!(test.log.len(), 2);
}

#[test]
fn one_that_dies_or_hangs_is_started_again() {
    let mut test = Test::signed_in();
    test.wait(SECOND, 2);
    assert_eq!(test.ended(2), ["kill 2"]);
    assert_eq!(test.wait(FIRST_WAIT, 0), ["start 3 in 7"]);
    test.wait(TICK_EVERY, 3);
    // An old one that still talks does not count.
    assert_eq!(test.wait(SILENT_FOR - MS, 2), NOTHING);
    assert_eq!(test.wait(MS, 2), ["kill 3"]);
}

/// With a stand-in for Windows: no test may lock the PC it runs on.
#[cfg(windows)]
#[test]
fn lock_host_reaches_the_helper_of_the_signed_in_user() {
    use std::io;
    use wr_connect_host::link::{Receiver, Sender};
    use wr_connect_host::roles::helper::serve;

    let mut test = Test::signed_in();
    test.event(Event::Address(Some(([100, 64, 0, 1], 1000).into())));
    let network = |message| Event::Network { run: 3, message };
    test.event(network(NetworkToMain::Connected));
    let actions = test.main.handle(network(NetworkToMain::LockHost), test.now);
    let lock = actions.into_iter().find_map(|action| match action {
        Action::ToHelper(message) => Some(message),
        _ => None,
    });

    let (from_main, to_helper) = io::pipe().unwrap();
    let (from_helper, to_main) = io::pipe().unwrap();
    let mut to_helper = Sender::new(to_helper);
    to_helper
        .send(&lock.expect("nothing for the helper"))
        .unwrap();
    to_helper.send(&MainToHelper::Stop).unwrap();
    let mut locked = 0;
    serve(
        Receiver::new(from_main),
        Sender::new(to_main),
        |orders, _, _| orders.iter().for_each(drop),
        |orders, _, _| orders.iter().for_each(drop),
        || {
            locked += 1;
            Err("It did not lock.".into())
        },
    )
    .unwrap();
    assert_eq!(locked, 1);

    let mut from_helper = Receiver::<_, HelperToMain>::new(from_helper);
    let mut told = false;
    while let Some(message) = from_helper.next_message().unwrap() {
        told |= matches!(message, HelperToMain::Problem(why) if why == "It did not lock.");
    }
    assert!(told);
}
