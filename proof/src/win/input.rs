//! Harmless input checks. Windows is asked afterwards whether the input arrived, because
//! `SendInput` can report success for input that never gets there.

use super::session::InputDesktop;
use super::{Explain, Outcome};
use std::thread::sleep;
use std::time::Duration;
use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_MOVE, MOUSEINPUT,
    SendInput, VK_LCONTROL,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN,
};

const LEFT_CTRL_SCANCODE: u16 = 0x1D;
const DISTANCE: i32 = 60;
const TRIES: usize = 3;

fn send(input: INPUT) -> Outcome<()> {
    // SAFETY: one valid INPUT and its exact size.
    if unsafe { SendInput(&[input], size_of::<INPUT>() as i32) } == 1 {
        Ok(())
    } else {
        Err(windows::core::Error::from_thread()).explain("sending input")
    }
}

fn cursor() -> Outcome<POINT> {
    let mut point = POINT::default();
    // SAFETY: valid out pointer.
    unsafe { GetCursorPos(&mut point) }.explain("reading the mouse position")?;
    Ok(point)
}

/// Moves to a pixel on the main monitor, using the 0 to 65535 scale `SendInput` expects.
fn move_to(x: i32, y: i32, width: i32, height: i32) -> Outcome<()> {
    let scale = |v: i32, size: i32| ((i64::from(v) * 65536 + 32768) / i64::from(size)) as i32;
    send(INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: scale(x, width),
                dy: scale(y, height),
                dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE,
                ..Default::default()
            },
        },
    })
}

/// Moves the pointer a little, checks where it is, and puts it back. Never clicks.
pub fn check_mouse() -> Outcome<String> {
    // SAFETY: no pointers.
    let (width, height) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    if width <= DISTANCE * 2 || height <= DISTANCE * 2 {
        return Err("Windows reports no usable main monitor".into());
    }
    let near = |a: POINT, x: i32, y: i32| (a.x - x).abs() <= 2 && (a.y - y).abs() <= 2;
    let mut last = String::new();
    for _ in 0..TRIES {
        let start = cursor()?;
        let step = |v: i32, size: i32| {
            if v < size / 2 {
                v + DISTANCE
            } else {
                v - DISTANCE
            }
        };
        let (x, y) = (
            step(start.x.clamp(0, width - 1), width),
            step(start.y.clamp(0, height - 1), height),
        );
        move_to(x, y, width, height)?;
        sleep(Duration::from_millis(60));
        let there = cursor()?;
        move_to(start.x, start.y, width, height)?;
        sleep(Duration::from_millis(60));
        let back = cursor()?;
        if near(there, x, y) && near(back, start.x, start.y) {
            return Ok(format!(
                "the pointer moved {DISTANCE} pixels and back, confirmed by reading its position"
            ));
        }
        last = format!(
            "the pointer did not go where it was sent (off by {}, {} pixels)",
            there.x - x,
            there.y - y
        );
        sleep(Duration::from_millis(300));
    }
    Err(format!("{last}, after {TRIES} tries"))
}

fn ctrl_event(flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wScan: LEFT_CTRL_SCANCODE,
                dwFlags: KEYEVENTF_SCANCODE | flags,
                ..Default::default()
            },
        },
    }
}

/// Lets go of the test key. Also used after a crash, in case it was left held down.
pub fn release_key() -> Outcome<()> {
    send(ctrl_event(KEYEVENTF_KEYUP))
}

/// Lets go of the test key on whichever screen is showing now. A new thread is needed because
/// this one belongs to the screen that has just closed.
fn release_key_elsewhere() -> Outcome<()> {
    let release = || {
        InputDesktop::open()?.attach_thread()?;
        release_key()
    };
    let mut result = Ok(());
    for _ in 0..TRIES {
        result = std::thread::Builder::new()
            .spawn(release)
            .explain("starting a thread")
            .and_then(|t| {
                t.join()
                    .unwrap_or_else(|_| Err("internal error: the thread stopped".into()))
            });
        if result.is_ok() {
            break;
        }
        // Windows may still be switching screens.
        sleep(Duration::from_millis(100));
    }
    result
}

fn ctrl_is_down() -> bool {
    // SAFETY: no pointers. The top bit means "down now".
    unsafe { GetAsyncKeyState(i32::from(VK_LCONTROL.0)) < 0 }
}

/// Presses and releases Left Ctrl, which does nothing on its own.
pub fn check_key(log: &dyn Fn(&str)) -> Outcome<String> {
    let mut last = "";
    for _ in 0..TRIES {
        if ctrl_is_down() {
            last = "Left Ctrl was already being held";
            sleep(Duration::from_millis(500));
            continue;
        }
        send(ctrl_event(KEYBD_EVENT_FLAGS(0)))?;
        sleep(Duration::from_millis(40));
        let down = ctrl_is_down();
        if let Err(why) = release_key() {
            // The screen probably changed while the key was down. It must not stay down.
            log(&format!("could not release the test key: {why}"));
            match release_key_elsewhere() {
                Ok(()) => log("released the test key on the screen that is showing now"),
                Err(e) => log(&format!("the test key may still be held down: {e}")),
            }
            return Err(why);
        }
        sleep(Duration::from_millis(40));
        match (down, ctrl_is_down()) {
            (true, false) => {
                return Ok("Left Ctrl was pressed and released, confirmed by its state".into());
            }
            (false, _) => last = "Windows accepted Left Ctrl but never showed it as pressed",
            (true, true) => last = "Left Ctrl did not show as released",
        }
        sleep(Duration::from_millis(300));
    }
    Err(format!("{last}, after {TRIES} tries"))
}
