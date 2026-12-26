//! Keyboard and mouse events turned into input for the host.

use std::time::{Duration, Instant};

use sdl3::event::{Event, WindowEvent};
use sdl3::keyboard::{Mod, Scancode};
use sdl3::mouse::{MouseButton, MouseWheelDirection};
use wr_connect_client::input::{Controls, HEARTBEAT, key_for};
use wr_connect_client::letterbox::Letterbox;
use wr_connect_protocol::framing::Message;
use wr_connect_protocol::messages::{Button, Input, InputQueue, Key, MAX_HELD_KEYS, MAX_SCROLL};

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

fn moved(at: (f32, f32)) -> Input {
    let (x, y) = map().unwrap().to_host_clamped(at.0, at.1);
    Input::MouseMove { x, y }
}

fn key(key: Key, down: bool) -> Input {
    Input::Key { key, down }
}

fn button(down: bool) -> Input {
    Input::Button {
        button: Button::Left,
        down,
    }
}

#[test]
fn scancodes_are_hid_usages() {
    assert!(key_for(Scancode::A) == Some(Key::Board(0x04)));
    assert!(key_for(Scancode::RGui) == Some(Key::Board(0xE7)));
    assert!(key_for(Scancode::VolumeUp) == Some(Key::Board(0x80)));
    assert!(key_for(Scancode::MediaPlayPause) == Some(Key::PlayPause));
    assert!(key_for(Scancode::MediaPlay) == Some(Key::PlayPause));
    assert!(key_for(Scancode::MediaStop) == Some(Key::Stop));
    assert!(key_for(Scancode::MediaNextTrack) == Some(Key::NextTrack));
    assert!(key_for(Scancode::MediaPreviousTrack) == Some(Key::PreviousTrack));
    assert!(key_for(Scancode::MediaEject).is_none());
    assert!(key_for(Scancode::Unknown).is_none());
}

#[test]
fn keys_repeat_only_while_held() {
    let (mut controls, mut queue) = new();
    let a = Key::Board(4);
    controls.key(Scancode::A, false, false, &mut queue);
    controls.key(Scancode::A, true, true, &mut queue);
    assert!(drain(&mut queue).is_empty());
    for (down, repeat) in [(true, false), (true, true), (false, false)] {
        controls.key(Scancode::A, down, repeat, &mut queue);
    }
    assert!(drain(&mut queue) == [key(a, true), key(a, true), key(a, false)]);
}

#[test]
fn no_more_keys_are_held_than_a_heartbeat_names() {
    let (mut controls, mut queue) = new();
    for usage in 4..80 {
        let scancode = Scancode::from_i32(usage).unwrap();
        controls.key(scancode, true, false, &mut queue);
    }
    assert_eq!(drain(&mut queue).len(), MAX_HELD_KEYS);
    controls.tick(Instant::now(), &mut queue);
    let Some(Input::Heartbeat { keys, .. }) = queue.pop() else {
        panic!("no heartbeat");
    };
    assert_eq!(keys.len(), MAX_HELD_KEYS);
}

#[test]
fn heartbeats_come_on_time_and_carry_what_is_held() {
    let start = Instant::now();
    let mut controls = Controls::new(start);
    let mut queue = InputQueue::default();
    controls.key(Scancode::A, true, false, &mut queue);
    controls.button(Button::Left, true, PICTURE, map(), &mut queue);
    drain(&mut queue);
    let beat = Input::Heartbeat {
        keys: vec![Key::Board(4)],
        buttons: vec![Button::Left],
    };
    controls.tick(start, &mut queue);
    assert!(drain(&mut queue) == [beat.clone()]);
    assert_eq!(controls.next_heartbeat(), start + HEARTBEAT);
    controls.tick(start + HEARTBEAT - Duration::from_millis(1), &mut queue);
    assert!(drain(&mut queue).is_empty());
    controls.tick(start + HEARTBEAT, &mut queue);
    assert!(drain(&mut queue) == [beat]);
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

#[test]
fn the_bars_are_only_crossed_by_a_drag() {
    let (mut controls, mut queue) = new();
    controls.mouse_move(BAR, map(), &mut queue);
    controls.button(Button::Left, true, BAR, map(), &mut queue);
    controls.button(Button::Left, false, PICTURE, map(), &mut queue);
    controls.scroll((0.0, 1.0), BAR, map(), &mut queue);
    controls.mouse_move(PICTURE, None, &mut queue);
    assert!(drain(&mut queue).is_empty());

    controls.button(Button::Left, true, PICTURE, map(), &mut queue);
    assert!(drain(&mut queue) == [moved(PICTURE), button(true)]);
    controls.mouse_move(BAR, map(), &mut queue);
    assert!(drain(&mut queue) == [moved(BAR)]);
    controls.button(Button::Left, false, BAR, map(), &mut queue);
    assert!(drain(&mut queue) == [moved(BAR), button(false)]);
    controls.mouse_move(BAR, map(), &mut queue);
    assert!(drain(&mut queue).is_empty());
}

/// What the scroll messages add up to, one message for each amount.
fn scrolled(amounts: &[(f32, f32)]) -> Vec<(i16, i16)> {
    let (mut controls, mut queue) = new();
    let mut sent = Vec::new();
    for &amount in amounts {
        controls.scroll(amount, PICTURE, map(), &mut queue);
        sent.extend(
            drain(&mut queue)
                .into_iter()
                .filter_map(|input| match input {
                    Input::Scroll { x, y } => Some((x, y)),
                    _ => None,
                }),
        );
    }
    sent
}

#[test]
fn scrolling_keeps_fractions_and_has_a_limit() {
    let small = 1.0 / 256.0;
    assert_eq!(scrolled(&[(0.0, small); 4]), [(0, 1)]);
    assert_eq!(scrolled(&[(-small, small); 3]), [(-1, 1)]);
    assert_eq!(scrolled(&[(1.0, -2.0)]), [(120, -240)]);
    let most = MAX_SCROLL;
    assert_eq!(
        scrolled(&[(1e30, -1e30), (0.0, 1.0)]),
        [(most, -most), (0, 120)]
    );
    assert!(scrolled(&[(f32::NAN, f32::INFINITY)]).is_empty());
}

#[test]
fn sdl_events_are_understood() {
    let (mut controls, mut queue) = new();
    let wheel = |direction| Event::MouseWheel {
        timestamp: 0,
        window_id: 0,
        which: 0,
        x: 1.0,
        y: 1.0,
        direction,
        mouse_x: PICTURE.0,
        mouse_y: PICTURE.1,
        integer_x: 1,
        integer_y: 1,
    };
    let events = [
        Event::KeyDown {
            timestamp: 0,
            window_id: 0,
            keycode: None,
            scancode: Some(Scancode::B),
            keymod: Mod::empty(),
            repeat: false,
            which: 0,
            raw: 0,
        },
        Event::MouseButtonDown {
            timestamp: 0,
            window_id: 0,
            which: 0,
            mouse_btn: MouseButton::X2,
            clicks: 1,
            x: PICTURE.0,
            y: PICTURE.1,
        },
        wheel(MouseWheelDirection::Normal),
        wheel(MouseWheelDirection::Flipped),
        Event::Window {
            timestamp: 0,
            window_id: 0,
            win_event: WindowEvent::FocusLost,
        },
    ];
    for event in &events {
        controls.event(event, map(), &mut queue);
    }
    let forward = Input::Button {
        button: Button::Forward,
        down: true,
    };
    let expected = [
        key(Key::Board(5), true),
        moved(PICTURE),
        forward,
        moved(PICTURE),
        Input::Scroll { x: 120, y: 120 },
        moved(PICTURE),
        Input::Scroll { x: -120, y: -120 },
        Input::ReleaseAll,
    ];
    assert!(drain(&mut queue) == expected);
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
                Input::MouseMove { .. } | Input::Scroll { .. } => {}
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
