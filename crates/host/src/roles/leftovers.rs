//! Ends session agents that outlived the main that started them, before a new main starts its own.
//!
//! An agent ends by itself when its main is gone, but one that hangs in a graphics driver may not.
//! It is in no job, so the keeper does not end it either. It may be of an earlier version, whose
//! program is in another folder.
//!
//! The user helper needs none of this: Windows ends it with main, see [`super::start`].

use std::ffi::c_void;
use std::os::windows::io::OwnedHandle;
use std::path::{Path, PathBuf};
use std::time::Duration;

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Security::{
    EqualSid, GetTokenInformation, PSID, SECURITY_MAX_SID_SIZE, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    QueryFullProcessImageNameW, TerminateProcess,
};
use windows::core::PWSTR;
use wr_connect_winproc::{Process, own, raw};

use crate::files::is_inside;

/// How long to wait for them to be gone.
const WAIT: Duration = Duration::from_secs(2);

/// Ends every agent whose program is inside `versions`, and returns how many there were.
///
/// They are known by what else fits no program there: they have this program's account, which is
/// SYSTEM, but are not in session 0, where services are. The owner's own copy of the menu has the
/// owner's account.
pub fn end_agents(versions: &Path) -> usize {
    let Some(us) = account(current()) else {
        return 0;
    };
    let ended: Vec<Process> = all()
        .into_iter()
        .filter(|id| *id != std::process::id() && session(*id).is_some_and(|session| session != 0))
        .filter_map(|id| {
            let access =
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE | PROCESS_TERMINATE;
            // SAFETY: plain values; the handle is owned at once.
            let process = unsafe { own(OpenProcess(access, false, id).ok()?) };
            // The open handle keeps the number from going to another program.
            let is_agent = is_inside(&path(&process)?, versions)
                && account(raw(&process)).is_some_and(|other| other.is(&us));
            // SAFETY: the handle is open.
            (is_agent && unsafe { TerminateProcess(raw(&process), 1) }.is_ok())
                .then(|| process.into())
        })
        .collect();
    for process in &ended {
        process.wait(Some(WAIT));
    }
    ended.len()
}

fn current() -> HANDLE {
    // SAFETY: no arguments. It needs no closing.
    unsafe { GetCurrentProcess() }
}

fn session(id: u32) -> Option<u32> {
    let mut session = 0;
    // SAFETY: a valid out pointer.
    unsafe { ProcessIdToSessionId(id, &mut session) }.ok()?;
    Some(session)
}

/// Every running program.
fn all() -> Vec<u32> {
    let mut ids = Vec::new();
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: the snapshot is owned at once, and the structure's size is set.
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return ids;
        };
        let snapshot = own(snapshot);
        let mut next = Process32FirstW(raw(&snapshot), &mut entry);
        while next.is_ok() {
            ids.push(entry.th32ProcessID);
            next = Process32NextW(raw(&snapshot), &mut entry);
        }
    }
    ids
}

fn path(process: &OwnedHandle) -> Option<PathBuf> {
    let mut buffer = [0u16; 1024];
    let mut length = buffer.len() as u32;
    let text = PWSTR(buffer.as_mut_ptr());
    // SAFETY: the length passed is the buffer's.
    unsafe { QueryFullProcessImageNameW(raw(process), PROCESS_NAME_WIN32, text, &mut length) }
        .ok()?;
    Some(String::from_utf16_lossy(&buffer[..length as usize]).into())
}

/// Room for the structure and the SID it points to. `usize` keeps it aligned.
const ROOM: usize = (size_of::<TOKEN_USER>() + SECURITY_MAX_SID_SIZE as usize) / 8 + 1;
struct Account([usize; ROOM]);

impl Account {
    fn sid(&self) -> PSID {
        // SAFETY: Windows filled the buffer with this structure.
        unsafe { (*self.0.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }

    fn is(&self, other: &Self) -> bool {
        // SAFETY: both point into their own buffers, which are borrowed.
        unsafe { EqualSid(self.sid(), other.sid()) }.is_ok()
    }
}

fn account(process: HANDLE) -> Option<Box<Account>> {
    // In a box from the start, because the structure points into itself.
    let mut account = Box::new(Account([0; ROOM]));
    let mut token = HANDLE::default();
    let mut used = 0;
    // SAFETY: valid out pointers and the buffer's real size; the token is owned at once.
    unsafe {
        OpenProcessToken(process, TOKEN_QUERY, &mut token).ok()?;
        let token = own(token);
        GetTokenInformation(
            raw(&token),
            TokenUser,
            Some(account.0.as_mut_ptr().cast::<c_void>()),
            size_of_val(&account.0) as u32,
            &mut used,
        )
        .ok()?;
    }
    Some(account)
}
