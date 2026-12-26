//! What the input thread does: replays the client's keys and mouse on the desktop that is showing,
//! and never leaves anything pressed.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use windows::Win32::UI::Input::KeyboardAndMouse::*;
use wr_connect_protocol::messages::{Button, Key};
use wr_connect_update::Outcome;

use super::Timed;
use super::screen::use_real_pixels;
use crate::input::{Event, Injector, RETRY_AFTER, Replay};
use crate::link::messages::MainToAgent;
use crate::roles::desktop::ThreadDesktop;

/// How long to keep trying to release what is pressed before giving up at the end.
const LAST_TRIES: Duration = Duration::from_millis(700);
/// How often a new agent tries to reach the desktop before it looks for stuck keys anyway.
const FIRST_TRIES: u32 = 10;

/// The longest wait for a message, so that a thread that waits does not look like one that hangs.
const LONGEST_WAIT: Duration = Duration::from_secs(1);
/// Input that waited longer than this is no longer what the user wants.
const TOO_OLD: Duration = Duration::from_secs(1);

/// When the input thread last got around to its messages, for the video thread to see.
pub struct LastTurn {
    start: Instant,
    /// Milliseconds after `start`.
    at: AtomicU64,
}

impl LastTurn {
    pub fn new() -> Self {
        Self {
            start: Instant::now(),
            at: AtomicU64::new(0),
        }
    }

    fn is_now(&self) {
        let at = self.start.elapsed().as_millis() as u64;
        self.at.store(at, Ordering::Relaxed);
    }

    pub fn age(&self) -> Duration {
        let at = Duration::from_millis(self.at.load(Ordering::Relaxed));
        self.start.elapsed().saturating_sub(at)
    }
}

impl Default for LastTurn {
    fn default() -> Self {
        Self::new()
    }
}

/// Where the input goes. The real one is `RealPlace`.
pub trait Place {
    /// Moves this thread to the desktop that is showing, if it is not there.
    fn follow(&mut self) -> Outcome<()>;

    /// Moves it even if it seems to be there.
    fn reattach(&mut self) -> Outcome<()>;

    /// The modifier keys and mouse buttons that are down now.
    fn pressed(&self) -> (Vec<Key>, Vec<Button>);
}

/// Follows the desktop before each event, and tries once more after an error.
struct Following<I, P> {
    injector: I,
    place: P,
}

impl<I: Injector, P: Place> Injector for Following<I, P> {
    fn inject(&mut self, event: Event) -> Outcome<()> {
        // If it fails, the desktop from before may still do.
        let _ = self.place.follow();
        self.injector.inject(event).or_else(|_| {
            self.place.reattach()?;
            self.injector.inject(event)
        })
    }
}

/// The input thread. Ends after `Stop`, with everything released.
pub fn run(
    injector: impl Injector,
    mut place: impl Place,
    messages: &Receiver<Timed>,
    problems: &Sender<String>,
    turn: &LastTurn,
) {
    for _ in 0..FIRST_TRIES {
        if place.follow().is_ok() {
            break;
        }
        std::thread::sleep(RETRY_AFTER / 2);
    }
    // An agent that was killed could not release anything.
    let (keys, buttons) = place.pressed();
    let mut replay = Replay::new(Following { injector, place }, Instant::now());
    replay.release_later(&keys, &buttons);
    let mut waiting = VecDeque::new();
    loop {
        turn.is_now();
        if waiting.is_empty() {
            let wait = replay.wake_at().map_or(LONGEST_WAIT, |at| {
                at.saturating_duration_since(Instant::now())
                    .min(LONGEST_WAIT)
            });
            match messages.recv_timeout(wait) {
                Ok(message) => waiting.push_back(message),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        // Windows can hold this thread up. What a client did before it left comes too late then.
        waiting.extend(messages.try_iter());
        let is_end = |(_, message): &Timed| matches!(message, MainToAgent::End | MainToAgent::Stop);
        if let Some(end) = waiting.iter().rposition(is_end) {
            waiting.drain(..end);
        }
        let now = Instant::now();
        let done = match waiting.pop_front() {
            None => replay.tick(now),
            Some((_, MainToAgent::Stop)) => break,
            Some((_, MainToAgent::End)) => replay.release_all(now),
            Some((came, MainToAgent::Input(_)))
                if now.saturating_duration_since(came) > TOO_OLD =>
            {
                replay.release_all(now)
            }
            Some((_, MainToAgent::Input(input))) => replay.handle(input, now),
            // For the video thread.
            Some(_) => Ok(()),
        };
        if let Err(why) = done {
            // If nobody listens, the agent is about to end.
            let _ = problems.send(why);
        }
    }
    let end = Instant::now() + LAST_TRIES;
    while replay.release_all(Instant::now()).is_err() && Instant::now() < end {
        std::thread::sleep(RETRY_AFTER);
    }
}

/// This PC's desktops. Make it on the thread that uses it.
pub struct RealPlace(ThreadDesktop);

impl RealPlace {
    pub fn new() -> Self {
        use_real_pixels();
        Self(ThreadDesktop::default())
    }
}

impl Default for RealPlace {
    fn default() -> Self {
        Self::new()
    }
}

impl Place for RealPlace {
    fn follow(&mut self) -> Outcome<()> {
        self.0.follow().map(|_| ())
    }

    fn reattach(&mut self) -> Outcome<()> {
        self.0.reattach()
    }

    fn pressed(&self) -> (Vec<Key>, Vec<Button>) {
        // SAFETY: only reads. The highest bit says whether the key is down.
        let is_down = |key: VIRTUAL_KEY| unsafe { GetAsyncKeyState(key.0.into()) } < 0;
        // In the order of their USB numbers, from 0xE0.
        let keys = [
            VK_LCONTROL,
            VK_LSHIFT,
            VK_LMENU,
            VK_LWIN,
            VK_RCONTROL,
            VK_RSHIFT,
            VK_RMENU,
            VK_RWIN,
        ];
        let keys = (0xE0..).zip(keys).filter(|(_, key)| is_down(*key));
        let buttons = [
            (VK_LBUTTON, Button::Left),
            (VK_RBUTTON, Button::Right),
            (VK_MBUTTON, Button::Middle),
            (VK_XBUTTON1, Button::Back),
            (VK_XBUTTON2, Button::Forward),
        ];
        let buttons = buttons.into_iter().filter(|(key, _)| is_down(*key));
        (
            keys.map(|(usage, _)| Key::Board(usage)).collect(),
            buttons.map(|(_, button)| button).collect(),
        )
    }
}
