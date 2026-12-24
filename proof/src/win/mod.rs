//! Everything that talks to Windows.

pub mod agent;
pub mod capture;
pub mod commands;
pub mod encode;
pub mod input;
pub mod run;
pub mod security;
pub mod service;
pub mod session;
pub mod store;

use std::path::PathBuf;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Shell::{KNOWN_FOLDER_FLAG, SHGetKnownFolderPath};
use windows::core::{GUID, HSTRING};

pub type Outcome<T> = Result<T, String>;

/// Adds what was being done to a Windows error, and keeps the exact code.
pub trait Explain<T> {
    fn explain(self, what: &str) -> Outcome<T>;
}

impl<T> Explain<T> for windows::core::Result<T> {
    fn explain(self, what: &str) -> Outcome<T> {
        self.map_err(|e| {
            format!(
                "{what} failed: {} (0x{:08X})",
                e.message().trim(),
                e.code().0 as u32
            )
        })
    }
}

impl<T> Explain<T> for std::io::Result<T> {
    fn explain(self, what: &str) -> Outcome<T> {
        self.map_err(|e| format!("{what} failed: {e}"))
    }
}

/// Closes a Windows handle when dropped.
pub struct Handle(pub HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: this type is the only owner of the handle.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

/// Asks Windows for a system folder, so environment variables cannot redirect it.
pub fn known_folder(id: &GUID) -> Outcome<PathBuf> {
    // SAFETY: Windows allocates the string; it is copied, then freed once.
    unsafe {
        let text = SHGetKnownFolderPath(id, KNOWN_FOLDER_FLAG(0), None)
            .explain("finding a system folder")?;
        let path = text.to_string();
        CoTaskMemFree(Some(text.0 as _));
        path.map(PathBuf::from)
            .map_err(|_| "a system folder has an unreadable name".into())
    }
}

pub fn wide(path: &std::path::Path) -> HSTRING {
    HSTRING::from(path.as_os_str())
}

pub fn local_time() -> String {
    // SAFETY: no arguments.
    let t = unsafe { GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}

pub fn unix_time() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}
