//! The agent's threads with pretend input and a pretend screen: nothing stays pressed, whatever
//! ends it. Nothing is pressed on this PC.
#![cfg(windows)]

use std::io::{self, PipeWriter};
use std::sync::mpsc::{self, Receiver as Inbox};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use wr_connect_host::input::{Event, Injector, Press};
use wr_connect_host::link::messages::{AgentToMain, MainToAgent};
use wr_connect_host::link::{Receiver, Sender, pair};
use wr_connect_host::roles::agent::input::Place;
use wr_connect_host::roles::agent::serve;
use wr_connect_host::roles::agent::video::{Change, Screen};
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

struct FakeScreen;

impl Screen for FakeScreen {
    fn next(&mut self, wait: Duration) -> Change {
        thread::sleep(wait);
        Change::default()
    }

    fn size(&self) -> Option<(u32, u32)> {
        None
    }

    fn encode(&mut self, _: bool, _: bool, _: (u32, u32)) -> Outcome<Encoded> {
        Err("no picture".into())
    }

    fn keep_awake(&mut self, _: bool) -> Outcome<()> {
        Ok(())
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
    /// Kept open, as main does.
    _heard: Inbox<AgentToMain>,
    running: JoinHandle<Outcome<()>>,
}

impl Agent {
    fn start(pc: Pc) -> Self {
        let pc = Arc::new(Mutex::new(pc));
        let (from_main, to_agent) = io::pipe().unwrap();
        let (to_main, mut from_agent): (_, Receiver<_, AgentToMain>) = pair().unwrap();
        let input = pc.clone();
        let running = thread::spawn(move || {
            serve(
                Receiver::new(from_main),
                to_main,
                || FakeScreen,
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
            _heard: heard,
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
