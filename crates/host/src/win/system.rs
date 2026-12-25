//! Small questions for Windows: folders, rights, settings.

use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_CANCELLED, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, HANDLE,
    HANDLE_FLAG_INHERIT, HANDLE_FLAGS, SetHandleInformation,
};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Console::{GetStdHandle, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, INFINITE, OpenProcessToken, WaitForSingleObject,
};
use windows::Win32::UI::Shell::{
    KF_FLAG_DEFAULT, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    SHGetKnownFolderPath, ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{GUID, HSTRING, PCWSTR, w};
use wr_connect_host::smart_app_control;
use wr_connect_update::Outcome;

/// A string for Windows, ending in zero.
pub fn wide(text: &Path) -> Vec<u16> {
    text.as_os_str().encode_wide().chain([0]).collect()
}

/// Asked of Windows, not of environment variables, which the caller controls.
pub fn known_folder(id: &GUID) -> Outcome<PathBuf> {
    // SAFETY: Windows allocates the string, which is copied and then freed.
    unsafe {
        let text = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None)
            .map_err(|e| format!("Windows did not say where a system folder is: {e}"))?;
        let path = std::ffi::OsString::from_wide(text.as_wide());
        CoTaskMemFree(Some(text.0 as *const _));
        Ok(path.into())
    }
}

/// False if it cannot tell, which only leads to asking for rights.
pub fn is_elevated() -> bool {
    let mut token = HANDLE::default();
    let mut info = TOKEN_ELEVATION::default();
    let mut used = 0;
    // SAFETY: the buffer is exactly the structure this class returns; the handle is closed.
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let read = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut info as *mut _ as *mut _),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut used,
        );
        let _ = CloseHandle(token);
        read.is_ok() && info.TokenIsElevated != 0
    }
}

/// Starts this program again through a UAC prompt. With `wait`, returns its exit code.
pub fn run_as_administrator(words: &str, wait: bool) -> Outcome<Option<u8>> {
    let exe = std::env::current_exe().map_err(|e| format!("Could not find this program: {e}"))?;
    let exe = wide(&exe);
    let words = HSTRING::from(words);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(exe.as_ptr()),
        lpParameters: PCWSTR(words.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: the strings outlive the call, and the size is set.
    unsafe { ShellExecuteExW(&mut info) }.map_err(|e| {
        if e.code() == ERROR_CANCELLED.to_hresult() {
            "Administrator rights were not given, so nothing was done.".into()
        } else {
            format!("Could not ask for administrator rights: {e}")
        }
    })?;
    let mut code = None;
    // SAFETY: the handle was returned for us to close.
    unsafe {
        if wait && !info.hProcess.is_invalid() {
            WaitForSingleObject(info.hProcess, INFINITE);
            let mut exit = 0;
            if GetExitCodeProcess(info.hProcess, &mut exit).is_ok() {
                code = u8::try_from(exit).ok();
            }
        }
        let _ = CloseHandle(info.hProcess);
    }
    Ok(code)
}

/// The keeper's pipes arrive inheritable, and a child that got them would hold them open.
pub fn keep_pipes_to_ourselves() {
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE] {
        // SAFETY: changes a flag on this process's own handle. There is nobody to tell if it
        // fails, and no child is started yet.
        unsafe {
            if let Ok(handle) = GetStdHandle(which) {
                let _ = SetHandleInformation(handle, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0));
            }
        }
    }
}

/// The Smart App Control setting, or `None` if this Windows has none. Only reads it.
pub fn smart_app_control() -> Option<u32> {
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: the buffer is as large as `size` says.
    let result = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            &HSTRING::from(smart_app_control::REGISTRY_KEY),
            &HSTRING::from(smart_app_control::REGISTRY_VALUE),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut value as *mut _ as *mut _),
            Some(&mut size),
        )
    };
    if result.is_ok() {
        Some(value)
    } else if result == ERROR_FILE_NOT_FOUND || result == ERROR_PATH_NOT_FOUND {
        None
    } else {
        // Unreadable counts as an unknown state, so the owner still hears about it.
        Some(u32::MAX)
    }
}
