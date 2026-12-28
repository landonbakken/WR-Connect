//! What Windows would be given. Nothing here sends any input.
#![cfg(windows)]

use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, MOUSEINPUT,
};
use wr_connect_host::input::keys::WindowsKey;
use wr_connect_host::input::windows::input_for;
use wr_connect_host::input::{Event, Press};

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

/// The pixel Windows moves to, as described in `input_for`. This is known from how Windows
/// behaves, not from its documentation, which only gives the corners.
fn pixel(place: i32, size: i32) -> i32 {
    (i64::from(place) * i64::from(size) / 65536) as i32
}

#[test]
fn motion_is_relative_and_passed_on_as_it_is() {
    let mouse = mouse_part(Event::MoveBy { dx: -7, dy: 300 });
    assert_eq!((mouse.dx, mouse.dy), (-7, 300));
    // Moved, and not absolute.
    assert_eq!((mouse.dwFlags.0, mouse.mouseData), (0x0001, 0));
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
