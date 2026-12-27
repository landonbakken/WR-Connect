//! Windows gives a program with a window no console, so that a double-click shows only the window.
//! When it is started from a terminal, what it prints still belongs there.

use windows::Win32::Storage::FileSystem::{FILE_TYPE_UNKNOWN, GetFileType};
use windows::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
    SetStdHandle,
};

/// Prints to the terminal that this program was started from, if there is one. Output that goes to
/// a file or another program stays as it is. Call it before anything is printed. False if errors go
/// nowhere.
pub fn attach() -> bool {
    // SAFETY: these only look at and change which console and handles this process has.
    unsafe {
        // Windows puts the console in place of these, also of a file.
        let before = [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE].map(|which| {
            let open = GetStdHandle(which).ok();
            (
                which,
                open.filter(|open| GetFileType(*open) != FILE_TYPE_UNKNOWN),
            )
        });
        if AttachConsole(ATTACH_PARENT_PROCESS).is_err() {
            return before[1].1.is_some();
        }
        for (which, open) in before {
            if let Some(open) = open {
                // It was good a moment ago.
                let _ = SetStdHandle(which, open);
            }
        }
        true
    }
}
