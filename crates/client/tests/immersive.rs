//! Which keys go to the host with immersive mode on and off, without a window.

use std::time::Instant;

use sdl3::event::Event;
use sdl3::keyboard::{Mod, Scancode};
use wr_connect_client::input::{Controls, key_for};
use wr_connect_protocol::messages::{Input, InputQueue, Key};

fn key_event(scancode: Scancode, keymod: Mod, down: bool, repeat: bool) -> Event {
    let (timestamp, window_id, keycode, scancode) = (0, 0, None, Some(scancode));
    let (which, raw) = (0, 0);
    match down {
        true => Event::KeyDown {
            timestamp,
            window_id,
            keycode,
            scancode,
            keymod,
            repeat,
            which,
            raw,
        },
        false => Event::KeyUp {
            timestamp,
            window_id,
            keycode,
            scancode,
            keymod,
            repeat,
            which,
            raw,
        },
    }
}

fn modifier(scancode: Scancode) -> Mod {
    match scancode {
        Scancode::LCtrl => Mod::LCTRLMOD,
        Scancode::RCtrl => Mod::RCTRLMOD,
        Scancode::LShift => Mod::LSHIFTMOD,
        Scancode::RShift => Mod::RSHIFTMOD,
        Scancode::LAlt => Mod::LALTMOD,
        Scancode::RAlt => Mod::RALTMOD,
        Scancode::LGui => Mod::LGUIMOD,
        Scancode::RGui => Mod::RGUIMOD,
        _ => Mod::NOMOD,
    }
}

/// A keyboard that reports modifiers as SDL does.
struct Keyboard {
    controls: Controls,
    queue: InputQueue,
    held: Mod,
}

impl Keyboard {
    fn new(immersive: bool) -> Self {
        let mut controls = Controls::new(Instant::now());
        let mut queue = InputQueue::default();
        controls.set_immersive(immersive, &mut queue);
        assert!(queue.pop() == Some(Input::ReleaseAll));
        Self {
            controls,
            queue,
            held: Mod::NOMOD,
        }
    }

    fn event(&mut self, scancode: Scancode, down: bool) {
        self.held.set(modifier(scancode), down);
        let event = key_event(scancode, self.held, down, false);
        self.controls.event(&event, None, &mut self.queue);
    }

    /// Presses the keys in order and lets go of them in the opposite order.
    fn shortcut(&mut self, keys: &[Scancode]) -> Vec<Input> {
        for &key in keys {
            self.event(key, true);
        }
        for &key in keys.iter().rev() {
            self.event(key, false);
        }
        self.sent()
    }

    fn sent(&mut self) -> Vec<Input> {
        std::iter::from_fn(|| self.queue.pop()).collect()
    }
}

fn input(scancode: Scancode, down: bool) -> Input {
    let key = key_for(scancode).unwrap();
    Input::Key { key, down }
}

/// What the host gets when it gets all of it.
fn whole(keys: &[Scancode]) -> Vec<Input> {
    let down = keys.iter().map(|key| input(*key, true));
    let up = keys.iter().rev().map(|key| input(*key, false));
    down.chain(up).collect()
}

/// Every shortcut that the mode is about.
const SHORTCUTS: [&[Scancode]; 23] = [
    &[Scancode::LAlt, Scancode::Tab],
    &[Scancode::LAlt, Scancode::LShift, Scancode::Tab],
    &[Scancode::LAlt, Scancode::Escape],
    &[Scancode::RAlt, Scancode::F4],
    &[Scancode::LGui],
    &[Scancode::RGui],
    &[Scancode::LGui, Scancode::Tab],
    &[Scancode::LGui, Scancode::D],
    &[Scancode::LGui, Scancode::E],
    &[Scancode::LGui, Scancode::R],
    &[Scancode::LGui, Scancode::V],
    &[Scancode::LGui, Scancode::Left],
    &[Scancode::LGui, Scancode::Up],
    &[Scancode::LGui, Scancode::LShift, Scancode::S],
    &[Scancode::LCtrl, Scancode::Escape],
    &[Scancode::LCtrl, Scancode::LShift, Scancode::Escape],
    &[Scancode::PrintScreen],
    &[Scancode::LAlt, Scancode::PrintScreen],
    &[Scancode::MediaPlayPause],
    &[Scancode::MediaStop],
    &[Scancode::MediaNextTrack],
    &[Scancode::MediaPreviousTrack],
    &[Scancode::MediaPlay],
];

#[test]
fn shortcuts_go_to_the_host_only_while_the_mode_is_on() {
    for keys in SHORTCUTS {
        let name = format!("{keys:?}");
        assert!(Keyboard::new(true).shortcut(keys) == whole(keys), "{name}");
        // Ctrl alone does nothing there, and has to be sent at once for games.
        let sent = Keyboard::new(false).shortcut(keys);
        let before: Vec<_> = keys[..keys.len() - 1]
            .iter()
            .filter(|_| keys[0] == Scancode::LCtrl)
            .copied()
            .collect();
        assert!(sent == whole(&before), "{name}");
    }
}

#[test]
fn keys_still_down_after_a_change_do_not_come_back() {
    for on in [true, false] {
        let mut keyboard = Keyboard::new(!on);
        keyboard.event(Scancode::LCtrl, true);
        keyboard.event(Scancode::LShift, true);
        keyboard.event(Scancode::W, true);
        keyboard.sent();
        keyboard.controls.set_immersive(on, &mut keyboard.queue);
        assert!(keyboard.sent() == [Input::ReleaseAll]);

        // The I and the others repeat and are let go.
        let keys = [Scancode::I, Scancode::W, Scancode::LCtrl, Scancode::LShift];
        for key in keys {
            let repeat = key_event(key, keyboard.held, true, true);
            keyboard.controls.event(&repeat, None, &mut keyboard.queue);
        }
        let next = keyboard.controls.next_heartbeat();
        keyboard.controls.tick(next, &mut keyboard.queue);
        for key in keys {
            keyboard.event(key, false);
        }
        let (keys, buttons) = (Vec::<Key>::new(), Vec::new());
        assert!(keyboard.sent() == [Input::Heartbeat { keys, buttons }]);
        assert!(keyboard.shortcut(&[Scancode::W]) == whole(&[Scancode::W]));
    }
}
