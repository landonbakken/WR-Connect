//! Hands input to Windows with `SendInput`.
//!
//! Input goes to the desktop that the calling thread is on. This never changes the desktop, so the
//! caller has to put the thread on the one that is showing (`SetThreadDesktop`), and do that again
//! after an error, because the secure desktop may have opened or closed.

use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MOUSE_EVENT_FLAGS,
    MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN,
    MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT,
    SendInput, VK_PAUSE,
};
use windows::Win32::UI::WindowsAndMessaging::{XBUTTON1, XBUTTON2};
use wr_connect_protocol::messages::Button;
use wr_connect_update::Outcome;

use super::keys::WindowsKey;
use super::{Event, Injector, Press};

/// The scancode Windows itself shows programs for Pause.
const PAUSE_SCANCODE: u16 = 0x45;

/// This PC's own keyboard and mouse input.
pub struct WindowsInput;

impl Injector for WindowsInput {
    fn inject(&mut self, event: Event) -> Outcome<()> {
        // SAFETY: one valid INPUT and its exact size.
        if unsafe { SendInput(&[input_for(event)], size_of::<INPUT>() as i32) } == 1 {
            return Ok(());
        }
        let why = windows::core::Error::from_thread();
        let mut message = "Windows blocked keyboard and mouse input. This can happen while it \
                           switches to or from a UAC prompt or the lock screen."
            .to_owned();
        // Windows does not always give a reason.
        if why.code().is_err() {
            message += &format!(" Windows says: {why}");
        }
        Err(message)
    }
}

/// What `SendInput` is given for `event`.
pub fn input_for(event: Event) -> INPUT {
    match event {
        Event::Down(Press::Key(key)) => key_input(key, KEYBD_EVENT_FLAGS(0)),
        Event::Up(Press::Key(key)) => key_input(key, KEYEVENTF_KEYUP),
        Event::Down(Press::Button(button)) => button_input(button, true),
        Event::Up(Press::Button(button)) => button_input(button, false),
        // Windows uses the same scale as the client: 0 to 65535 across the primary monitor, unless
        // told to use all monitors. It cuts that range into one equal slice for each pixel (pixel
        // = place * width / 65536, rounded down), so 0 is the first pixel and 65535 the last. The
        // place is passed on as it is: the size of the screen, which Windows changes for programs
        // that do not know about display scaling, is not needed, and nothing is rounded twice.
        Event::MoveTo { x, y } => mouse_input(MOUSEINPUT {
            dx: x.into(),
            dy: y.into(),
            dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE,
            ..Default::default()
        }),
        // Windows applies this PC's pointer speed and acceleration to the cursor. Games that read
        // the mouse itself get the numbers as they are.
        Event::MoveBy { dx, dy } => mouse_input(MOUSEINPUT {
            dx: dx.into(),
            dy: dy.into(),
            dwFlags: MOUSEEVENTF_MOVE,
            ..Default::default()
        }),
        Event::ScrollUp(amount) => scroll_input(MOUSEEVENTF_WHEEL, amount),
        Event::ScrollRight(amount) => scroll_input(MOUSEEVENTF_HWHEEL, amount),
    }
}

fn key_input(key: WindowsKey, up: KEYBD_EVENT_FLAGS) -> INPUT {
    let ki = match key {
        WindowsKey::Scancode { code, extended } => KEYBDINPUT {
            wScan: code.into(),
            dwFlags: if extended {
                KEYEVENTF_SCANCODE | KEYEVENTF_EXTENDEDKEY | up
            } else {
                KEYEVENTF_SCANCODE | up
            },
            ..Default::default()
        },
        WindowsKey::Pause => KEYBDINPUT {
            wVk: VK_PAUSE,
            wScan: PAUSE_SCANCODE,
            dwFlags: up,
            ..Default::default()
        },
    };
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki },
    }
}

/// Windows treats these like the buttons of a real mouse, so it swaps left and right if this PC is
/// set to.
fn button_input(button: Button, down: bool) -> INPUT {
    let (press, release, which) = match button {
        Button::Left => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, 0),
        Button::Right => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, 0),
        Button::Middle => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, 0),
        Button::Back => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, XBUTTON1),
        Button::Forward => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, XBUTTON2),
    };
    mouse_input(MOUSEINPUT {
        mouseData: u32::from(which),
        dwFlags: if down { press } else { release },
        ..Default::default()
    })
}

fn scroll_input(wheel: MOUSE_EVENT_FLAGS, amount: i16) -> INPUT {
    mouse_input(MOUSEINPUT {
        // Windows reads this as a signed number.
        mouseData: i32::from(amount).cast_unsigned(),
        dwFlags: wheel,
        ..Default::default()
    })
}

fn mouse_input(mi: MOUSEINPUT) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi },
    }
}
