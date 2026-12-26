//! What Windows would be given. Nothing here sends any input.
#![cfg(windows)]

use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, MAPVK_VSC_TO_VK_EX, MOUSEINPUT, MapVirtualKeyW,
};
use wr_connect_host::input::keys::{WindowsKey, windows_key};
use wr_connect_host::input::windows::input_for;
use wr_connect_host::input::{Event, Press};
use wr_connect_protocol::messages::{Button, Key};

fn key_part(event: Event) -> KEYBDINPUT {
    let input: INPUT = input_for(event);
    assert!(input.r#type == INPUT_KEYBOARD);
    // SAFETY: the type says that this is the part in use.
    unsafe { input.Anonymous.ki }
}

fn mouse_part(event: Event) -> MOUSEINPUT {
    let input: INPUT = input_for(event);
    assert!(input.r#type == INPUT_MOUSE);
    // SAFETY: the type says that this is the part in use.
    unsafe { input.Anonymous.mi }
}

#[test]
fn keys_are_scancodes_with_the_right_flags() {
    let scancode = |code, extended| Press::Key(WindowsKey::Scancode { code, extended });
    let pause = Press::Key(WindowsKey::Pause);
    for (event, virtual_key, code, flags) in [
        (Event::Down(scancode(0x1D, false)), 0, 0x1D, 0x8),
        (Event::Up(scancode(0x1D, false)), 0, 0x1D, 0xA),
        (Event::Down(scancode(0x1D, true)), 0, 0x1D, 0x9),
        (Event::Up(scancode(0x1D, true)), 0, 0x1D, 0xB),
        (Event::Down(pause), 0x13, 0x45, 0x0),
        (Event::Up(pause), 0x13, 0x45, 0x2),
    ] {
        let key = key_part(event);
        assert_eq!(
            (key.wVk.0, key.wScan, key.dwFlags.0),
            (virtual_key, code, flags)
        );
        assert_eq!((key.time, key.dwExtraInfo), (0, 0));
    }
}

#[test]
fn buttons_and_wheels_have_the_right_flags_and_signs() {
    let button = Press::Button;
    for (event, flags, data) in [
        (Event::Down(button(Button::Left)), 0x0002, 0),
        (Event::Up(button(Button::Left)), 0x0004, 0),
        (Event::Down(button(Button::Right)), 0x0008, 0),
        (Event::Up(button(Button::Right)), 0x0010, 0),
        (Event::Down(button(Button::Middle)), 0x0020, 0),
        (Event::Up(button(Button::Middle)), 0x0040, 0),
        (Event::Down(button(Button::Back)), 0x0080, 1),
        (Event::Up(button(Button::Back)), 0x0100, 1),
        (Event::Down(button(Button::Forward)), 0x0080, 2),
        (Event::Up(button(Button::Forward)), 0x0100, 2),
        (Event::ScrollUp(120), 0x0800, 120),
        (Event::ScrollUp(-1), 0x0800, -1),
        (Event::ScrollRight(7), 0x1000, 7),
        (Event::ScrollRight(-12_000), 0x1000, -12_000),
    ] {
        let mouse = mouse_part(event);
        assert_eq!(
            (mouse.dwFlags.0, mouse.mouseData.cast_signed()),
            (flags, data)
        );
        // Without the move flag, Windows leaves the pointer where it is.
        assert_eq!((mouse.dx, mouse.dy), (0, 0));
        assert_eq!((mouse.time, mouse.dwExtraInfo), (0, 0));
    }
}

/// The pixel Windows moves to, as described in `input_for`. This is known from how Windows
/// behaves, not from its documentation, which only gives the corners.
fn pixel(place: i32, size: i32) -> i32 {
    (i64::from(place) * i64::from(size) / 65536) as i32
}

#[test]
fn places_reach_every_pixel_and_exactly_the_corners() {
    for size in [1, 720, 768, 1080, 1366, 1440, 1920, 2160, 2560, 3440, 3840] {
        let went = |place| {
            let mouse = mouse_part(Event::MoveTo { x: place, y: place });
            // Moved, absolute, and not measured across all monitors.
            assert_eq!((mouse.dwFlags.0, mouse.mouseData), (0x8001, 0));
            assert_eq!(mouse.dx, mouse.dy);
            pixel(mouse.dx, size)
        };
        assert_eq!((went(0), went(65535)), (0, size - 1));
        // A client that points at the middle of a pixel gets that pixel.
        for wanted in 0..size {
            let middle = (i64::from(wanted) * 2 + 1) * 32768 / i64::from(size);
            assert_eq!(went(middle as u16), wanted);
        }
    }
    let mouse = mouse_part(Event::MoveTo { x: 1, y: 65535 });
    assert_eq!((mouse.dx, mouse.dy), (1, 65535));
}

/// Asks Windows what it calls the scancodes. Only keys that every layout has in the same place.
#[test]
fn windows_knows_the_scancodes_of_the_special_keys() {
    for (key, virtual_key) in [
        (Key::Board(0x28), 0x0D), // Enter
        (Key::Board(0x46), 0x2C), // Print Screen
        (Key::Board(0x47), 0x91), // Scroll Lock
        (Key::Board(0x49), 0x2D), // Insert
        (Key::Board(0x4A), 0x24), // Home
        (Key::Board(0x4B), 0x21), // Page Up
        (Key::Board(0x4C), 0x2E), // Delete
        (Key::Board(0x4D), 0x23), // End
        (Key::Board(0x4E), 0x22), // Page Down
        (Key::Board(0x4F), 0x27), // Right
        (Key::Board(0x50), 0x25), // Left
        (Key::Board(0x51), 0x28), // Down
        (Key::Board(0x52), 0x26), // Up
        (Key::Board(0x53), 0x90), // Num Lock
        (Key::Board(0x54), 0x6F), // Numpad /
        (Key::Board(0x55), 0x6A), // Numpad *
        (Key::Board(0x58), 0x0D), // Numpad Enter
        (Key::Board(0x65), 0x5D), // Menu
        (Key::Board(0x68), 0x7C), // F13
        (Key::Board(0x73), 0x87), // F24
        (Key::Board(0x7F), 0xAD), // Mute
        (Key::Board(0x80), 0xAF), // Volume up
        (Key::Board(0x81), 0xAE), // Volume down
        (Key::Board(0xE0), 0xA2), // Left Ctrl
        (Key::Board(0xE1), 0xA0), // Left Shift
        (Key::Board(0xE2), 0xA4), // Left Alt
        (Key::Board(0xE3), 0x5B), // Left Win
        (Key::Board(0xE4), 0xA3), // Right Ctrl
        (Key::Board(0xE5), 0xA1), // Right Shift
        (Key::Board(0xE7), 0x5C), // Right Win
        (Key::PlayPause, 0xB3),
        (Key::Stop, 0xB2),
        (Key::NextTrack, 0xB0),
        (Key::PreviousTrack, 0xB1),
    ] {
        assert_eq!(windows_calls(key, false), virtual_key);
    }
    // Break.
    assert_eq!(windows_calls(Key::Board(0x48), true), 0x03);
}

fn windows_calls(key: Key, ctrl: bool) -> u32 {
    let Some(WindowsKey::Scancode { code, extended }) = windows_key(key, ctrl) else {
        panic!("the key has no scancode");
    };
    let prefix = if extended { 0xE000 } else { 0 };
    // SAFETY: no pointers. This only looks the number up.
    unsafe { MapVirtualKeyW(prefix | u32::from(code), MAPVK_VSC_TO_VK_EX) }
}
