//! Keyboard and mouse events turned into input for the host.

use std::time::Instant;

use sdl3::keyboard::Scancode;
use wr_connect_client::input::{Controls, HEARTBEAT};
use wr_connect_client::letterbox::Letterbox;
use wr_connect_protocol::framing::Message;
use wr_connect_protocol::messages::{Button, Input, InputQueue, Key};

/// A window with black bars of 320 pixels at the sides.
fn map() -> Option<Letterbox> {
    Letterbox::new((2560, 1080), (2560, 1080), (1920, 1080))
}

const PICTURE: (f32, f32) = (1000.0, 500.0);
const BAR: (f32, f32) = (10.0, 500.0);

fn new() -> (Controls, InputQueue) {
    (Controls::new(Instant::now()), InputQueue::default())
}

fn drain(queue: &mut InputQueue) -> Vec<Input> {
    std::iter::from_fn(|| queue.pop())
        .inspect(|input| assert!(input.check().is_ok()))
        .collect()
}

#[test]
fn losing_focus_releases_and_leaves_nothing_stale() {
    let (mut controls, mut queue) = new();
    controls.key(Scancode::LAlt, true, false, &mut queue);
    controls.button(Button::Left, true, PICTURE, map(), &mut queue);
    drain(&mut queue);
    controls.focus(false, &mut queue);
    assert!(drain(&mut queue) == [Input::ReleaseAll]);
    controls.key(Scancode::A, true, false, &mut queue);
    controls.mouse_move(PICTURE, map(), &mut queue);
    controls.button(Button::Right, true, PICTURE, map(), &mut queue);
    controls.scroll((0.0, 1.0), PICTURE, map(), &mut queue);
    assert!(drain(&mut queue).is_empty());
    controls.focus(true, &mut queue);
    controls.key(Scancode::LAlt, true, true, &mut queue);
    controls.key(Scancode::LAlt, false, false, &mut queue);
    controls.button(Button::Left, false, PICTURE, map(), &mut queue);
    assert!(drain(&mut queue).is_empty());
    controls.tick(Instant::now(), &mut queue);
    let empty = Input::Heartbeat {
        keys: Vec::new(),
        buttons: Vec::new(),
    };
    assert!(drain(&mut queue) == [empty]);
}

/// What the host holds, by its rules for each message.
#[derive(Default)]
struct Host {
    keys: Vec<Key>,
    buttons: Vec<Button>,
}

impl Host {
    fn take(&mut self, queue: &mut InputQueue) {
        for input in drain(queue) {
            match input {
                Input::Key { key, down } => {
                    self.keys.retain(|held| *held != key);
                    self.keys.extend(down.then_some(key));
                }
                Input::Button { button, down } => {
                    self.buttons.retain(|held| *held != button);
                    self.buttons.extend(down.then_some(button));
                }
                Input::ReleaseAll => *self = Self::default(),
                // It presses missing keys again, but not buttons.
                Input::Heartbeat { keys, buttons } => {
                    self.buttons.retain(|held| buttons.contains(held));
                    self.keys = keys;
                }
                Input::MouseMove { .. } | Input::MouseMotion { .. } | Input::Scroll { .. } => {}
            }
        }
    }
}

#[test]
fn random_events_never_leave_the_host_holding_anything() {
    const BUTTONS: [Button; 5] = [
        Button::Left,
        Button::Right,
        Button::Middle,
        Button::Back,
        Button::Forward,
    ];
    let scancode = |n: u64| Scancode::from_i32(4 + n as i32).unwrap();
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut random = move |below: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % below
    };
    for run in 0..500 {
        let start = Instant::now();
        let mut controls = Controls::new(start);
        let mut queue = InputQueue::default();
        let mut host = Host::default();
        // Some runs never empty the queue, so it overflows.
        let slow = run % 5 == 0;
        for step in 0..600 {
            let at = [PICTURE, BAR, (-50.0, 9000.0)][random(3) as usize];
            match random(12) {
                0..=3 => controls.key(scancode(random(48)), true, random(4) == 0, &mut queue),
                4 => controls.key(scancode(random(48)), false, false, &mut queue),
                5 | 6 => {
                    let button = BUTTONS[random(5) as usize];
                    controls.button(button, random(2) == 0, at, map(), &mut queue);
                }
                7 => controls.mouse_move(at, map(), &mut queue),
                8 => controls.scroll((0.3, -0.7), at, map(), &mut queue),
                9 if random(8) == 0 => controls.focus(random(2) == 0, &mut queue),
                _ => controls.tick(start + step * HEARTBEAT, &mut queue),
            }
            if !slow {
                host.take(&mut queue);
            }
        }
        // Either the window loses focus, or the user lets go of everything.
        if run % 2 == 0 {
            controls.focus(false, &mut queue);
        } else {
            for n in 0..48 {
                controls.key(scancode(n), false, false, &mut queue);
            }
            for button in BUTTONS {
                controls.button(button, false, BAR, map(), &mut queue);
            }
        }
        host.take(&mut queue);
        assert!(host.keys.is_empty() && host.buttons.is_empty(), "run {run}");
    }
}
