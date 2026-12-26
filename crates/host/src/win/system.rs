//! Small questions for Windows: folders, rights, settings.

use std::io::{PipeReader, PipeWriter};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_CANCELLED, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, HANDLE,
    HANDLE_FLAG_INHERIT, HANDLE_FLAGS, SetHandleInformation,
};
use windows::Win32::Security::{
    CheckTokenMembership, CreateWellKnownSid, GetTokenInformation, PSID, SECURITY_MAX_SID_SIZE,
    TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation, WinLocalSystemSid,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Console::{
    CTRL_BREAK_EVENT, CTRL_C_EVENT, GetStdHandle, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    SetConsoleCtrlHandler,
};
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, INFINITE, OpenProcessToken, TerminateProcess,
    WaitForSingleObject,
};
use windows::Win32::UI::Shell::{
    KF_FLAG_DEFAULT, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    SHGetKnownFolderPath, ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{BOOL, GUID, HSTRING, PCWSTR, w};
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

/// Whether this program has the SYSTEM account, as everything that the keeper starts. True if it
/// cannot tell, because nothing but the keeper should ask.
pub fn is_system() -> bool {
    // `usize` keeps it aligned.
    let mut system = [0usize; SECURITY_MAX_SID_SIZE as usize / size_of::<usize>() + 1];
    let mut size = size_of_val(&system) as u32;
    let sid = PSID(system.as_mut_ptr().cast());
    let mut member = BOOL(0);
    // SAFETY: the buffer's real size and valid out pointers. No token means this program's own.
    let asked = unsafe {
        CreateWellKnownSid(WinLocalSystemSid, None, Some(sid), &mut size)
            .and_then(|()| CheckTokenMembership(None, sid, &mut member))
    };
    asked.is_err() || member.as_bool()
}

/// Makes this program end as if it were killed. A normal end can wait for ever for a thread that
/// hangs in a graphics driver.
pub fn leave_at_once(code: u8) -> ! {
    // SAFETY: ends this process, whatever state its threads are in.
    let _ = unsafe { TerminateProcess(GetCurrentProcess(), code.into()) };
    std::process::abort()
}

static STOP_WRITER: Mutex<Option<PipeWriter>> = Mutex::new(None);

/// Returns something that ends when Ctrl+C or Ctrl+Break is pressed, in place of the end of the
/// program.
pub fn until_ctrl_c() -> Outcome<PipeReader> {
    let what = |e: &dyn std::fmt::Display| format!("Could not prepare for Ctrl+C: {e}");
    let (reader, writer) = std::io::pipe().map_err(|e| what(&e))?;
    *STOP_WRITER.lock().unwrap_or_else(PoisonError::into_inner) = Some(writer);
    // SAFETY: a plain function that stays valid.
    unsafe { SetConsoleCtrlHandler(Some(on_ctrl), true) }.map_err(|e| what(&e))?;
    Ok(reader)
}

/// Windows calls it on a thread of its own. When the window is closed there is no time for more,
/// and the roles end by themselves.
unsafe extern "system" fn on_ctrl(kind: u32) -> BOOL {
    let ours = matches!(kind, CTRL_C_EVENT | CTRL_BREAK_EVENT);
    if ours {
        drop(
            STOP_WRITER
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take(),
        );
    }
    ours.into()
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
