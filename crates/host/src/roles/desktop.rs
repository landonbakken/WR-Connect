//! Keeps a thread on the desktop that is showing.
//!
//! Windows shows UAC prompts, the lock screen and the login screen on desktops of their own.
//! Capture and input work only from a thread that is on the one that is showing.

use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_ACCESS_FLAGS, DESKTOP_CONTROL_FLAGS, GetThreadDesktop,
    GetUserObjectInformationW, HDESK, OpenInputDesktop, SetThreadDesktop, UOI_IO,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::core::BOOL;
use wr_connect_update::Outcome;
use wr_connect_winproc::explain;

/// GENERIC_ALL. The agent is SYSTEM, which every desktop allows everything.
const FULL_ACCESS: DESKTOP_ACCESS_FLAGS = DESKTOP_ACCESS_FLAGS(0x1000_0000);

/// The place of the thread that uses it, which must not have windows or hooks: Windows does not
/// move a thread that has. Dropping it puts the thread back on the desktop it began on.
#[derive(Default)]
pub struct ThreadDesktop {
    /// Where the thread began. Belongs to Windows, and is never closed.
    first: Option<HDESK>,
    /// `None` until the first move.
    current: Option<Input>,
    refused: bool,
}

impl ThreadDesktop {
    /// Moves this thread if it is not on the desktop that is showing, and says whether it did.
    /// Cheap when nothing changed, so it can be called for every frame. After an error the thread
    /// is still where it was. That is normal for a moment while Windows switches, so try again.
    pub fn follow(&mut self) -> Outcome<bool> {
        if self.current.as_ref().is_some_and(Input::is_showing) {
            self.refused = false;
            return Ok(false);
        }
        self.reattach()?;
        Ok(true)
    }

    /// Opens the desktop that is showing again, even if it seems to be the same one.
    pub fn reattach(&mut self) -> Outcome<()> {
        self.refused = false;
        if self.first.is_none() {
            // SAFETY: no arguments that could be wrong.
            let first = unsafe { GetThreadDesktop(GetCurrentThreadId()) }
                .map_err(explain("asking which screen this program is on"))?;
            self.first = Some(first);
        }
        let new = Input::open()?;
        let entered = new.enter();
        self.refused = entered.is_err();
        entered?;
        // The old one is closed only now, because Windows refuses while a thread is on it.
        self.current = Some(new);
        Ok(())
    }

    /// True if the last try found the desktop, but Windows would not move this thread to it. If
    /// that lasts, only another thread can get there.
    pub fn is_refused(&self) -> bool {
        self.refused
    }
}

impl Drop for ThreadDesktop {
    fn drop(&mut self) {
        if let Some(first) = self.first {
            // SAFETY: the thread began on this desktop, whose handle is never closed. `current` is
            // closed after this, when the thread has left it.
            let _ = unsafe { SetThreadDesktop(first) };
        }
    }
}

/// An open handle to the desktop that was showing when it was opened.
struct Input(HDESK);

impl Input {
    fn open() -> Outcome<Self> {
        // SAFETY: plain values; the handle is owned by the returned guard.
        unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, FULL_ACCESS) }
            .map_err(explain("opening the screen that is showing"))
            .map(Self)
    }

    fn enter(&self) -> Outcome<()> {
        // SAFETY: the handle is open, and `ThreadDesktop` keeps it so while the thread is there.
        unsafe { SetThreadDesktop(self.0) }.map_err(explain("moving to the screen that is showing"))
    }

    fn is_showing(&self) -> bool {
        let mut showing = BOOL(0);
        // SAFETY: the handle is open, and the size passed is that of the value.
        let asked = unsafe {
            GetUserObjectInformationW(
                HANDLE(self.0.0),
                UOI_IO,
                Some(&mut showing as *mut BOOL as *mut _),
                size_of::<BOOL>() as u32,
                None,
            )
        };
        asked.is_ok() && showing.as_bool()
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        // SAFETY: this guard owns the handle.
        let _ = unsafe { CloseDesktop(self.0) };
    }
}
