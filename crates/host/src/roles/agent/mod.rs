//! The session agent: the process that sees the screen and moves the mouse. It runs in the session
//! on the monitor, and main tells it what to do through two pipes.
//!
//! One thread does the video and one the input, so that a slow picture never holds up a key. A
//! third reads main's messages. The video thread tells main that both are well. When any of them ends, everything is released and the process ends:
//! main starts another if it wants one.

pub mod awake;
pub mod input;
pub mod pointer;
pub mod problems;
pub mod quality;
pub mod screen;
pub mod video;

use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::thread;
use std::time::{Duration, Instant};

use wr_connect_update::Outcome;

use crate::input::Injector;
use crate::input::windows::WindowsInput;
use crate::link::messages::{AgentToMain, MainToAgent};
use crate::link::{Receiver, Sender, pipes};
use crate::roles::start::LinkWords;

/// Messages that may wait for a thread. More means that it hangs.
const WAITING: usize = 4096;
/// How long each thread has to finish. Together less than main waits before it kills the agent.
const RELEASE_WITHIN: Duration = Duration::from_secs(1);
const CLOSE_WITHIN: Duration = Duration::from_millis(500);

/// A message and when it came.
pub type Timed = (Instant, MainToAgent);

/// Runs the agent until main says stop or is gone. `words` are those after `agent` on the command
/// line. End the process as soon as this returns, because a thread that hangs may be left.
pub fn run(words: &[String]) -> Outcome<()> {
    let words = LinkWords::parse(words)?;
    if pipes::parent()? != words.main {
        return Err("The agent was not started by the host.".into());
    }
    let (to_main, from_main) = pipes::connect(&words.pipe, words.main)?;
    serve(from_main, to_main, screen::RealScreen::new, || {
        (WindowsInput, input::RealPlace::new())
    })
}

/// Which thread is over.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Reader,
    Video,
    Input,
}

/// Says that a thread is over, even if it panicked.
struct Over(Part, mpsc::Sender<Part>);

impl Drop for Over {
    fn drop(&mut self) {
        let _ = self.1.send(self.0);
    }
}

/// The agent with any pipes, screen and input. `screen` and `input` are called on their threads.
pub fn serve<R, W, S, I, P>(
    mut from_main: Receiver<R, MainToAgent>,
    mut to_main: Sender<W, AgentToMain>,
    screen: impl FnOnce() -> S + Send + 'static,
    input: impl FnOnce() -> (I, P) + Send + 'static,
) -> Outcome<()>
where
    R: Read + Send + 'static,
    W: Write + Send + 'static,
    S: video::Screen,
    I: Injector,
    P: input::Place,
{
    let (over, parts) = mpsc::channel();
    let start = |part, work: Box<dyn FnOnce() + Send>| {
        let over = Over(part, over.clone());
        thread::spawn(move || {
            // Dropped last, when the thread's work and all it held are gone.
            let _over = over;
            work();
        });
    };
    let input_turn = Arc::new(input::LastTurn::new());
    let video_sees = input_turn.clone();
    let (to_video, for_video) = mpsc::sync_channel(WAITING);
    let (to_input, for_input) = mpsc::sync_channel(WAITING);
    let (say, said) = mpsc::channel();
    start(
        Part::Input,
        Box::new(move || {
            let (injector, place) = input();
            input::run(injector, place, &for_input, &say, &input_turn);
        }),
    );
    start(
        Part::Video,
        Box::new(move || {
            // An error means that main is gone, and nobody is left to tell.
            let _ = video::run(screen(), &for_video, &said, &video_sees, &mut to_main);
        }),
    );
    let (video, input) = (to_video.clone(), to_input.clone());
    start(
        Part::Reader,
        Box::new(move || {
            while let Ok(Some(message)) = from_main.next_message() {
                let now = Instant::now();
                let passed = match message {
                    MainToAgent::Stop => break,
                    MainToAgent::Input(_) => input.try_send((now, message)).is_ok(),
                    MainToAgent::End => {
                        input.try_send((now, MainToAgent::End)).is_ok()
                            && video.try_send((now, MainToAgent::End)).is_ok()
                    }
                    _ => video.try_send((now, message)).is_ok(),
                };
                if !passed {
                    break;
                }
            }
        }),
    );

    let first = parts.recv().map_err(|_| "The agent did not start.")?;
    let mut ended = vec![first];
    let mut finish = |part, to: &SyncSender<Timed>, limit: Duration| {
        let end = Instant::now() + limit;
        // A full queue may still empty itself in time.
        while let Err(TrySendError::Full(_)) = to.try_send((Instant::now(), MainToAgent::Stop))
            && Instant::now() < end
        {
            thread::sleep(Duration::from_millis(5));
        }
        while !ended.contains(&part)
            && let Ok(next) = parts.recv_timeout(end.saturating_duration_since(Instant::now()))
        {
            ended.push(next);
        }
    };
    // Keys first: they matter most, and the video may hang.
    finish(Part::Input, &to_input, RELEASE_WITHIN);
    finish(Part::Video, &to_video, CLOSE_WITHIN);
    match first {
        Part::Reader => Ok(()),
        Part::Video => Err("The agent's video ended.".into()),
        Part::Input => Err("The agent's input ended.".into()),
    }
}
