//! Which keys are pressed and released, with a pretend PC and a pretend clock.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use wr_connect_host::input::keys::{WindowsKey, windows_key};
use wr_connect_host::input::{Event, Injector, Press, RELEASE_AFTER, RETRY_AFTER, Replay};
use wr_connect_protocol::messages::{Button, Input, Key};
use wr_connect_update::Outcome;

const A: Key = Key::Board(0x04);
const C: Key = Key::Board(0x06);
const PAUSE: Key = Key::Board(0x48);
const CTRL: Key = Key::Board(0xE0);
const RIGHT_CTRL: Key = Key::Board(0xE4);
const NO_KEY: Key = Key::Board(0x74);
const BUTTONS: [Button; 5] = [
    Button::Left,
    Button::Right,
    Button::Middle,
    Button::Back,
    Button::Forward,
];
const MS: Duration = Duration::from_millis(1);

/// The usages with a code in "Scan 1 Make" of Microsoft's table, and that code. Changed from it:
/// Pause (0x48) is tested on its own, power (0x66) is left out, the volume keys are from the
/// consumer page, and Hangul and Hanja have the codes Windows uses inside.
#[rustfmt::skip]
const TABLE: [(u8, u16); 125] = [
    (0x04, 0x1E), (0x05, 0x30), (0x06, 0x2E), (0x07, 0x20), (0x08, 0x12), (0x09, 0x21),
    (0x0A, 0x22), (0x0B, 0x23), (0x0C, 0x17), (0x0D, 0x24), (0x0E, 0x25), (0x0F, 0x26),
    (0x10, 0x32), (0x11, 0x31), (0x12, 0x18), (0x13, 0x19), (0x14, 0x10), (0x15, 0x13),
    (0x16, 0x1F), (0x17, 0x14), (0x18, 0x16), (0x19, 0x2F), (0x1A, 0x11), (0x1B, 0x2D),
    (0x1C, 0x15), (0x1D, 0x2C), (0x1E, 0x02), (0x1F, 0x03), (0x20, 0x04), (0x21, 0x05),
    (0x22, 0x06), (0x23, 0x07), (0x24, 0x08), (0x25, 0x09), (0x26, 0x0A), (0x27, 0x0B),
    (0x28, 0x1C), (0x29, 0x01), (0x2A, 0x0E), (0x2B, 0x0F), (0x2C, 0x39), (0x2D, 0x0C),
    (0x2E, 0x0D), (0x2F, 0x1A), (0x30, 0x1B), (0x31, 0x2B), (0x32, 0x2B), (0x33, 0x27),
    (0x34, 0x28), (0x35, 0x29), (0x36, 0x33), (0x37, 0x34), (0x38, 0x35), (0x39, 0x3A),
    (0x3A, 0x3B), (0x3B, 0x3C), (0x3C, 0x3D), (0x3D, 0x3E), (0x3E, 0x3F), (0x3F, 0x40),
    (0x40, 0x41), (0x41, 0x42), (0x42, 0x43), (0x43, 0x44), (0x44, 0x57), (0x45, 0x58),
    (0x46, 0xE037), (0x47, 0x46), (0x49, 0xE052), (0x4A, 0xE047), (0x4B, 0xE049),
    (0x4C, 0xE053), (0x4D, 0xE04F), (0x4E, 0xE051), (0x4F, 0xE04D), (0x50, 0xE04B),
    (0x51, 0xE050), (0x52, 0xE048), (0x53, 0x45), (0x54, 0xE035), (0x55, 0x37), (0x56, 0x4A),
    (0x57, 0x4E), (0x58, 0xE01C), (0x59, 0x4F), (0x5A, 0x50), (0x5B, 0x51), (0x5C, 0x4B),
    (0x5D, 0x4C), (0x5E, 0x4D), (0x5F, 0x47), (0x60, 0x48), (0x61, 0x49), (0x62, 0x52),
    (0x63, 0x53), (0x64, 0x56), (0x65, 0xE05D), (0x67, 0x59), (0x68, 0x64), (0x69, 0x65),
    (0x6A, 0x66), (0x6B, 0x67), (0x6C, 0x68), (0x6D, 0x69), (0x6E, 0x6A), (0x6F, 0x6B),
    (0x70, 0x6C), (0x71, 0x6D), (0x72, 0x6E), (0x73, 0x76), (0x7F, 0xE020), (0x80, 0xE030),
    (0x81, 0xE02E), (0x85, 0x7E), (0x87, 0x73), (0x88, 0x70), (0x89, 0x7D), (0x8A, 0x79),
    (0x8B, 0x7B), (0x8C, 0x5C), (0x90, 0xE0F2), (0x91, 0xE0F1), (0x92, 0x78), (0x93, 0x77),
    (0x94, 0x76),
];
const MODIFIERS: [(u8, u16); 8] = [
    (0xE0, 0x1D),
    (0xE1, 0x2A),
    (0xE2, 0x38),
    (0xE3, 0xE05B),
    (0xE4, 0xE01D),
    (0xE5, 0x36),
    (0xE6, 0xE038),
    (0xE7, 0xE05C),
];

fn scancode(value: u16) -> WindowsKey {
    WindowsKey::Scancode {
        code: value as u8,
        extended: value >> 8 == 0xE0,
    }
}

/// A PC that remembers what is down.
#[derive(Default)]
struct Pc {
    events: Vec<Event>,
    down: Vec<Press>,
    blocked: bool,
    tries: usize,
}

struct Fake(Rc<RefCell<Pc>>);

impl Injector for Fake {
    fn inject(&mut self, event: Event) -> Outcome<()> {
        let mut pc = self.0.borrow_mut();
        pc.tries += 1;
        if pc.blocked {
            return Err("blocked".into());
        }
        match event {
            Event::Down(press) => {
                if pc.down.contains(&press) {
                    assert!(matches!(press, Press::Key(_)), "a button was pressed twice");
                } else {
                    pc.down.push(press);
                }
            }
            // Two usages can share a scancode, so a key can be up already.
            Event::Up(press) => pc.down.retain(|down| *down != press),
            _ => {}
        }
        pc.events.push(event);
        Ok(())
    }
}

struct Test {
    pc: Rc<RefCell<Pc>>,
    replay: Replay<Fake>,
    now: Instant,
}

impl Test {
    fn new() -> Self {
        let pc = Rc::new(RefCell::new(Pc::default()));
        let now = Instant::now();
        Self {
            replay: Replay::new(Fake(pc.clone()), now),
            pc,
            now,
        }
    }

    fn send(&mut self, input: Input) -> Outcome<()> {
        self.replay.handle(input, self.now)
    }

    fn key(&mut self, key: Key, down: bool) {
        let _ = self.send(Input::Key { key, down });
    }

    fn button(&mut self, button: Button, down: bool) {
        let _ = self.send(Input::Button { button, down });
    }

    fn heartbeat(&mut self, keys: &[Key], buttons: &[Button]) {
        let _ = self.send(Input::Heartbeat {
            keys: keys.to_vec(),
            buttons: buttons.to_vec(),
        });
    }

    fn wait(&mut self, time: Duration) {
        self.now += time;
        let _ = self.replay.tick(self.now);
    }

    fn block(&mut self, blocked: bool) {
        self.pc.borrow_mut().blocked = blocked;
    }

    /// What happened since the last call.
    fn events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.pc.borrow_mut().events)
    }

    fn down(&self) -> usize {
        self.pc.borrow().down.len()
    }

    #[track_caller]
    fn expect(&mut self, events: &[Event]) {
        assert!(self.events() == events, "other events than expected");
    }
}

fn press(key: Key) -> Press {
    Press::Key(windows_key(key, false).unwrap())
}

fn down(key: Key) -> Event {
    Event::Down(press(key))
}

fn up(key: Key) -> Event {
    Event::Up(press(key))
}

const LEFT_DOWN: Event = Event::Down(Press::Button(Button::Left));
const LEFT_UP: Event = Event::Up(Press::Button(Button::Left));

#[test]
fn every_usage_has_microsofts_scancode_or_none() {
    for usage in 0..=u8::MAX {
        let expected = TABLE
            .iter()
            .chain(&MODIFIERS)
            .find(|(known, _)| *known == usage)
            .map(|(_, code)| scancode(*code));
        if usage == 0x48 {
            continue;
        }
        for ctrl in [false, true] {
            let found = windows_key(Key::Board(usage), ctrl);
            assert!(found == expected, "usage {usage:#x}");
        }
    }
    for (key, code) in [
        (Key::PlayPause, 0xE022),
        (Key::Stop, 0xE024),
        (Key::NextTrack, 0xE019),
        (Key::PreviousTrack, 0xE010),
    ] {
        assert!(windows_key(key, false) == Some(scancode(code)));
    }
}

#[test]
fn pause_is_break_while_ctrl_is_held() {
    let pause = Press::Key(WindowsKey::Pause);
    let break_key = Press::Key(scancode(0xE046));
    let mut test = Test::new();
    test.key(PAUSE, true);
    test.key(PAUSE, false);
    test.expect(&[Event::Down(pause), Event::Up(pause)]);

    // Ctrl goes up first, but what was pressed is still what is released.
    for ctrl in [CTRL, RIGHT_CTRL] {
        test.key(ctrl, true);
        test.key(PAUSE, true);
        test.key(ctrl, false);
        test.key(PAUSE, true);
        test.key(PAUSE, false);
        test.expect(&[
            down(ctrl),
            Event::Down(break_key),
            up(ctrl),
            Event::Down(break_key),
            Event::Up(break_key),
        ]);
    }
}

#[test]
fn a_key_windows_does_not_have_is_ignored() {
    let mut test = Test::new();
    test.key(NO_KEY, true);
    test.heartbeat(&[NO_KEY], &[]);
    test.key(NO_KEY, false);
    test.expect(&[]);
    assert!(test.replay.wake_at().is_none());
}

#[test]
fn repeats_are_passed_on_for_keys_only() {
    let mut test = Test::new();
    test.key(A, true);
    test.key(A, true);
    test.button(Button::Left, true);
    test.button(Button::Left, true);
    test.expect(&[down(A), down(A), LEFT_DOWN]);
    test.key(A, false);
    test.button(Button::Left, false);
    test.expect(&[up(A), LEFT_UP]);
}

#[test]
fn unmatched_releases_do_nothing() {
    let mut test = Test::new();
    test.key(A, false);
    test.button(Button::Left, false);
    test.key(A, true);
    test.key(A, false);
    test.key(A, false);
    test.send(Input::ReleaseAll).unwrap();
    test.expect(&[down(A), up(A)]);
}

#[test]
fn moves_and_scrolls_are_passed_on() {
    let mut test = Test::new();
    test.send(Input::MouseMove { x: 0, y: 65535 }).unwrap();
    test.send(Input::Scroll { x: 0, y: -7 }).unwrap();
    test.send(Input::Scroll { x: 120, y: 1 }).unwrap();
    test.send(Input::Scroll { x: 0, y: 0 }).unwrap();
    test.expect(&[
        Event::MoveTo { x: 0, y: 65535 },
        Event::ScrollUp(-7),
        Event::ScrollUp(1),
        Event::ScrollRight(120),
    ]);
}

#[test]
fn everything_is_released_a_second_after_the_last_heartbeat() {
    let mut test = Test::new();
    test.key(CTRL, true);
    test.key(C, true);
    test.button(Button::Left, true);
    test.wait(MS * 500);
    test.heartbeat(&[CTRL, C], &[Button::Left]);
    test.events();
    assert!(test.replay.wake_at() == Some(test.now + RELEASE_AFTER));

    // Other input is not a heartbeat.
    test.wait(RELEASE_AFTER - MS);
    test.key(C, true);
    test.expect(&[down(C)]);
    test.wait(MS);
    test.expect(&[LEFT_UP, up(C), up(CTRL)]);
    assert!(test.replay.wake_at().is_none());
}

#[test]
fn a_dropout_presses_keys_again_but_not_buttons() {
    let mut test = Test::new();
    test.key(C, true);
    test.key(CTRL, true);
    test.button(Button::Left, true);
    test.wait(RELEASE_AFTER);
    test.events();

    // Modifiers are first, whatever the order in the heartbeat.
    test.heartbeat(&[C, CTRL, C], &[Button::Left]);
    test.expect(&[down(CTRL), down(C)]);
    test.heartbeat(&[C, CTRL], &[Button::Left]);
    test.button(Button::Left, false);
    test.expect(&[]);
    test.button(Button::Left, true);
    test.expect(&[LEFT_DOWN]);
}

#[test]
fn a_press_just_after_a_dropout_is_not_cut_short() {
    let mut test = Test::new();
    test.wait(RELEASE_AFTER * 5);
    test.button(Button::Left, true);
    test.wait(RELEASE_AFTER - MS);
    test.expect(&[LEFT_DOWN]);
    // It still ends without a heartbeat, however often something else is pressed.
    test.key(A, true);
    test.wait(MS);
    test.expect(&[down(A), up(A), LEFT_UP]);
}

#[test]
fn a_heartbeat_releases_what_is_not_held_any_more() {
    let mut test = Test::new();
    test.key(A, true);
    test.key(C, true);
    test.button(Button::Left, true);
    test.events();
    test.heartbeat(&[C], &[]);
    test.expect(&[LEFT_UP, up(A)]);
}

#[test]
fn release_all_disconnect_and_drop_leave_nothing_held() {
    for end in 0..3 {
        let mut test = Test::new();
        test.key(A, true);
        test.button(Button::Forward, true);
        assert_eq!(test.down(), 2);
        match end {
            0 => test.send(Input::ReleaseAll).unwrap(),
            1 => test.replay.release_all(test.now).unwrap(),
            _ => drop(test.replay),
        }
        assert_eq!(test.pc.borrow().down.len(), 0);
    }
}

#[test]
fn a_blocked_release_is_tried_until_it_works() {
    let mut test = Test::new();
    test.key(A, true);
    test.button(Button::Left, true);
    test.events();
    test.block(true);
    let release = Input::Key {
        key: A,
        down: false,
    };
    assert!(test.send(release).is_err());
    assert!(test.replay.release_all(test.now).is_err());
    assert_eq!(test.down(), 2);
    assert!(test.replay.wake_at() == Some(test.now + RETRY_AFTER));

    // It does not try all the time.
    let tries = test.pc.borrow().tries;
    test.wait(RETRY_AFTER - MS);
    assert_eq!(test.pc.borrow().tries, tries);
    test.wait(MS);
    assert_eq!(test.pc.borrow().tries, tries + 2);

    test.block(false);
    test.wait(RETRY_AFTER);
    test.expect(&[LEFT_UP, up(A)]);
    assert!(test.replay.wake_at().is_none());
}

#[test]
fn a_new_press_waits_for_the_blocked_release_before_it() {
    let mut test = Test::new();
    test.button(Button::Left, true);
    test.block(true);
    test.button(Button::Left, false);
    test.button(Button::Left, true);
    test.block(false);
    test.events();
    test.button(Button::Left, true);
    test.expect(&[LEFT_UP, LEFT_DOWN]);
    test.button(Button::Left, false);
    assert_eq!(test.down(), 0);
}

#[test]
fn a_blocked_press_is_made_up_by_the_next_heartbeat_for_keys_only() {
    let mut test = Test::new();
    test.block(true);
    test.key(A, true);
    test.button(Button::Left, true);
    assert!(test.replay.wake_at().is_none());
    test.block(false);
    test.heartbeat(&[A], &[Button::Left]);
    test.expect(&[down(A)]);
    test.button(Button::Left, false);
    test.key(A, false);
    test.expect(&[up(A)]);
}

/// A small fixed-seed generator, so a failure can be repeated.
struct Random(u64);

impl Random {
    fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % end as u64) as usize
    }
}

/// Adds or removes `item`, and says whether it is held now.
fn toggle<T: PartialEq>(held: &mut Vec<T>, item: T) -> bool {
    if let Some(place) = held.iter().position(|other| *other == item) {
        held.remove(place);
        false
    } else {
        held.push(item);
        true
    }
}

#[test]
fn random_input_with_dropouts_never_leaves_anything_held() {
    // Few keys, so that they collide.
    let keys = [A, C, PAUSE, CTRL, RIGHT_CTRL, NO_KEY, Key::PlayPause];
    for seed in 1..=300 {
        let mut random = Random(seed * 0x9E37_79B9);
        let mut test = Test::new();
        // What the person really holds. Messages about it can be lost.
        let mut held_keys = Vec::new();
        let mut held_buttons = Vec::new();
        let mut last_heartbeat = test.now;
        // A press after a dropout gets a second too, so the limit is measured from the last one.
        let mut last_press = test.now;
        let (mut lost, mut blocked) = (false, false);
        for step in 0..400 {
            match random.below(12) {
                0..4 => {
                    let key = keys[random.below(keys.len())];
                    let down = toggle(&mut held_keys, key);
                    if !lost {
                        test.key(key, down);
                        last_press = test.now;
                    }
                }
                4..6 => {
                    let button = BUTTONS[random.below(5)];
                    let down = toggle(&mut held_buttons, button);
                    if !lost {
                        test.button(button, down);
                        last_press = test.now;
                    }
                }
                6..8 if !lost => {
                    test.heartbeat(&held_keys, &held_buttons);
                    last_heartbeat = test.now;
                    if !blocked {
                        let pc = test.pc.borrow();
                        let keys = pc.down.iter().filter(|d| matches!(d, Press::Key(_)));
                        let expected = held_keys.iter().filter(|key| **key != NO_KEY);
                        assert_eq!(keys.count(), expected.count(), "seed {seed}, step {step}");
                        assert!(pc.down.iter().all(|press| match press {
                            Press::Button(button) => held_buttons.contains(button),
                            Press::Key(_) => true,
                        }));
                    }
                }
                8 => lost = !lost,
                9 => {
                    blocked = !blocked;
                    test.block(blocked);
                }
                10 if random.below(4) == 0 => {
                    let _ = test.replay.release_all(test.now);
                }
                _ => {
                    let time = MS * random.below(700) as u32;
                    test.wait(time);
                }
            }
            let quiet = test.now - last_heartbeat.max(last_press);
            if !blocked && quiet >= RELEASE_AFTER {
                // A release that was blocked a moment ago waits for its next try.
                test.wait(RETRY_AFTER);
                assert_eq!(test.down(), 0, "seed {seed}, step {step}");
            }
        }

        // The client is gone. Following `wake_at` is enough to end with nothing held.
        test.block(false);
        for _ in 0..3 {
            if let Some(time) = test.replay.wake_at() {
                test.now = test.now.max(time);
                test.wait(Duration::ZERO);
            }
        }
        assert_eq!(test.down(), 0, "seed {seed}");
        assert!(test.replay.wake_at().is_none(), "seed {seed}");
    }
}
