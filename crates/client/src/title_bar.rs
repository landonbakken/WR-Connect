//! Clicks on the title bar during a session. Windows' own menu there runs a loop of its own, which
//! would stop the video, so the clicks that open it open the session's menu instead.

use std::ffi::c_void;
use std::ptr;

use sdl3::sys::system::{MSG as SdlMessage, SDL_SetWindowsMessageHook};
use windows::Win32::UI::WindowsAndMessaging::{
    HTCAPTION, HTSYSMENU, MSG, WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN, WM_NCRBUTTONDBLCLK,
    WM_NCRBUTTONDOWN, WM_NCRBUTTONUP,
};

use crate::window::Window;

type Ask = Box<dyn Fn() -> bool>;

/// Takes the clicks until it is dropped.
pub struct TitleBar {
    /// SDL has a pointer to it.
    _ask: Box<Ask>,
}

impl TitleBar {
    /// The window's `wait` then returns events that `Window::asks_for_menu` knows. Must be called on
    /// the window's thread.
    pub fn watch(window: &Window) -> Self {
        let ask: Box<Ask> = Box::new(Box::new(window.menu_asker()));
        let user_data = ptr::from_ref::<Ask>(&ask).cast_mut().cast();
        // SAFETY: this is the main thread, and what it points to stays until the hook is gone.
        unsafe { SDL_SetWindowsMessageHook(Some(hook), user_data) };
        Self { _ask: ask }
    }
}

impl Drop for TitleBar {
    fn drop(&mut self) {
        // SAFETY: this is the main thread, where the hook also runs.
        unsafe { SDL_SetWindowsMessageHook(None, ptr::null_mut()) };
    }
}

/// What to do with a click outside the window's contents.
#[derive(Debug, PartialEq, Eq)]
pub enum Click {
    /// It is Windows' own.
    Pass,
    /// Windows must not see it.
    Drop,
    OpenMenu,
}

/// `place` is the part of the window that was clicked. Two quick clicks on the icon count as two,
/// and do not close the window as Windows would.
pub fn click(message: u32, place: usize) -> Click {
    let icon = place == HTSYSMENU as usize;
    match message {
        WM_NCRBUTTONUP if icon || place == HTCAPTION as usize => Click::OpenMenu,
        WM_NCRBUTTONDOWN | WM_NCRBUTTONDBLCLK | WM_NCRBUTTONUP => Click::Drop,
        WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if icon => Click::OpenMenu,
        _ => Click::Pass,
    }
}

/// SDL calls this inside its message handling, so it only puts an event in SDL's queue.
unsafe extern "C" fn hook(user_data: *mut c_void, message: *mut SdlMessage) -> bool {
    // SAFETY: SDL passes a message that is valid during the call.
    let message = unsafe { &*message.cast::<MSG>() };
    match click(message.message, message.wParam.0) {
        Click::Pass => true,
        Click::Drop => false,
        Click::OpenMenu => {
            // SAFETY: `TitleBar` gave this pointer, and removes the hook before it goes.
            let ask = unsafe { &*user_data.cast::<Ask>() };
            // If the queue is full, the user clicks again.
            ask();
            false
        }
    }
}
