//! What main decides, with pretend roles, a pretend keeper and a pretend clock.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use wr_connect_host::link::messages::{
    AgentToMain, Frame, MainToAgent, MainToHelper, MainToNetwork, NetworkToMain,
};
use wr_connect_host::roles::main_loop::*;
use wr_connect_protocol::messages::{Cursor, Input};
use wr_connect_update::VERSION;
use wr_connect_update::contract::{ALIVE_EVERY, STOP_WITHIN, ToKeeper};
use wr_connect_update::state::Failure;

const MS: Duration = Duration::from_millis(1);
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
            MainToNetwork::UpdateStatus(failure) => match failure {
                Some(failure) => format!("network: rolled back {}", failure.reason),
                None => "network: nothing rolled back".into(),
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

    /// Only the log.
    fn logged(&mut self, event: Event) -> Vec<String> {
        let actions = self.main.handle(event, self.now).into_iter();
        actions
            .filter_map(|action| match action {
                Action::Log(text) => Some(text),
                _ => None,
            })
            .collect()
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
fn starts_each_role_once_its_place_is_known() {
    let mut test = Test::new();
    test.event(Event::Tick);
    assert_eq!(
        test.event(Event::Address(Some(address(1)))),
        [
            "start network 1 at 100.64.0.1:1000",
            "network: nothing rolled back"
        ]
    );
    assert_eq!(test.event(Event::Console(None)), [""; 0]);
    assert_eq!(test.event(Event::Console(Some(7))), ["start agent 2 in 7"]);
    assert_eq!(test.event(Event::Console(Some(7))), [""; 0]);
    assert_eq!(test.wait(SECOND * 60, &[1, 2]), [""; 0]);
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
fn what_is_left_from_an_earlier_client_changes_nothing() {
    let mut test = Test::connected();
    assert_eq!(
        test.network(1, NetworkToMain::Disconnected),
        ["agent: end", "keeper Alive"]
    );
    assert_eq!(test.agent(2, frame(1)), [""; 0]);
    assert_eq!(
        test.network(1, NetworkToMain::Connected),
        ["keeper Busy", "agent: begin 5000", "agent: next 2"]
    );
    assert_eq!(test.agent(2, frame(1)), [""; 0]);
    assert_eq!(test.agent(2, frame(2)), ["network: frame 2"]);
    assert_eq!(test.network(1, NetworkToMain::FrameSent { id: 1 }), [""; 0]);
}

#[test]
fn client_messages_count_only_while_it_is_connected() {
    let mut test = Test::running();
    let messages = || {
        [
            NetworkToMain::Input(Input::ReleaseAll),
            NetworkToMain::KeyframeRequest,
            NetworkToMain::Bitrate { kbps: 9_000 },
        ]
    };
    for message in messages() {
        assert_eq!(test.network(1, message), [""; 0]);
    }
    assert_eq!(
        test.network(1, NetworkToMain::Connected),
        ["keeper Busy", "agent: begin 5000", "agent: next 1"]
    );
    // The agent has not said yet that it runs, so input would only wait for it.
    assert_eq!(
        test.network(1, NetworkToMain::Input(Input::ReleaseAll)),
        [""; 0]
    );
    test.agent(2, AgentToMain::Alive);
    let passed: Vec<_> = messages()
        .into_iter()
        .flat_map(|message| test.network(1, message))
        .collect();
    assert_eq!(
        passed,
        ["agent: input", "agent: keyframe", "agent: bitrate 9000"]
    );
    test.network(1, NetworkToMain::Disconnected);
    for message in messages() {
        assert_eq!(test.network(1, message), [""; 0]);
    }
}

#[test]
fn cursor_and_statistics_go_to_a_client_only() {
    let mut test = Test::running();
    assert_eq!(
        test.agent(2, AgentToMain::Cursor(Cursor::Place(None))),
        [""; 0]
    );
    assert_eq!(test.agent(2, AgentToMain::Stats { encode_us: 3 }), [""; 0]);
    test.network(1, NetworkToMain::Connected);
    assert_eq!(
        test.agent(2, AgentToMain::Cursor(Cursor::Place(None))),
        ["network: cursor"]
    );
    assert_eq!(
        test.agent(2, AgentToMain::Stats { encode_us: 3 }),
        ["network: stats 3"]
    );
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
fn a_frame_that_leaves_while_there_is_no_agent_is_not_forgotten() {
    let mut test = Test::connected();
    test.agent(2, frame(1));
    test.ended(2);
    assert_eq!(test.network(1, NetworkToMain::FrameSent { id: 1 }), [""; 0]);
    assert_eq!(
        test.wait(FIRST_WAIT, &[1]),
        ["start agent 3 in 7", "agent: begin 5000", "agent: next 2"]
    );
}

#[test]
fn the_session_ends_with_the_network_process() {
    let mut test = Test::connected();
    assert_eq!(test.ended(1), ["kill 1", "agent: end", "keeper Alive"]);
    assert_eq!(
        test.wait(FIRST_WAIT, &[2]),
        [
            "start network 3 at 100.64.0.1:1000",
            "network: nothing rolled back"
        ]
    );
    assert_eq!(
        test.network(1, NetworkToMain::Input(Input::ReleaseAll)),
        [""; 0]
    );
    assert_eq!(
        test.network(3, NetworkToMain::Connected),
        ["keeper Busy", "agent: begin 5000", "agent: next 2"]
    );
}

#[test]
fn a_silent_role_is_started_again() {
    let mut test = Test::connected();
    // Alive once, then only the network process.
    test.wait(TICK_EVERY, &[1, 2]);
    assert_eq!(test.wait(SILENT_FOR - MS, &[1]), [""; 0]);
    // Other messages do not count.
    assert_eq!(test.agent(2, frame(1)), ["network: frame 1"]);
    assert_eq!(test.wait(MS, &[1]), ["kill 2"]);
    assert_eq!(
        test.wait(FIRST_WAIT, &[1]),
        ["start agent 3 in 7", "agent: begin 5000"]
    );
    // A new one has longer to say something.
    assert_eq!(test.wait(START_WITHIN - MS, &[1]), [""; 0]);
    assert_eq!(test.wait(MS, &[1]), ["kill 3"]);
}

#[test]
fn a_pause_of_the_whole_pc_is_not_silence() {
    let mut test = Test::connected();
    test.wait(TICK_EVERY, &[1, 2]);
    test.now += SECOND * 3600;
    assert_eq!(test.event(Event::Tick), ["keeper Busy"]);
    assert_eq!(test.wait(SILENT_FOR - MS, &[]), [""; 0]);
    let mut killed = test.wait(MS, &[]);
    killed.sort();
    assert_eq!(killed, ["agent: end", "kill 1", "kill 2"]);
}

#[test]
fn waits_longer_after_each_failure_until_a_steady_run() {
    let mut test = Test::running();
    let mut run = 2;
    for wait in [250, 500, 1000, 2000, 4000, 5000, 5000] {
        assert_eq!(test.ended(run), [format!("kill {run}")]);
        assert_eq!(test.wait(MS * (wait - 1), &[1]), [""; 0], "{wait}");
        run += 1;
        assert_eq!(test.wait(MS, &[1]), [format!("start agent {run} in 7")]);
    }
    test.wait(STEADY_AFTER, &[1, run]);
    test.ended(run);
    assert_eq!(
        test.wait(FIRST_WAIT, &[1]),
        [format!("start agent {} in 7", run + 1)]
    );
}

#[test]
fn another_session_gets_its_own_agent_and_the_client_stays() {
    let mut test = Test::connected();
    assert_eq!(test.event(Event::Console(Some(8))), ["agent: stop"]);
    // It is leaving, so it counts no more.
    assert_eq!(test.agent(2, frame(1)), [""; 0]);
    assert_eq!(
        test.ended(2),
        [
            "kill 2",
            "start agent 3 in 8",
            "agent: begin 5000",
            "agent: next 2"
        ]
    );

    // This one does not leave by itself, and there is no session for a while.
    assert_eq!(test.event(Event::Console(None)), ["agent: stop"]);
    assert_eq!(test.wait(LEAVE_WITHIN - MS, &[1]), [""; 0]);
    assert_eq!(test.wait(MS, &[1]), ["kill 3"]);
    assert_eq!(test.wait(SECOND * 60, &[1]), [""; 0]);
    assert_eq!(
        test.event(Event::Console(Some(9))),
        ["start agent 4 in 9", "agent: begin 5000", "agent: next 3"]
    );
}

#[test]
fn a_new_address_gets_a_new_network_process() {
    let mut test = Test::connected();
    assert_eq!(
        test.event(Event::Address(Some(address(2)))),
        ["network: stop", "agent: end", "keeper Alive"]
    );
    assert_eq!(
        test.ended(1),
        [
            "kill 1",
            "start network 3 at 100.64.0.2:1000",
            "network: nothing rolled back"
        ]
    );
    assert_eq!(test.event(Event::Address(None)), ["network: stop"]);
    assert_eq!(test.ended(3), ["kill 3"]);
    assert_eq!(test.wait(SECOND * 60, &[2]), [""; 0]);
}

#[test]
fn a_take_over_frees_the_host_before_the_check() {
    let mut test = Test::connected();
    assert_eq!(
        test.network(1, NetworkToMain::Disconnected),
        ["agent: end", "keeper Alive"]
    );
    assert_eq!(test.network(1, NetworkToMain::Check), ["keeper Check"]);
    assert_eq!(test.network(1, NetworkToMain::Retry), ["keeper Retry"]);
}

#[test]
fn the_keeper_hears_the_same_request_only_every_few_seconds() {
    let mut test = Test::running();
    assert_eq!(test.network(1, NetworkToMain::Check), ["keeper Check"]);
    test.now += ASK_AGAIN_AFTER - MS;
    for _ in 0..100 {
        assert_eq!(test.network(1, NetworkToMain::Check), [""; 0]);
    }
    // The other request does not wait for this one.
    assert_eq!(test.network(1, NetworkToMain::Retry), ["keeper Retry"]);
    assert_eq!(test.network(1, NetworkToMain::Retry), [""; 0]);
    test.now += MS;
    assert_eq!(test.network(1, NetworkToMain::Check), ["keeper Check"]);
    assert_eq!(test.network(1, NetworkToMain::Retry), [""; 0]);
}

#[test]
fn the_network_process_always_knows_what_was_rolled_back() {
    let mut test = Test::running();
    let failure = || {
        Some(Failure {
            version: VERSION,
            reason: "it hung".into(),
        })
    };
    assert_eq!(
        test.event(Event::UpdateStatus(failure())),
        ["network: rolled back it hung"]
    );
    assert_eq!(test.event(Event::UpdateStatus(failure())), [""; 0]);
    test.ended(1);
    assert_eq!(
        test.wait(FIRST_WAIT, &[2]),
        [
            "start network 3 at 100.64.0.1:1000",
            "network: rolled back it hung"
        ]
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

#[test]
fn stop_does_not_wait_for_a_role_that_hangs() {
    let mut test = Test::connected();
    test.event(Event::Stop);
    assert!(LEAVE_WITHIN < STOP_WITHIN);
    assert_eq!(test.wait(LEAVE_WITHIN - MS, &[]), [""; 0]);
    assert_eq!(test.wait(MS, &[]), ["kill 1", "kill 2", "exit"]);
}

#[test]
fn stop_with_nothing_running_exits_at_once() {
    let mut test = Test::new();
    assert_eq!(test.event(Event::Stop), ["keeper Ready", "exit"]);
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

#[test]
fn the_log_says_what_happens_but_no_address() {
    let mut test = Test::new();
    let event = Event::Address(Some(address(1)));
    assert_eq!(test.logged(event), ["Listening on port 1000."]);
    test.event(Event::Console(Some(7)));
    let agent = |message| Event::Agent { run: 2, message };
    let network = |message| Event::Network { run: 1, message };
    assert_eq!(
        test.logged(agent(AgentToMain::Alive)),
        ["The session agent works."]
    );
    assert_eq!(test.logged(agent(AgentToMain::Alive)), [""; 0]);
    assert_eq!(
        test.logged(network(NetworkToMain::Connected)),
        ["A client connected."]
    );
    test.event(agent(frame(1)));
    test.event(agent(AgentToMain::Stats { encode_us: 2_500 }));
    test.now += COUNT_EVERY;
    assert_eq!(
        test.logged(Event::Tick),
        ["Video in the last 60 s: 1 frames, 0 kbps, 2.5 ms to encode one."]
    );
    test.now += SECOND;
    assert_eq!(
        test.logged(network(NetworkToMain::Disconnected)),
        [
            "Video in the last 1 s: 0 frames, 0 kbps, 2.5 ms to encode one.",
            "The client is disconnected."
        ]
    );
}

#[test]
fn nobody_can_fill_the_log() {
    let mut test = Test::running();
    let problem = |text: String| Event::Network {
        run: 1,
        message: NetworkToMain::Problem(text),
    };
    let said = test.logged(problem("a wrong key".into()));
    assert_eq!(said, ["Network process: a wrong key"]);
    assert_eq!(test.logged(problem("a wrong key".into())), [""; 0]);
    let count = (0..1000)
        .flat_map(|i| test.logged(problem(format!("a wrong key from {i}"))))
        .count();
    assert!(count < 100, "{count}");
    test.now += SAY_AGAIN_AFTER;
    assert_eq!(test.logged(problem("a wrong key".into())).len(), 1);
}

#[test]
fn a_role_that_keeps_failing_is_logged_once() {
    let mut test = Test::running();
    let mut lines = 0;
    for run in 2..20 {
        let why = "it crashed".into();
        lines += test.logged(Event::Ended { run, why }).len();
        test.wait(LONGEST_WAIT, &[1]);
    }
    assert_eq!(lines, 1);
}
