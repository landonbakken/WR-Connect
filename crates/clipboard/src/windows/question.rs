//! The question as a window of its own, in front of the program where the files are pasted.

use std::cell::RefCell;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, EndDialog, HCBT_ACTIVATE, IDCANCEL, IDOK, KillTimer, MB_ICONQUESTION,
    MB_OKCANCEL, MB_SETFOREGROUND, MB_TOPMOST, MessageBoxW, SetDlgItemTextW, SetTimer,
    SetWindowsHookExW, UnhookWindowsHookEx, WH_CBT,
};
use windows::core::{HSTRING, w};

use crate::question::Question;

/// How often to look whether anybody still waits for the answer.
const LOOK_EVERY_MS: u32 = 100;

pub struct Window;

/// What the functions that Windows calls need to know. They are called on the thread of the window.
struct Shown {
    window: Option<HWND>,
    is_over: Box<dyn Fn() -> bool>,
}

thread_local! {
    static SHOWN: RefCell<Option<Shown>> = const { RefCell::new(None) };
}

impl Question for Window {
    fn ask(&self, text: &str, is_over: Box<dyn Fn() -> bool>) -> bool {
        SHOWN.set(Some(Shown {
            window: None,
            is_over,
        }));
        // SAFETY: the functions fit what they are given for, and are gone from Windows before this thread
        // ends. The texts end in zero.
        let answer = unsafe {
            // Or the window would be blurred on some screens.
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            // Without it, the button says "OK".
            let hook = SetWindowsHookExW(WH_CBT, Some(shows), None, GetCurrentThreadId());
            let timer = SetTimer(None, 0, LOOK_EVERY_MS, Some(look));
            let answer = MessageBoxW(
                None,
                &HSTRING::from(text),
                w!("WR-Connect"),
                // Windows does not always let a program in the background take the keyboard, but this is
                // still above all others.
                MB_OKCANCEL | MB_ICONQUESTION | MB_SETFOREGROUND | MB_TOPMOST,
            );
            let _ = KillTimer(None, timer);
            if let Ok(hook) = hook {
                let _ = UnhookWindowsHookEx(hook);
            }
            answer
        };
        SHOWN.set(None);
        answer == IDOK
    }
}

/// Windows calls it before it shows the window.
unsafe extern "system" fn shows(code: i32, window: WPARAM, about: LPARAM) -> LRESULT {
    if code == HCBT_ACTIVATE as i32 {
        let window = HWND(window.0 as *mut _);
        SHOWN.with_borrow_mut(|shown| {
            if let Some(shown) = shown {
                shown.window.get_or_insert(window);
            }
        });
        // SAFETY: the window exists, and the text is a constant that ends in zero.
        let _ = unsafe { SetDlgItemTextW(window, IDOK.0, w!("Paste")) };
    }
    // SAFETY: with what Windows gave us.
    unsafe { CallNextHookEx(None, code, window, about) }
}

/// Closes the window if nobody waits for it any more.
unsafe extern "system" fn look(_: HWND, _: u32, _: usize, _: u32) {
    let window = SHOWN.with_borrow(|shown| {
        let shown = shown.as_ref().filter(|shown| (shown.is_over)());
        shown.and_then(|shown| shown.window)
    });
    if let Some(window) = window {
        // SAFETY: a message box is a dialog of this thread. One that is gone is only an error.
        let _ = unsafe { EndDialog(window, IDCANCEL.0 as isize) };
    }
}
