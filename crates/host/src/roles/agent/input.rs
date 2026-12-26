//! What the input thread does: replays the client's keys and mouse on the desktop that is showing,
//! and never leaves anything pressed.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use windows::Win32::UI::Input::KeyboardAndMouse::*;
use wr_connect_protocol::messages::{Button, Key};
use wr_connect_update::Outcome;

use super::screen::use_real_pixels;
use crate::input::{Event, Injector, RETRY_AFTER, Replay};
use crate::link::messages::MainToAgent;
use crate::roles::desktop::ThreadDesktop;

/// How long to keep trying to release what is pressed before giving up at the end.
const LAST_TRIES: Duration = Duration::from_millis(700);
/// How often a new agent tries to reach the desktop before it looks for stuck keys anyway.
const FIRST_TRIES: u32 = 10;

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
    messages: &Receiver<MainToAgent>,
    problems: &Sender<String>,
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
    loop {
        let message = match replay.wake_at() {
            Some(at) => messages.recv_timeout(at.saturating_duration_since(Instant::now())),
            None => messages.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        let now = Instant::now();
        let done = match message {
            Ok(MainToAgent::Input(input)) => replay.handle(input, now),
            Ok(MainToAgent::End) => replay.release_all(now),
            Ok(MainToAgent::Stop) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => replay.tick(now),
            // For the video thread.
            Ok(_) => Ok(()),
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
pub struct RealPlace(Option<ThreadDesktop>);

impl RealPlace {
    pub fn new() -> Self {
        use_real_pixels();
        Self(None)
    }
}

impl Default for RealPlace {
    fn default() -> Self {
        Self::new()
    }
}

impl Place for RealPlace {
    fn follow(&mut self) -> Outcome<()> {
        match &mut self.0 {
            Some(desktop) => desktop.follow().map(|_| ()),
            None => {
                self.0 = Some(ThreadDesktop::attach()?);
                Ok(())
            }
        }
    }

    fn reattach(&mut self) -> Outcome<()> {
        match &mut self.0 {
            Some(desktop) => desktop.reattach(),
            None => self.follow(),
        }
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
