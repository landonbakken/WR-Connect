//! Whether the Snipping Tool put what is on the clipboard there, and the name of its file.

use std::path::Path;

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::DataExchange::GetClipboardOwner;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
use windows::core::PWSTR;

/// The programs of the Snipping Tool: of Windows 11, of its screen overlay, and "Snip & Sketch"
/// before them.
const PROGRAMS: [&str; 3] = [
    "SnippingTool.exe",
    "ScreenClippingHost.exe",
    "ScreenSketch.exe",
];

/// Whether the window that owns the clipboard belongs to one of them. `false` if there is none or
/// nobody can say, so that no other picture is ever taken for a screenshot.
pub(super) fn owns_clipboard() -> bool {
    let mut id = 0;
    // SAFETY: a window that is gone is no problem. The room for the name has the length that is
    // given, and the process is closed again.
    unsafe {
        let Ok(owner) = GetClipboardOwner() else {
            return false;
        };
        GetWindowThreadProcessId(owner, Some(&mut id));
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, id) else {
            return false;
        };
        let mut path = [0; 1024];
        let mut length = path.len() as u32;
        let text = PWSTR(path.as_mut_ptr());
        let read = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, text, &mut length);
        let _ = CloseHandle(process);
        read.is_ok() && is_one(&String::from_utf16_lossy(&path[..length as usize]))
    }
}

fn is_one(path: &str) -> bool {
    let name = Path::new(path).file_name().and_then(|name| name.to_str());
    name.is_some_and(|name| PROGRAMS.iter().any(|one| name.eq_ignore_ascii_case(one)))
}

/// For a screenshot that arrives now, with the time of this computer.
pub(super) fn file_name() -> String {
    // SAFETY: it takes nothing.
    let now = unsafe { GetLocalTime() };
    format!(
        "Screenshot {:04}-{:02}-{:02} {:02}{:02}{:02}.png",
        now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute, now.wSecond
    )
}
