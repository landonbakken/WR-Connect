//! Play/pause, stop, next and previous on Windows. SDL's keyboard grab takes the other system
//! keys, but not these, so in immersive mode a hook keeps them from this computer. Outside it
//! they are passed on to this computer, because SDL keeps their key messages from Windows.

use std::ffi::c_void;

use sdl3::event::Event;
use sdl3::keyboard::Scancode;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VIRTUAL_KEY, VK_MEDIA_NEXT_TRACK, VK_MEDIA_PLAY_PAUSE, VK_MEDIA_PREV_TRACK,
    VK_MEDIA_STOP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, FAPPCOMMAND_KEY, GetForegroundWindow, GetWindowThreadProcessId, HC_ACTION,
    HHOOK, KBDLLHOOKSTRUCT, LLKHF_EXTENDED, LLKHF_INJECTED, LLKHF_UP, PostMessageW,
    SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_APPCOMMAND,
};

/// Takes the keys until it is dropped. Windows ends it with the program too, and passes keys on
/// by itself when the program does not answer in time.
pub struct MediaKeys(HHOOK);

impl MediaKeys {
    /// Must be called on the window's thread, which must keep handling events.
    pub fn take() -> Result<Self, String> {
        // SAFETY: the hook is a function of this program, which is loaded until it ends.
        unsafe {
            GetModuleHandleW(None)
                .and_then(|program| {
                    SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), Some(program.into()), 0)
                })
                .map(Self)
                .map_err(|e| format!("The media keys will also act on this computer: {e}"))
        }
    }
}

impl Drop for MediaKeys {
    fn drop(&mut self) {
        // SAFETY: it is removed only here. It can only fail if Windows has removed it already.
        let _ = unsafe { UnhookWindowsHookEx(self.0) };
    }
}

/// Whether to keep a key from the rest of this computer. `known_down` says that Windows saw it
/// being pressed, so it must see the release too.
pub fn takes(key: u32, injected: bool, up: bool, known_down: bool) -> bool {
    const KEYS: [VIRTUAL_KEY; 4] = [
        VK_MEDIA_PLAY_PAUSE,
        VK_MEDIA_STOP,
        VK_MEDIA_NEXT_TRACK,
        VK_MEDIA_PREV_TRACK,
    ];
    KEYS.iter().any(|taken| u32::from(taken.0) == key) && !injected && !(up && known_down)
}

/// The second half of a key message: one press, the scancode, whether it is extended, and for a
/// release that it was down and is going up.
pub fn key_message(scancode: u32, extended: bool, up: bool) -> isize {
    let bits =
        1 | (scancode & 0xFF) << 16 | u32::from(extended) << 24 | if up { 0b11 << 30 } else { 0 };
    bits as isize
}

/// Windows' number for what a media key asks for, an `APPCOMMAND_MEDIA_*`.
pub fn command(scancode: Scancode) -> Option<u16> {
    match scancode {
        Scancode::MediaNextTrack => Some(11),
        Scancode::MediaPreviousTrack => Some(12),
        Scancode::MediaStop => Some(13),
        Scancode::MediaPlayPause => Some(14),
        _ => None,
    }
}

/// The second half of the `WM_APPCOMMAND` to pass on to this computer, if this event calls for
/// one: a media key that went down, not a repeat, while immersive mode is off. The host is not
/// told about the key then.
pub fn app_command(event: &Event, immersive: bool) -> Option<isize> {
    let Event::KeyDown {
        scancode: Some(scancode),
        repeat: false,
        ..
    } = *event
    else {
        return None;
    };
    // The command and what it came from are the high half. No held keys or buttons in the low.
    let high = u32::from(command(scancode).filter(|_| !immersive)?) | FAPPCOMMAND_KEY;
    Some((high << 16) as isize)
}

/// Sends our window the command, which hands it on to Windows, and Windows to the media player.
/// It is queued, so that nothing here waits for that.
///
/// `window` must be the `HWND` of a window of this program.
pub fn pass_on(window: *mut c_void, app_command: isize) {
    // SAFETY: the message holds no pointers. Windows checks the window.
    let _ = unsafe {
        PostMessageW(
            Some(HWND(window)),
            WM_APPCOMMAND,
            WPARAM(window as usize),
            LPARAM(app_command),
        )
    };
}

/// Windows calls this for every key, on the thread that made the hook.
unsafe extern "system" fn hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: with this code, Windows passes one of these, valid during the call.
        let key = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let up = key.flags.contains(LLKHF_UP);
        // SAFETY: these only ask for state.
        let (known_down, window, ours) = unsafe {
            let window = GetForegroundWindow();
            (
                GetAsyncKeyState(key.vkCode as i32) < 0,
                window,
                GetWindowThreadProcessId(window, None) == GetCurrentThreadId(),
            )
        };
        if ours
            && takes(
                key.vkCode,
                key.flags.contains(LLKHF_INJECTED),
                up,
                known_down,
            )
        {
            let message = key_message(key.scanCode, key.flags.contains(LLKHF_EXTENDED), up);
            // The window gets it as usual, so SDL reports it like any other key.
            // SAFETY: a key message holds no pointers.
            let sent = unsafe {
                PostMessageW(
                    Some(window),
                    wparam.0 as u32,
                    WPARAM(key.vkCode as usize),
                    LPARAM(message),
                )
            };
            if sent.is_ok() {
                return LRESULT(1);
            }
        }
    }
    // SAFETY: these are the values that Windows passed.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}
