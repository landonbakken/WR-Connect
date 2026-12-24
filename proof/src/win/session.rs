//! Questions about sessions, desktops and processes.

use super::{Explain, Handle, Outcome};
use crate::screen::Observation;
use std::path::Path;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::System::RemoteDesktop::{
    ProcessIdToSessionId, WTS_INFO_CLASS, WTS_SESSION_INFOW, WTSEnumerateSessionsW, WTSFreeMemory,
    WTSINFOEXW, WTSQuerySessionInformationW, WTSSessionInfoEx, WTSUserName,
};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_ACCESS_FLAGS, DESKTOP_CONTROL_FLAGS, GetUserObjectInformationW, HDESK,
    OpenInputDesktop, SetThreadDesktop, UOI_NAME,
};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_TERMINATE, QueryFullProcessImageNameW, TerminateProcess,
};
use windows::core::{HSTRING, PWSTR, w};

const WTS_LOCKED: i32 = 0;
/// GENERIC_ALL: SYSTEM is allowed everything on the secure desktop, and needs it to inject input.
const FULL_ACCESS: DESKTOP_ACCESS_FLAGS = DESKTOP_ACCESS_FLAGS(0x1000_0000);

/// The desktop that currently receives input.
pub struct InputDesktop(HDESK);

impl InputDesktop {
    pub fn open() -> Outcome<Self> {
        // SAFETY: plain values; the handle is owned by the returned guard.
        unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, FULL_ACCESS) }
            .explain("opening the screen that is showing")
            .map(Self)
    }

    pub fn name(&self) -> Outcome<String> {
        let mut buffer = [0u16; 128];
        // SAFETY: the size passed is the size of the buffer in bytes.
        unsafe {
            GetUserObjectInformationW(
                HANDLE(self.0.0),
                UOI_NAME,
                Some(buffer.as_mut_ptr() as *mut _),
                size_of_val(&buffer) as u32,
                None,
            )
        }
        .explain("reading the name of the screen that is showing")?;
        Ok(from_wide(&buffer))
    }

    /// Moves this thread to the desktop. The thread must be new: one with windows cannot move.
    /// The handle is kept open on purpose, since the thread uses it until it ends.
    pub fn attach_thread(self) -> Outcome<()> {
        // SAFETY: the handle stays valid because it is never closed after this.
        unsafe { SetThreadDesktop(self.0) }.explain("moving to the screen that is showing")?;
        std::mem::forget(self);
        Ok(())
    }
}

impl Drop for InputDesktop {
    fn drop(&mut self) {
        // SAFETY: this guard owns the handle.
        let _ = unsafe { CloseDesktop(self.0) };
    }
}

fn from_wide(text: &[u16]) -> String {
    let end = text.iter().position(|c| *c == 0).unwrap_or(text.len());
    String::from_utf16_lossy(&text[..end])
}

fn query<T>(
    session: u32,
    class: WTS_INFO_CLASS,
    read: impl Fn(*const u8, usize) -> T,
) -> Option<T> {
    let mut data = PWSTR::null();
    let mut bytes = 0;
    // SAFETY: Windows allocates the buffer; it is read within its size and freed once.
    unsafe {
        WTSQuerySessionInformationW(None, session, class, &mut data, &mut bytes).ok()?;
        if data.is_null() {
            return None;
        }
        let value = read(data.0 as *const u8, bytes as usize);
        WTSFreeMemory(data.0 as *mut _);
        Some(value)
    }
}

/// Only whether somebody is signed in. The name itself is never kept.
pub fn signed_in(session: u32) -> bool {
    query(session, WTSUserName, |data, bytes| {
        // SAFETY: the pointer holds `bytes` bytes and is aligned for UTF-16.
        bytes >= 2 && unsafe { *(data as *const u16) } != 0
    })
    .unwrap_or(false)
}

fn locked(session: u32) -> bool {
    query(session, WTSSessionInfoEx, |data, bytes| {
        if bytes < size_of::<WTSINFOEXW>() {
            return false;
        }
        // SAFETY: the buffer is large enough, checked above, and level 1 is confirmed first.
        unsafe {
            let info = &*(data as *const WTSINFOEXW);
            info.Level == 1 && info.Data.WTSInfoExLevel1.SessionFlags == WTS_LOCKED
        }
    })
    .unwrap_or(false)
}

pub fn anyone_signed_in() -> bool {
    let mut list: *mut WTS_SESSION_INFOW = std::ptr::null_mut();
    let mut count = 0;
    // SAFETY: Windows allocates `count` entries; they are only read before being freed once.
    unsafe {
        if WTSEnumerateSessionsW(None, 0, 1, &mut list, &mut count).is_err() || list.is_null() {
            return false;
        }
        let any = std::slice::from_raw_parts(list, count as usize)
            .iter()
            .any(|s| signed_in(s.SessionId));
        WTSFreeMemory(list as *mut _);
        any
    }
}

pub fn own_session() -> u32 {
    session_of(unsafe { GetCurrentProcessId() }).unwrap_or(u32::MAX)
}

fn session_of(process: u32) -> Option<u32> {
    let mut session = 0;
    // SAFETY: valid out pointer.
    unsafe { ProcessIdToSessionId(process, &mut session) }.ok()?;
    Some(session)
}

/// Process IDs of every running program with this file name.
fn processes_named(name: &str) -> Vec<u32> {
    let mut found = Vec::new();
    // SAFETY: the entry's size is set before use, as the API requires.
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return found;
        };
        let snapshot = Handle(snapshot);
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(snapshot.0, &mut entry).is_ok();
        while more {
            if from_wide(&entry.szExeFile).eq_ignore_ascii_case(name) {
                found.push(entry.th32ProcessID);
            }
            more = Process32NextW(snapshot.0, &mut entry).is_ok();
        }
    }
    found
}

pub fn observe(session: u32, fresh_boot: bool) -> Outcome<Observation> {
    let runs_here = |name| {
        processes_named(name)
            .into_iter()
            .any(|p| session_of(p) == Some(session))
    };
    Ok(Observation {
        desktop: InputDesktop::open()?.name()?,
        session,
        signed_in: signed_in(session),
        locked: locked(session),
        uac_prompt: runs_here("consent.exe"),
        login_program: runs_here("LogonUI.exe"),
        fresh_boot,
    })
}

/// Stops programs running from exactly this file, except this one. Returns how many.
pub fn stop_copies_of(exe: &Path) -> Outcome<usize> {
    let name = exe.file_name().unwrap_or_default().to_string_lossy();
    let own = unsafe { GetCurrentProcessId() };
    let mut stopped = 0;
    for id in processes_named(&name).into_iter().filter(|p| *p != own) {
        // SAFETY: the handle is owned by the guard; the buffer size is passed in characters.
        unsafe {
            let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE;
            let Ok(process) = OpenProcess(access, false, id) else {
                continue;
            };
            let process = Handle(process);
            let mut buffer = [0u16; 1024];
            let mut length = buffer.len() as u32;
            let path = PWSTR(buffer.as_mut_ptr());
            if QueryFullProcessImageNameW(process.0, PROCESS_NAME_WIN32, path, &mut length).is_ok()
                && from_wide(&buffer).eq_ignore_ascii_case(&exe.to_string_lossy())
            {
                TerminateProcess(process.0, 1).explain("stopping a leftover test program")?;
                stopped += 1;
            }
        }
    }
    Ok(stopped)
}

fn windows_value(name: &str) -> Option<String> {
    let mut buffer = [0u16; 128];
    let mut bytes = size_of_val(&buffer) as u32;
    // SAFETY: the size passed is the size of the buffer in bytes.
    unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion"),
            &HSTRING::from(name),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr() as *mut _),
            Some(&mut bytes),
        )
    }
    .ok()
    .ok()?;
    Some(from_wide(&buffer))
}

pub fn about_this_pc() -> Vec<String> {
    let value = |name| windows_value(name).unwrap_or_else(|| "unknown".into());
    vec![
        format!("Test program version {}", env!("CARGO_PKG_VERSION")),
        format!(
            "Windows {}, build {}",
            value("DisplayVersion"),
            value("CurrentBuild")
        ),
    ]
}

/// A handle that is signalled once the process with this ID ends.
pub fn wait_handle(process: u32) -> Outcome<Handle> {
    use windows::Win32::System::Threading::PROCESS_SYNCHRONIZE;
    // SAFETY: plain values; the guard owns the handle.
    unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, process) }
        .explain("finding the service that started this program")
        .map(Handle)
}
