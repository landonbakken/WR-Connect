//! Keeps track of what is held down, so that nothing stays stuck.

use std::time::{Duration, Instant};

use wr_connect_protocol::messages::{Button, Input, Key};
use wr_connect_update::Outcome;

use super::keys::{is_ctrl, is_modifier, windows_key};
use super::{Event, Injector, Press};

/// Everything is released when no heartbeat has come for this long.
pub const RELEASE_AFTER: Duration = Duration::from_secs(1);
/// How long to wait before trying a failed release again.
pub const RETRY_AFTER: Duration = Duration::from_millis(100);

/// What the client calls the thing that is held.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Key(Key),
    Button(Button),
}

struct Held {
    source: Source,
    /// What was pressed for it, which is also what has to be released.
    press: Press,
    /// The client let go of it, but releasing it has not worked yet.
    owed: bool,
}

/// Replays input through an injector.
///
/// Keep one for as long as the injector lives, across clients: it remembers releases that Windows
/// blocked. Call `release_all` when a client disconnects or is replaced, and `tick` at `wake_at`.
///
/// Errors are safe to show. Even after one, the rest of the work was done and the state is right:
/// failed releases are tried again, and the next heartbeat presses keys that are still held.
pub struct Replay<I: Injector> {
    injector: I,
    /// Oldest first. Holds each key and button once at most, so it stays small.
    held: Vec<Held>,
    release_at: Instant,
    retry_at: Instant,
}

impl<I: Injector> Replay<I> {
    pub fn new(injector: I, now: Instant) -> Self {
        Self {
            injector,
            held: Vec::new(),
            release_at: now + RELEASE_AFTER,
            retry_at: now,
        }
    }

    /// Takes over what an earlier program left pressed. The next `tick` releases it.
    pub fn release_later(&mut self, keys: &[Key], buttons: &[Button]) {
        let keys = keys.iter().filter_map(|key| {
            let press = windows_key(*key, false)?;
            Some((Source::Key(*key), Press::Key(press)))
        });
        let buttons = buttons
            .iter()
            .map(|button| (Source::Button(*button), Press::Button(*button)));
        self.held
            .extend(keys.chain(buttons).map(|(source, press)| Held {
                source,
                press,
                owed: true,
            }));
    }

    pub fn handle(&mut self, input: Input, now: Instant) -> Outcome<()> {
        let late = self.tick(now);
        let done = match input {
            Input::Key { key, down: true } => self.press(Source::Key(key), now),
            Input::Key { key, down: false } => self.release(now, |held| held == Source::Key(key)),
            Input::Button { button, down: true } => self.press(Source::Button(button), now),
            Input::Button {
                button,
                down: false,
            } => self.release(now, |held| held == Source::Button(button)),
            Input::MouseMove { x, y } => self.injector.inject(Event::MoveTo { x, y }),
            Input::MouseMotion { dx, dy } => self.injector.inject(Event::MoveBy { dx, dy }),
            Input::Scroll { x, y } => {
                let up = self.scroll(Event::ScrollUp(y), y);
                up.and(self.scroll(Event::ScrollRight(x), x))
            }
            Input::ReleaseAll => self.release_all(now),
            Input::Heartbeat { keys, buttons } => self.heartbeat(keys, &buttons, now),
        };
        late.and(done)
    }

    /// Releases everything if the heartbeats stopped, and tries failed releases again.
    pub fn tick(&mut self, now: Instant) -> Outcome<()> {
        if now >= self.release_at && self.held.iter().any(|held| !held.owed) {
            self.release_all(now)
        } else if now >= self.retry_at {
            self.release(now, |_| false)
        } else {
            Ok(())
        }
    }

    /// When `tick` next has something to do. `None` while nothing is held.
    pub fn wake_at(&self) -> Option<Instant> {
        self.held
            .iter()
            .map(|held| {
                if held.owed {
                    self.retry_at
                } else {
                    self.release_at
                }
            })
            .min()
    }

    pub fn release_all(&mut self, now: Instant) -> Outcome<()> {
        self.release(now, |_| true)
    }

    fn heartbeat(&mut self, mut keys: Vec<Key>, buttons: &[Button], now: Instant) -> Outcome<()> {
        self.release_at = now + RELEASE_AFTER;
        let mut result = self.release(now, |held| match held {
            Source::Key(key) => !keys.contains(&key),
            Source::Button(button) => !buttons.contains(&button),
        });
        // Modifiers go first, so that Ctrl+C does not come back as a plain C. Buttons are not
        // pressed again, because that would be a new click.
        keys.sort_by_key(|key| !is_modifier(*key));
        for source in keys.into_iter().map(Source::Key) {
            if !self.is_held(source) {
                result = result.and(self.press(source, now));
            }
        }
        result
    }

    fn is_held(&self, source: Source) -> bool {
        self.held
            .iter()
            .any(|held| held.source == source && !held.owed)
    }

    fn press(&mut self, source: Source, now: Instant) -> Outcome<()> {
        // After a dropout, a press can come just before the first heartbeat. It gets the usual
        // time, instead of being released at once.
        if now >= self.release_at {
            self.release_at = now + RELEASE_AFTER;
        }
        // An earlier press of the same thing has to end before a new one starts.
        if self.held.iter().any(|h| h.source == source && h.owed) {
            self.release(now, |_| false)?;
        }
        if let Some(held) = self.held.iter().find(|held| held.source == source) {
            return match held.press {
                // The client repeats a key that stays down. Windows does not do it for injected
                // keys.
                Press::Key(_) => self.injector.inject(Event::Down(held.press)),
                Press::Button(_) => Ok(()),
            };
        }
        let press = match source {
            Source::Button(button) => Press::Button(button),
            Source::Key(key) => match windows_key(key, self.ctrl_is_held()) {
                Some(key) => Press::Key(key),
                None => return Ok(()),
            },
        };
        self.injector.inject(Event::Down(press))?;
        self.held.push(Held {
            source,
            press,
            owed: false,
        });
        Ok(())
    }

    fn ctrl_is_held(&self) -> bool {
        self.held
            .iter()
            .any(|held| matches!(held.source, Source::Key(key) if is_ctrl(key)))
    }

    /// Releases what `which` picks and what is owed, newest first. What fails stays owed.
    fn release(&mut self, now: Instant, which: impl Fn(Source) -> bool) -> Outcome<()> {
        let mut result = Ok(());
        for place in (0..self.held.len()).rev() {
            let held = &mut self.held[place];
            held.owed |= which(held.source);
            if !held.owed {
                continue;
            }
            match self.injector.inject(Event::Up(held.press)) {
                Ok(()) => {
                    self.held.remove(place);
                }
                Err(why) => {
                    self.retry_at = now + RETRY_AFTER;
                    result = Err(why);
                }
            }
        }
        result
    }

    fn scroll(&mut self, event: Event, amount: i16) -> Outcome<()> {
        if amount == 0 {
            return Ok(());
        }
        self.injector.inject(event)
    }
}

/// The last chance to release anything, for example when the thread panics.
impl<I: Injector> Drop for Replay<I> {
    fn drop(&mut self) {
        // Nobody is left to tell about an error.
        let _ = self.release_all(Instant::now());
    }
}
