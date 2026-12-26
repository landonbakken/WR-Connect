//! The agent's threads with pretend input and a pretend screen: nothing stays pressed, whatever
//! ends it. Nothing is pressed on this PC.
#![cfg(windows)]

use std::io::{self, PipeWriter, Write};
use std::sync::mpsc::{self, Receiver as Inbox};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use wr_connect_host::input::{Event, Injector, Press};
use wr_connect_host::link::messages::{AgentToMain, MainToAgent};
use wr_connect_host::link::{Receiver, Sender, pair};
use wr_connect_host::roles::agent::input::Place;
use wr_connect_host::roles::agent::quality::Smaller;
use wr_connect_host::roles::agent::video::{ALIVE_EVERY, Change, Screen};
use wr_connect_host::roles::agent::{run, serve};
use wr_connect_host::video::encode::Encoded;
use wr_connect_protocol::messages::{Button, Input, Key};
use wr_connect_update::Outcome;

const SOON: Duration = Duration::from_secs(20);
const A: Key = Key::Board(0x04);
const SHIFT: Key = Key::Board(0xE1);

#[derive(Default)]
struct Pc {
    down: Vec<Press>,
    /// Everything that was ever pressed.
    pressed: Vec<Press>,
    /// Windows holds up whoever presses something.
    input_hangs: bool,
    /// Another desktop is showing than the one that the thread is on.
    moved: bool,
    /// The same, but it cannot be told.
    secretly_moved: bool,
    blocked: u32,
    /// What an earlier agent left pressed.
    stuck: (Vec<Key>, Vec<Button>),
    released: usize,
    screen: Mode,
}

#[derive(Default, Clone, Copy, PartialEq)]
enum Mode {
    #[default]
    Works,
    Hangs,
    Panics,
}

type Shared = Arc<Mutex<Pc>>;

struct FakeInput(Shared);

impl Injector for FakeInput {
    fn inject(&mut self, event: Event) -> Outcome<()> {
        while self.0.lock().unwrap().input_hangs {
            thread::sleep(Duration::from_millis(2));
        }
        let mut pc = self.0.lock().unwrap();
        if let Event::Down(press) = event {
            pc.pressed.push(press);
        }
        if pc.moved || pc.secretly_moved {
            return Err("wrong desktop".into());
        }
        if pc.blocked > 0 {
            pc.blocked -= 1;
            return Err("blocked".into());
        }
        match event {
            Event::Down(press) if !pc.down.contains(&press) => pc.down.push(press),
            Event::Up(press) => {
                pc.down.retain(|down| *down != press);
                pc.released += 1;
            }
            // Stands for a mistake in the program.
            Event::ScrollUp(13) => {
                drop(pc);
                panic!("a pretend mistake");
            }
            _ => {}
        }
        Ok(())
    }
}

struct FakePlace(Shared);

impl Place for FakePlace {
    fn follow(&mut self) -> Outcome<()> {
        self.0.lock().unwrap().moved = false;
        Ok(())
    }

    fn reattach(&mut self) -> Outcome<()> {
        let mut pc = self.0.lock().unwrap();
        (pc.moved, pc.secretly_moved) = (false, false);
        Ok(())
    }

    fn pressed(&self) -> (Vec<Key>, Vec<Button>) {
        self.0.lock().unwrap().stuck.clone()
    }
}

struct FakeScreen(Shared);

impl Screen for FakeScreen {
    fn next(&mut self, wait: Duration) -> Change {
        thread::sleep(wait);
        let mode = self.0.lock().unwrap().screen;
        match mode {
            Mode::Works => {}
            Mode::Hangs => loop {
                thread::park();
            },
            Mode::Panics => panic!("a pretend mistake"),
        }
        Change::default()
    }

    fn size(&self) -> Option<(u32, u32)> {
        None
    }

    fn encode(&mut self, _: bool, _: bool, _: Option<Smaller>) -> Outcome<Encoded> {
        Err("no picture".into())
    }

    fn set_bitrate(&mut self, _: u32) {}

    fn stays_blurred(&self) -> bool {
        false
    }

    fn encoder(&self) -> String {
        String::new()
    }

    fn problem(&self) -> Option<String> {
        None
    }

    fn is_refused(&self) -> bool {
        false
    }

    fn stop(&mut self) {}
}

/// An agent in this process, and main's ends of its pipes.
struct Agent {
    pc: Shared,
    /// `None` once main has closed it.
    to_agent: Option<PipeWriter>,
    heard: Inbox<AgentToMain>,
    running: JoinHandle<Outcome<()>>,
}

impl Agent {
    fn start(pc: Pc) -> Self {
        let pc = Arc::new(Mutex::new(pc));
        let (from_main, to_agent) = io::pipe().unwrap();
        let (to_main, mut from_agent): (_, Receiver<_, AgentToMain>) = pair().unwrap();
        let (screen, input) = (pc.clone(), pc.clone());
        let running = thread::spawn(move || {
            serve(
                Receiver::new(from_main),
                to_main,
                || FakeScreen(screen),
                || (FakeInput(input.clone()), FakePlace(input)),
            )
        });
        let (tell, heard) = mpsc::channel();
        thread::spawn(move || {
            while let Ok(Some(message)) = from_agent.next_message() {
                if tell.send(message).is_err() {
                    return;
                }
            }
        });
        Self {
            pc,
            to_agent: Some(to_agent),
            heard,
            running,
        }
    }

    /// With a client that holds a key and a button.
    fn holding() -> Self {
        let mut agent = Self::start(Pc::default());
        agent.send(MainToAgent::Begin {
            bitrate_kbps: 9_000,
        });
        agent.press();
        agent
    }

    fn send(&mut self, message: MainToAgent) {
        let pipe = self.to_agent.as_ref().unwrap();
        Sender::new(pipe.try_clone().unwrap())
            .send(&message)
            .unwrap();
    }

    fn input(&mut self, input: Input) {
        self.send(MainToAgent::Input(input));
    }

    fn press(&mut self) {
        self.input(Input::Key { key: A, down: true });
        self.input(Input::Button {
            button: Button::Left,
            down: true,
        });
        self.until(|pc| pc.down.len() == 2);
    }

    fn until(&self, ready: impl Fn(&Pc) -> bool) {
        let end = Instant::now() + SOON;
        while !ready(&self.pc.lock().unwrap()) {
            assert!(Instant::now() < end, "waited too long");
            thread::sleep(Duration::from_millis(2));
        }
    }

    /// Waits for the agent to end by itself, and checks that nothing is pressed.
    fn ended(self) -> Outcome<()> {
        let end = Instant::now() + SOON;
        while !self.running.is_finished() {
            assert!(Instant::now() < end, "it did not end");
            thread::sleep(Duration::from_millis(2));
        }
        assert!(self.pc.lock().unwrap().down.is_empty());
        self.running.join().unwrap()
    }
}

#[test]
fn keys_are_released_when_the_client_leaves() {
    let mut agent = Agent::holding();
    agent.send(MainToAgent::End);
    agent.until(|pc| pc.down.is_empty());
    // It is ready for the next one.
    agent.press();
    agent.send(MainToAgent::Stop);
    agent.ended().unwrap();
}

#[test]
fn keys_are_released_when_main_closes_the_pipe() {
    let mut agent = Agent::holding();
    agent.to_agent = None;
    agent.ended().unwrap();
}

#[test]
fn keys_are_released_when_main_no_longer_listens() {
    let mut agent = Agent::holding();
    // Main's reading thread ends at the next message.
    agent.heard = mpsc::channel().1;
    let why = agent.ended().unwrap_err();
    assert!(why.contains("video"), "{why}");
}

#[test]
fn keys_are_released_when_a_message_makes_no_sense() {
    let mut agent = Agent::holding();
    // A length that no message has.
    agent
        .to_agent
        .as_mut()
        .unwrap()
        .write_all(&[0xFF; 4])
        .unwrap();
    agent.ended().unwrap();
}

#[test]
fn keys_are_released_when_the_video_fails() {
    let agent = Agent::holding();
    agent.pc.lock().unwrap().screen = Mode::Panics;
    let why = agent.ended().unwrap_err();
    assert!(why.contains("video"), "{why}");
}

#[test]
fn keys_are_released_when_the_input_fails() {
    let mut agent = Agent::holding();
    agent.input(Input::Scroll { x: 0, y: 13 });
    let why = agent.ended().unwrap_err();
    assert!(why.contains("input"), "{why}");
}

/// Waits a little more than a second, because it is about what the threads do over time.
#[test]
fn a_hung_screen_stops_the_signs_of_life_but_not_the_input() {
    let mut agent = Agent::holding();
    assert!(matches!(
        agent.heard.recv_timeout(SOON),
        Ok(AgentToMain::Alive)
    ));
    agent.pc.lock().unwrap().screen = Mode::Hangs;
    // One look may still have been under way.
    thread::sleep(Duration::from_millis(100));
    while agent.heard.try_recv().is_ok() {}
    let silence = agent
        .heard
        .recv_timeout(ALIVE_EVERY + ALIVE_EVERY / 4)
        .is_err();
    assert!(silence);
    agent.send(MainToAgent::End);
    agent.until(|pc| pc.down.is_empty());
    agent.press();
    agent.send(MainToAgent::Stop);
    agent.ended().unwrap();
}

/// Holds up the input thread at one key, with these messages behind it.
fn hung(behind: impl IntoIterator<Item = MainToAgent>) -> Agent {
    let mut agent = Agent::holding();
    {
        let mut pc = agent.pc.lock().unwrap();
        pc.input_hangs = true;
        pc.pressed.clear();
    }
    agent.input(Input::Key { key: A, down: true });
    // It is on its own when the thread takes it.
    thread::sleep(Duration::from_millis(200));
    for message in behind {
        agent.send(message);
    }
    agent
}

fn stale_input() -> [MainToAgent; 3] {
    [
        MainToAgent::Input(Input::Key {
            key: SHIFT,
            down: true,
        }),
        MainToAgent::Input(Input::Button {
            button: Button::Right,
            down: true,
        }),
        MainToAgent::Input(Input::Heartbeat {
            keys: vec![A, SHIFT],
            buttons: vec![],
        }),
    ]
}

/// Waits a few seconds, because it is about what the threads do over time.
#[test]
fn hung_input_stops_the_signs_of_life_and_is_not_typed_later() {
    let mut agent = hung(stale_input());
    let start = Instant::now();
    let mut last = start;
    // Main replaces the agent after five seconds without a sign.
    while last.elapsed() < ALIVE_EVERY * 2 {
        assert!(start.elapsed() < SOON, "it still looks healthy");
        if let Ok(AgentToMain::Alive) = agent.heard.recv_timeout(ALIVE_EVERY / 10) {
            last = Instant::now();
        }
    }
    agent.pc.lock().unwrap().input_hangs = false;
    agent.until(|pc| pc.down.is_empty());
    while !matches!(agent.heard.recv_timeout(SOON), Ok(AgentToMain::Alive)) {}
    // Only what was under way.
    assert_eq!(agent.pc.lock().unwrap().pressed.len(), 1);
    agent.press();
    agent.send(MainToAgent::Stop);
    agent.ended().unwrap();
}

#[test]
fn input_from_before_the_client_left_is_not_typed_after() {
    let mut agent = hung(stale_input().into_iter().chain([MainToAgent::End]));
    // The messages are on their way to the thread.
    thread::sleep(Duration::from_millis(200));
    agent.pc.lock().unwrap().input_hangs = false;
    agent.until(|pc| pc.down.is_empty());
    assert_eq!(agent.pc.lock().unwrap().pressed.len(), 1);
    agent.press();
    agent.send(MainToAgent::Stop);
    agent.ended().unwrap();
}

/// Longer than the input thread may be silent. Nobody uses the mouse all the time.
#[test]
fn an_agent_with_nothing_to_do_stays_alive() {
    let mut agent = Agent::start(Pc::default());
    let start = Instant::now();
    while start.elapsed() < ALIVE_EVERY * 5 {
        let next = agent.heard.recv_timeout(ALIVE_EVERY * 2);
        assert!(matches!(next, Ok(AgentToMain::Alive)));
    }
    agent.send(MainToAgent::Stop);
    agent.ended().unwrap();
}

#[test]
fn a_new_agent_releases_what_a_killed_one_left_pressed() {
    let mut agent = Agent::start(Pc {
        stuck: (vec![SHIFT], vec![Button::Right]),
        // Even if Windows refuses at first.
        blocked: 6,
        ..Pc::default()
    });
    agent.until(|pc| pc.released == 2);
    agent.send(MainToAgent::Stop);
    agent.ended().unwrap();

    let mut agent = Agent::start(Pc::default());
    agent.press();
    // Nothing was stuck, so nothing was released.
    assert_eq!(agent.pc.lock().unwrap().released, 0);
    agent.send(MainToAgent::Stop);
    agent.ended().unwrap();
}

#[test]
fn input_follows_the_desktop_that_is_showing() {
    let mut agent = Agent::holding();
    for secretly in [false, true] {
        {
            let mut pc = agent.pc.lock().unwrap();
            pc.moved = !secretly;
            pc.secretly_moved = secretly;
        }
        agent.input(Input::ReleaseAll);
        agent.until(|pc| pc.down.is_empty());
        agent.press();
    }
    // None of it was worth telling.
    let told = agent.heard.try_iter();
    assert!(
        !told
            .into_iter()
            .any(|m| matches!(m, AgentToMain::Problem(_)))
    );
    agent.send(MainToAgent::Stop);
    agent.ended().unwrap();
}

#[test]
fn blocked_input_is_told_and_released_later() {
    let mut agent = Agent::holding();
    // Each release is tried twice at once.
    agent.pc.lock().unwrap().blocked = 4;
    agent.send(MainToAgent::End);
    agent.until(|pc| pc.down.is_empty());
    let told = loop {
        match agent.heard.recv_timeout(SOON).unwrap() {
            AgentToMain::Problem(text) => break text,
            _ => continue,
        }
    };
    assert_eq!(told, "blocked");
    agent.send(MainToAgent::Stop);
    agent.ended().unwrap();
}

#[test]
fn it_runs_only_for_the_host() {
    for words in [&[][..], &["a"], &["a", "b"], &["a", "0"]] {
        let words: Vec<String> = words.iter().map(|word| word.to_string()).collect();
        assert!(run(&words).is_err());
    }
}
