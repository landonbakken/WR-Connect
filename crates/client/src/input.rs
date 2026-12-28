//! Turns the window's keyboard and mouse events into input for the host, and keeps track of what
//! is held down so that nothing stays stuck there.
//!
//! Nothing here may be logged: it is what the user types.

use std::time::{Duration, Instant};

use sdl3::event::{Event, WindowEvent};
use sdl3::keyboard::{Mod, Scancode};
use sdl3::mouse::MouseButton;
use wr_connect_protocol::messages::{
    Button, FIRST_KEY, Input, InputQueue, Key, LAST_KEY, MAX_HELD_KEYS, MAX_MOTION, MAX_SCROLL,
};

use crate::immersive::stays_here;
use crate::letterbox::Letterbox;

/// How often the host is told what is held. It releases everything after one second without
/// hearing this, so a few can be late.
pub const HEARTBEAT: Duration = Duration::from_millis(250);

/// The key a scancode stands for, or `None` if the host never gets it. Scancodes go by the key's
/// place on the keyboard, so the host's layout decides the character.
pub fn key_for(scancode: Scancode) -> Option<Key> {
    match scancode {
        Scancode::MediaPlay | Scancode::MediaPause | Scancode::MediaPlayPause => {
            Some(Key::PlayPause)
        }
        Scancode::MediaStop => Some(Key::Stop),
        Scancode::MediaNextTrack => Some(Key::NextTrack),
        Scancode::MediaPreviousTrack => Some(Key::PreviousTrack),
        // They change the volume of this computer, which plays the host's sound. Windows does that
        // itself, before SDL hears of the key.
        Scancode::VolumeUp | Scancode::VolumeDown | Scancode::Mute => None,
        // SDL's other scancodes up to here are the HID keyboard page's numbers.
        _ => u8::try_from(scancode.to_i32())
            .ok()
            .filter(|usage| (FIRST_KEY..=LAST_KEY).contains(usage))
            .map(Key::Board),
    }
}

/// SDL has already swapped left and right if this computer is set to, and the host's Windows
/// swaps them again if the host is set to.
fn button_for(button: MouseButton) -> Option<Button> {
    match button {
        MouseButton::Left => Some(Button::Left),
        MouseButton::Right => Some(Button::Right),
        MouseButton::Middle => Some(Button::Middle),
        MouseButton::X1 => Some(Button::Back),
        MouseButton::X2 => Some(Button::Forward),
        MouseButton::Unknown => None,
    }
}

/// Whole steps out of `saved` plus `more`, at most `most`. The fraction stays in `saved`.
fn steps(saved: &mut f64, more: f64, most: i16) -> i16 {
    if !more.is_finite() {
        return 0;
    }
    *saved += more;
    let whole = saved.trunc();
    *saved -= whole;
    whole.clamp(-f64::from(most), f64::from(most)) as i16
}

/// One connection's keyboard and mouse. Positions are in window points, as SDL gives them, and
/// `map` is `Window::letterbox`.
pub struct Controls {
    // What the host has been told is down, and not yet told is up.
    keys: Vec<Key>,
    buttons: Vec<Button>,
    /// While immersive mode is off: an Alt that is down, and modifiers pressed after it, that the
    /// host has not been told about.
    waiting: Vec<Key>,
    immersive: bool,
    /// Game mouse mode: only how far the mouse goes counts, not where it is.
    game: bool,
    /// Motion not yet sent, to the right and down.
    motion: (f64, f64),
    /// Scrolling not yet sent, sideways and up.
    scroll: (f64, f64),
    focused: bool,
    heartbeat_at: Instant,
}

const ALTS: [Key; 2] = [Key::Board(0xE2), Key::Board(0xE6)];

fn is_modifier(key: Key) -> bool {
    matches!(key, Key::Board(0xE0..=0xE7))
}

impl Controls {
    /// Immersive mode and game mouse mode start off.
    pub fn new(now: Instant) -> Self {
        Self {
            keys: Vec::new(),
            buttons: Vec::new(),
            waiting: Vec::new(),
            immersive: false,
            game: false,
            motion: (0.0, 0.0),
            scroll: (0.0, 0.0),
            focused: true,
            heartbeat_at: now,
        }
    }

    /// Takes what `Window::wait` returned. Events that are not input are ignored.
    pub fn event(&mut self, event: &Event, map: Option<Letterbox>, queue: &mut InputQueue) {
        match *event {
            Event::KeyDown {
                scancode: Some(scancode),
                keymod,
                repeat,
                ..
            } => self.press(scancode, keymod, repeat, queue),
            Event::KeyUp {
                scancode: Some(scancode),
                ..
            } => self.key(scancode, false, false, queue),
            Event::MouseMotion { xrel, yrel, .. } if self.game => {
                self.motion((xrel, yrel), map, queue);
            }
            Event::MouseMotion { x, y, .. } => self.mouse_move((x, y), map, queue),
            Event::MouseButtonDown {
                mouse_btn, x, y, ..
            } => {
                if let Some(button) = button_for(mouse_btn) {
                    self.button(button, true, (x, y), map, queue);
                }
            }
            Event::MouseButtonUp {
                mouse_btn, x, y, ..
            } => {
                if let Some(button) = button_for(mouse_btn) {
                    self.button(button, false, (x, y), map, queue);
                }
            }
            Event::MouseWheel {
                x,
                y,
                mouse_x,
                mouse_y,
                ..
            } => {
                // Already in the direction that this computer is set to scroll ("natural" or not),
                // so the host scrolls the way everything else here does.
                self.scroll((x, y), (mouse_x, mouse_y), map, queue);
            }
            Event::Window {
                win_event: WindowEvent::FocusLost,
                ..
            } => self.focus(false, queue),
            Event::Window {
                win_event: WindowEvent::FocusGained,
                ..
            } => self.focus(true, queue),
            _ => {}
        }
    }

    pub fn immersive(&self) -> bool {
        self.immersive
    }

    /// Everything is released on the host. A key that is still down here does nothing there until
    /// it is pressed again.
    pub fn set_immersive(&mut self, on: bool, queue: &mut InputQueue) {
        self.immersive = on;
        self.release_all(queue);
    }

    /// Everything is released on the host.
    pub fn set_game(&mut self, on: bool, queue: &mut InputQueue) {
        self.game = on;
        self.release_all(queue);
    }

    fn press(&mut self, scancode: Scancode, keymod: Mod, repeat: bool, queue: &mut InputQueue) {
        if !self.immersive && stays_here(scancode, keymod) {
            // The Alt was part of it.
            self.waiting.clear();
        } else {
            self.key(scancode, true, repeat, queue);
        }
    }

    /// Tells the host about the modifiers that were kept waiting.
    fn send_waiting(&mut self, queue: &mut InputQueue) {
        for key in self.waiting.drain(..) {
            self.keys.push(key);
            queue.push(Input::Key { key, down: true });
        }
    }

    /// While immersive mode is off, Alt waits for what comes next. Alone, as before an Alt+Tab
    /// that stays here, it would open a menu on the host.
    pub fn key(&mut self, scancode: Scancode, down: bool, repeat: bool, queue: &mut InputQueue) {
        let Some(key) = key_for(scancode) else {
            return;
        };
        let held = self.keys.contains(&key);
        if down {
            // A repeat of a key that is not held is left over from before the window lost focus.
            // A key past the most a heartbeat names would be released by the next one.
            let count = self.keys.len() + self.waiting.len();
            if !self.focused || (!held && (repeat || count >= MAX_HELD_KEYS)) {
                return;
            }
            let waits = ALTS.contains(&key) || (is_modifier(key) && !self.waiting.is_empty());
            if !held && !self.immersive && waits {
                if !self.waiting.contains(&key) {
                    self.waiting.push(key);
                }
                return;
            }
            self.send_waiting(queue);
            if !held {
                self.keys.push(key);
            }
        } else {
            if self.waiting.contains(&key) {
                self.send_waiting(queue);
            } else if !held {
                return;
            }
            self.keys.retain(|other| *other != key);
        }
        queue.push(Input::Key { key, down });
    }

    /// Whether the mouse acts on the host. In game mode it does wherever it is.
    fn on_picture(&self, at: (f32, f32), map: Option<Letterbox>) -> bool {
        map.is_some_and(|map| self.game || map.to_host(at.0, at.1).is_some())
    }

    fn motion(&mut self, by: (f32, f32), map: Option<Letterbox>, queue: &mut InputQueue) {
        // Nobody should move what they cannot see.
        if !self.focused || map.is_none() {
            return;
        }
        let dx = steps(&mut self.motion.0, by.0.into(), MAX_MOTION);
        let dy = steps(&mut self.motion.1, by.1.into(), MAX_MOTION);
        if (dx, dy) != (0, 0) {
            queue.push(Input::MouseMotion { dx, dy });
        }
    }

    /// Moves over the black bars are only sent during a drag, which stops at the picture's edge.
    /// Nothing is sent in game mode.
    pub fn mouse_move(&mut self, at: (f32, f32), map: Option<Letterbox>, queue: &mut InputQueue) {
        let Some(map) = map else { return };
        if !self.focused || self.game {
            return;
        }
        let place = if self.buttons.is_empty() {
            map.to_host(at.0, at.1)
        } else {
            Some(map.to_host_clamped(at.0, at.1))
        };
        if let Some((x, y)) = place {
            queue.push(Input::MouseMove { x, y });
        }
    }

    /// A press in the black bars is not sent, and so neither is its release.
    pub fn button(
        &mut self,
        button: Button,
        down: bool,
        at: (f32, f32),
        map: Option<Letterbox>,
        queue: &mut InputQueue,
    ) {
        let held = self.buttons.contains(&button);
        if down {
            let on_picture = self.on_picture(at, map);
            if !self.focused || held || !on_picture {
                return;
            }
            self.send_waiting(queue);
            // So the click lands where it was made.
            self.mouse_move(at, map, queue);
            self.buttons.push(button);
        } else {
            if !held {
                return;
            }
            self.mouse_move(at, map, queue);
            self.buttons.retain(|other| *other != button);
        }
        queue.push(Input::Button { button, down });
    }

    /// In notches, positive to the right and up (away from the user). `at` is the mouse.
    pub fn scroll(
        &mut self,
        notches: (f32, f32),
        at: (f32, f32),
        map: Option<Letterbox>,
        queue: &mut InputQueue,
    ) {
        let on_picture = self.on_picture(at, map);
        if !self.focused || (self.buttons.is_empty() && !on_picture) {
            return;
        }
        let x = steps(&mut self.scroll.0, f64::from(notches.0) * 120.0, MAX_SCROLL);
        let y = steps(&mut self.scroll.1, f64::from(notches.1) * 120.0, MAX_SCROLL);
        if (x, y) != (0, 0) {
            self.send_waiting(queue);
            self.mouse_move(at, map, queue);
            queue.push(Input::Scroll { x, y });
        }
    }

    /// Without focus everything is released and nothing is sent but heartbeats.
    pub fn focus(&mut self, focused: bool, queue: &mut InputQueue) {
        self.focused = focused;
        if !focused {
            self.release_all(queue);
        }
    }

    pub fn release_all(&mut self, queue: &mut InputQueue) {
        self.keys.clear();
        self.buttons.clear();
        self.waiting.clear();
        self.motion = (0.0, 0.0);
        self.scroll = (0.0, 0.0);
        queue.push(Input::ReleaseAll);
    }

    /// Queues a heartbeat if one is due.
    pub fn tick(&mut self, now: Instant, queue: &mut InputQueue) {
        if now >= self.heartbeat_at {
            self.heartbeat_at = now + HEARTBEAT;
            queue.push(Input::Heartbeat {
                keys: self.keys.clone(),
                buttons: self.buttons.clone(),
            });
        }
    }

    /// When `tick` next has something to do.
    pub fn next_heartbeat(&self) -> Instant {
        self.heartbeat_at
    }
}
