//! What main decides, with pretend roles, a pretend keeper and a pretend clock.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use wr_connect_host::link::messages::{
    AgentToMain, Frame, MainToAgent, MainToHelper, MainToNetwork, NetworkToMain,
};
use wr_connect_host::roles::main_loop::*;
use wr_connect_protocol::messages::Input;
use wr_connect_update::contract::{ALIVE_EVERY, ToKeeper};
use wr_connect_update::state::Failure;
use wr_connect_update::status::CheckResult;

const SECOND: Duration = Duration::from_secs(1);

fn address(last: u8) -> SocketAddr {
    ([100, 64, 0, last], 1000).into()
}

/// The actions as text, because messages have no `Debug`.
fn name(action: &Action) -> String {
    match action {
        Action::Keeper(word) => format!("keeper {word:?}"),
        Action::StartNetwork { run, address } => format!("start network {run} at {address}"),
        Action::StartAgent { run, session } => format!("start agent {run} in {session}"),
        Action::StartHelper { run, session } => format!("start helper {run} in {session}"),
        Action::ToHelper(message) => match message {
            MainToHelper::Begin { sound_kbps } => format!("helper: begin {sound_kbps}"),
            MainToHelper::SoundBitrate { kbps } => format!("helper: sound {kbps}"),
            MainToHelper::ClipNext { id } => format!("helper: clip {id}"),
            MainToHelper::Clip(_) => "helper: clip".into(),
            MainToHelper::End => "helper: end".into(),
            MainToHelper::Stop => "helper: stop".into(),
        },
        Action::ToNetwork(message) => match message {
            MainToNetwork::Start { .. } => panic!("only the caller has the key"),
            MainToNetwork::Frame(frame) => format!("network: frame {}", frame.id),
            MainToNetwork::Cursor(_) => "network: cursor".into(),
            MainToNetwork::Sound(packet) => format!("network: sound {}", packet.number),
            MainToNetwork::Clip(_) => "network: clip".into(),
            MainToNetwork::ClipTaken => "network: clip taken".into(),
            MainToNetwork::Stats { encode_us } => format!("network: stats {encode_us}"),
            MainToNetwork::UpdateStatus(status) => match &status.rolled_back {
                Some(failure) => format!("network: rolled back {}", failure.reason),
                None => format!("network: update {:?}", status.check),
            },
            MainToNetwork::Stop => "network: stop".into(),
        },
        Action::ToAgent(message) => match message {
            MainToAgent::Begin { bitrate_kbps } => format!("agent: begin {bitrate_kbps}"),
            MainToAgent::End => "agent: end".into(),
            MainToAgent::Input(_) => "agent: input".into(),
            MainToAgent::Keyframe => "agent: keyframe".into(),
            MainToAgent::Bitrate { kbps } => format!("agent: bitrate {kbps}"),
            MainToAgent::SendNext { id } => format!("agent: next {id}"),
            MainToAgent::Stop => "agent: stop".into(),
        },
        Action::Kill { run } => format!("kill {run}"),
        Action::Log(_) => "log".into(),
        Action::Exit => "exit".into(),
    }
}

struct Test {
    main: MainLoop,
    now: Instant,
}

impl Test {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            main: MainLoop::new(now),
            now,
        }
    }

    /// The network process is 1 and the agent is 2, in session 7.
    fn running() -> Self {
        let mut test = Self::new();
        test.event(Event::Address(Some(address(1))));
        test.event(Event::Console(Some(7)));
        test
    }

    /// Also with a client, and permission for frame 1.
    fn connected() -> Self {
        let mut test = Self::running();
        test.network(1, NetworkToMain::Connected);
        test
    }

    /// Without the log.
    fn event(&mut self, event: Event) -> Vec<String> {
        let actions = self.main.handle(event, self.now);
        let names = actions.iter().map(name);
        names.filter(|name| name != "log").collect()
    }

    fn network(&mut self, run: u32, message: NetworkToMain) -> Vec<String> {
        self.event(Event::Network { run, message })
    }

    fn agent(&mut self, run: u32, message: AgentToMain) -> Vec<String> {
        self.event(Event::Agent { run, message })
    }

    fn ended(&mut self, run: u32) -> Vec<String> {
        let why = "it crashed".into();
        self.event(Event::Ended { run, why })
    }

    /// Ticks as the caller must, with the given processes alive. Leaves out the keeper's words.
    fn wait(&mut self, time: Duration, alive: &[u32]) -> Vec<String> {
        let end = self.now + time;
        let mut all = Vec::new();
        while self.now < end {
            self.now = (self.now + TICK_EVERY).min(end);
            for run in alive.iter().copied() {
                // Each is ignored by the role that the number does not belong to.
                all.extend(self.network(run, NetworkToMain::Alive));
                all.extend(self.agent(run, AgentToMain::Alive));
            }
            all.extend(self.event(Event::Tick));
        }
        all.retain(|name| !name.starts_with("keeper"));
        all
    }
}

fn frame(id: u32) -> AgentToMain {
    AgentToMain::Frame(Frame {
        id,
        keyframe: true,
        captured_us: 5,
        data: vec![1],
    })
}

#[test]
fn ready_without_a_network_monitor_or_client_then_alive() {
    let mut test = Test::new();
    assert_eq!(test.event(Event::Tick), ["keeper Ready"]);
    let mut words = Vec::new();
    for _ in 0..(ALIVE_EVERY * 3).as_millis() / TICK_EVERY.as_millis() {
        test.now += TICK_EVERY;
        words.extend(test.event(Event::Tick));
    }
    assert_eq!(words, ["keeper Alive"; 3]);
}

#[test]
fn one_frame_at_a_time() {
    let mut test = Test::running();
    assert_eq!(
        test.network(1, NetworkToMain::Connected),
        ["keeper Busy", "agent: begin 5000", "agent: next 1"]
    );
    assert_eq!(test.agent(2, frame(1)), ["network: frame 1"]);
    // Used up, whatever comes now.
    assert_eq!(test.agent(2, frame(1)), [""; 0]);
    assert_eq!(test.agent(2, frame(2)), [""; 0]);
    assert_eq!(test.network(1, NetworkToMain::FrameSent { id: 2 }), [""; 0]);
    assert_eq!(
        test.network(1, NetworkToMain::FrameSent { id: 1 }),
        ["agent: next 2"]
    );
    assert_eq!(test.network(1, NetworkToMain::FrameSent { id: 1 }), [""; 0]);
}

#[test]
fn a_new_agent_continues_the_session() {
    let mut test = Test::connected();
    test.network(1, NetworkToMain::Bitrate { kbps: 9_000 });
    assert_eq!(test.ended(2), ["kill 2"]);
    // Nobody to give it to.
    assert_eq!(
        test.network(1, NetworkToMain::Input(Input::ReleaseAll)),
        [""; 0]
    );
    assert_eq!(
        test.wait(FIRST_WAIT, &[1]),
        ["start agent 3 in 7", "agent: begin 9000", "agent: next 2"]
    );
    // From the one that ended.
    assert_eq!(test.agent(2, frame(2)), [""; 0]);
    assert_eq!(test.agent(3, frame(2)), ["network: frame 2"]);

    // This time the frame is still with the network process.
    assert_eq!(test.ended(3), ["kill 3"]);
    assert_eq!(
        test.wait(SECOND, &[1]),
        ["start agent 4 in 7", "agent: begin 9000"]
    );
    assert_eq!(
        test.network(1, NetworkToMain::FrameSent { id: 2 }),
        ["agent: next 3"]
    );
}

#[test]
fn stop_releases_everything_then_exits() {
    let mut test = Test::connected();
    assert_eq!(
        test.event(Event::Stop),
        ["network: stop", "agent: end", "keeper Alive", "agent: stop"]
    );
    // Nothing starts again.
    assert_eq!(test.event(Event::Console(Some(8))), [""; 0]);
    assert_eq!(test.ended(2), ["kill 2"]);
    assert_eq!(test.ended(1), ["kill 1", "exit"]);
    assert_eq!(test.event(Event::Tick), [""; 0]);
}

fn news(line: &str, result: CheckResult) -> Event {
    Event::Keeper(KeeperNews {
        last_check: Some((line.into(), result)),
        ..Default::default()
    })
}

#[test]
fn clients_hear_how_the_check_went() {
    let nothing = || news("12:00 nothing", CheckResult::Nothing);
    let mut test = Test::running();
    // From before anybody asked.
    assert!(test.event(nothing()).is_empty());
    let asked = test.network(1, NetworkToMain::Check);
    assert_eq!(asked, ["keeper Check"]);
    // The keeper says nothing when the result is the same again, so that takes a while.
    assert!(test.wait(CHECKED_AFTER - SECOND, &[1, 2]).is_empty());
    let told = test.wait(SECOND, &[1, 2]);
    assert_eq!(told, ["network: update Nothing"]);

    // The next request begins afresh, and a new line is a result at once.
    test.wait(CHECK_AGAIN_AFTER, &[1, 2]);
    let asked = test.network(1, NetworkToMain::Check);
    assert_eq!(asked, ["keeper Check", "network: update Unknown"]);
    let why = CheckResult::Failed("No disk.".into());
    let told = test.event(news("12:01 failed", why));
    assert_eq!(told, ["network: update Failed(\"No disk.\")"]);

    // A download can be seen, and so can a version that was given up on.
    let installing = Event::Keeper(KeeperNews {
        installing: true,
        ..Default::default()
    });
    assert_eq!(test.event(installing), ["network: update Installing"]);
    let rolled_back = Event::Keeper(KeeperNews {
        rolled_back: Some(Failure {
            version: "9.0.0".parse().unwrap(),
            reason: "it crashed".into(),
        }),
        ..Default::default()
    });
    assert_eq!(test.event(rolled_back), ["network: rolled back it crashed"]);
}

/// The keeper keeps the request until the session is over, so nothing from before is its result.
#[test]
fn a_check_waits_for_the_end_of_the_session() {
    let mut test = Test::connected();
    test.event(news("12:00 nothing", CheckResult::Nothing));
    test.network(1, NetworkToMain::Check);
    let told = test.wait(CHECKED_AFTER * 2, &[1, 2]);
    assert!(told.contains(&"network: update Nothing".into()));
    let ended = test.network(1, NetworkToMain::Disconnected);
    assert!(ended.contains(&"keeper Alive".into()));
    assert!(ended.contains(&"network: update Unknown".into()));
    let told = test.wait(CHECKED_AFTER, &[1, 2]);
    assert_eq!(told, ["network: update Nothing"]);
}

#[test]
fn requests_that_come_too_often_never_reach_the_keeper() {
    let mut test = Test::running();
    let (mut checks, mut retries) = (0, 0);
    for _ in 0..600 {
        test.now += SECOND / 10;
        test.network(1, NetworkToMain::Alive);
        test.agent(2, AgentToMain::Alive);
        for message in [NetworkToMain::Check, NetworkToMain::Retry] {
            for word in test.network(1, message) {
                checks += u32::from(word == "keeper Check");
                retries += u32::from(word == "keeper Retry");
            }
        }
    }
    // In a minute.
    assert_eq!((checks, retries), (6, 1));
    // Trying again too soon at least looks for a newer version.
    let mut test = Test::running();
    let retry = |test: &mut Test| test.network(1, NetworkToMain::Retry);
    assert_eq!(retry(&mut test), ["keeper Retry"]);
    test.now += SECOND;
    assert_eq!(retry(&mut test), ["keeper Check"]);
    test.now += SECOND;
    assert!(retry(&mut test).is_empty());
}

/// A small fixed-seed generator, so a failure can be repeated.
struct Random(u64);

impl Random {
    fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % end as u64) as usize
    }
}

/// What the pretend processes, the client and the keeper know.
#[derive(Default)]
struct World {
    /// The newest process of each role, while it runs.
    network: Option<u32>,
    agent: Option<u32>,
    /// Told to stop.
    network_leaving: bool,
    agent_leaving: bool,
    client: bool,
    /// Since the agent heard `Begin`.
    begun: bool,
    /// Permissions the agent has. More than one is a mistake.
    permits: Vec<u32>,
    /// Frames the network process has not sent yet.
    frames: Vec<u32>,
    /// The keeper's last word.
    busy: bool,
    told: Option<Instant>,
    frames_sent: u32,
    exited: bool,
}

impl World {
    fn apply(&mut self, actions: Vec<Action>, now: Instant) {
        for action in actions {
            assert!(!self.exited);
            match action {
                Action::Keeper(word) => {
                    assert_eq!(self.told.is_none(), word == ToKeeper::Ready);
                    match word {
                        ToKeeper::Busy => self.busy = true,
                        ToKeeper::Alive => self.busy = false,
                        ToKeeper::Ready => {}
                        ToKeeper::Check | ToKeeper::Retry => continue,
                    }
                    self.told = Some(now);
                }
                Action::StartNetwork { run, .. } => {
                    assert!(self.network.is_none(), "two network processes");
                    self.network = Some(run);
                    self.network_leaving = false;
                    self.client = false;
                    self.frames.clear();
                }
                Action::StartAgent { run, .. } => {
                    assert!(self.agent.is_none(), "two agents");
                    self.agent = Some(run);
                    self.agent_leaving = false;
                    self.begun = false;
                    self.permits.clear();
                }
                Action::StartHelper { .. } | Action::ToHelper(_) => panic!("nobody is signed in"),
                Action::Kill { run } => {
                    if self.network == Some(run) {
                        self.network = None;
                        self.client = false;
                        self.frames.clear();
                    } else if self.agent == Some(run) {
                        self.agent = None;
                    } else {
                        panic!("{run} does not run");
                    }
                }
                Action::ToNetwork(message) => {
                    assert!(self.network.is_some() && !self.network_leaving);
                    match message {
                        MainToNetwork::Frame(frame) => {
                            assert!(self.client);
                            self.frames.push(frame.id);
                            assert!(self.frames.len() == 1, "a frame is queued");
                        }
                        MainToNetwork::Stop => {
                            self.network_leaving = true;
                            self.frames.clear();
                        }
                        _ => {}
                    }
                }
                Action::ToAgent(message) => {
                    assert!(self.agent.is_some() && !self.agent_leaving);
                    match message {
                        MainToAgent::Begin { .. } => {
                            assert!(!self.begun);
                            self.begun = true;
                        }
                        MainToAgent::End => {
                            assert!(self.begun);
                            self.begun = false;
                            self.permits.clear();
                        }
                        MainToAgent::SendNext { id } => {
                            assert!(self.begun && self.frames.is_empty());
                            self.permits.push(id);
                            assert!(self.permits.len() == 1, "two permissions");
                        }
                        MainToAgent::Input(_) => assert!(self.begun),
                        MainToAgent::Keyframe | MainToAgent::Bitrate { .. } => {
                            assert!(self.begun);
                        }
                        MainToAgent::Stop => self.agent_leaving = true,
                    }
                }
                Action::Log(_) => {}
                Action::Exit => {
                    assert!(self.network.is_none() && self.agent.is_none());
                    self.exited = true;
                }
            }
        }
    }

    /// True between any two events.
    fn check(&self, now: Instant) {
        let session = self.client && !self.network_leaving;
        assert_eq!(self.busy, session, "the keeper was told something false");
        assert!(now - self.told.unwrap() < ALIVE_EVERY + TICK_EVERY);
        if self.agent.is_some() && !self.agent_leaving {
            assert_eq!(self.begun, session);
            // One permission, with one of the two.
            let permits = self.permits.len() + self.frames.len();
            assert_eq!(permits, usize::from(session));
        }
    }
}

#[test]
fn random_failures_never_leave_a_session_stuck() {
    let mut frames_sent = 0;
    for seed in 1..=500 {
        let mut random = Random(seed * 0x9E37_79B9);
        let mut test = Test::new();
        let mut world = World::default();
        let give = |test: &mut Test, world: &mut World, event| {
            world.apply(test.main.handle(event, test.now), test.now);
        };
        let ended = |run| Event::Ended {
            run,
            why: "it crashed".into(),
        };
        give(&mut test, &mut world, Event::Tick);
        for _ in 0..600 {
            let network = world.network.unwrap_or(1);
            let agent = world.agent.unwrap_or(2);
            let to_main = |message| Event::Network {
                run: network,
                message,
            };
            let choice = random.below(20);
            match choice {
                // The agent uses its permission, or an old message from it arrives.
                0..4 => {
                    let used = world.permits.pop();
                    let id = used.unwrap_or(random.below(50) as u32);
                    let message = frame(id);
                    give(
                        &mut test,
                        &mut world,
                        Event::Agent {
                            run: agent,
                            message,
                        },
                    );
                }
                // The same for the network process.
                4..8 => {
                    let sent = world.frames.pop();
                    world.frames_sent += u32::from(sent.is_some());
                    let id = sent.unwrap_or(random.below(50) as u32);
                    let message = to_main(NetworkToMain::FrameSent { id });
                    give(&mut test, &mut world, message);
                }
                8..10 if world.network.is_some() && !world.network_leaving => {
                    world.client = !world.client;
                    world.frames.clear();
                    let message = to_main(if world.client {
                        NetworkToMain::Connected
                    } else {
                        NetworkToMain::Disconnected
                    });
                    give(&mut test, &mut world, message);
                }
                10 => {
                    let message = to_main(NetworkToMain::Input(Input::ReleaseAll));
                    give(&mut test, &mut world, message);
                }
                11 if random.below(3) == 0 => {
                    let run = [network, agent][random.below(2)];
                    give(&mut test, &mut world, ended(run));
                }
                12 if random.below(3) == 0 => {
                    let session = [None, Some(1), Some(2)][random.below(3)];
                    give(&mut test, &mut world, Event::Console(session));
                }
                13 if random.below(3) == 0 => {
                    let place = [None, Some(address(1)), Some(address(2))][random.below(3)];
                    give(&mut test, &mut world, Event::Address(place));
                }
                // From a process that is long gone.
                14 => {
                    let run = random.below(network.min(agent) as usize) as u32;
                    let message = NetworkToMain::Connected;
                    give(&mut test, &mut world, Event::Network { run, message });
                    give(&mut test, &mut world, ended(run));
                }
                // Now and then a role says nothing for a while.
                _ => {
                    let silent = random.below(12) == 0;
                    for _ in 0..random.below(if silent { 80 } else { 8 }) {
                        test.now += TICK_EVERY;
                        if !silent {
                            let message = to_main(NetworkToMain::Alive);
                            give(&mut test, &mut world, message);
                            let message = AgentToMain::Alive;
                            give(
                                &mut test,
                                &mut world,
                                Event::Agent {
                                    run: agent,
                                    message,
                                },
                            );
                        }
                        give(&mut test, &mut world, Event::Tick);
                        world.check(test.now);
                    }
                }
            }
            world.check(test.now);
        }

        // When the failures stop, everything runs again within the longest wait.
        give(&mut test, &mut world, Event::Console(Some(3)));
        give(&mut test, &mut world, Event::Address(Some(address(3))));
        for _ in 0..(LEAVE_WITHIN + LONGEST_WAIT).as_millis() / TICK_EVERY.as_millis() {
            test.now += TICK_EVERY;
            if let Some(run) = world.network {
                let message = NetworkToMain::Alive;
                give(&mut test, &mut world, Event::Network { run, message });
            }
            if let Some(run) = world.agent {
                let message = AgentToMain::Alive;
                give(&mut test, &mut world, Event::Agent { run, message });
            }
            give(&mut test, &mut world, Event::Tick);
            world.check(test.now);
        }
        assert!(
            world.network.is_some() && world.agent.is_some(),
            "seed {seed}"
        );
        assert!(
            !world.network_leaving && !world.agent_leaving,
            "seed {seed}"
        );
        frames_sent += world.frames_sent;

        // And the keeper can always end it.
        give(&mut test, &mut world, Event::Stop);
        test.now += LEAVE_WITHIN;
        give(&mut test, &mut world, Event::Tick);
        assert!(world.exited, "seed {seed}");
    }
    assert!(frames_sent > 1000, "only {frames_sent} frames arrived");
}
