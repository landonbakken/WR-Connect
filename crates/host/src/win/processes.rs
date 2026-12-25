//! Waiting for the installed programs to end. Nothing is ended by force.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::core::PWSTR;
use wr_connect_host::files::is_inside;
use wr_connect_update::Outcome;

/// Waits until no program from `folder` runs, apart from this one and a copy of it that is
/// waiting for this one.
pub fn wait_until_none_in(folder: &Path, limit: Duration) -> Outcome<()> {
    let end = Instant::now() + limit;
    loop {
        let running = running_from(folder)?;
        let Some(first) = running.first() else {
            return Ok(());
        };
        if Instant::now() >= end {
            return Err(format!(
                "{} is still running. Close other WR-Connect windows, or restart the PC, then \
                 try again.",
                first.display()
            ));
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn running_from(folder: &Path) -> Outcome<Vec<PathBuf>> {
    let what = |e| format!("Could not list the running programs: {e}");
    // SAFETY: the snapshot is closed below.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }.map_err(what)?;
    let mut all = Vec::new();
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: valid snapshot, and the structure's size is set.
    unsafe {
        let mut more = Process32FirstW(snapshot, &mut entry);
        while more.is_ok() {
            all.push((entry.th32ProcessID, entry.th32ParentProcessID));
            more = Process32NextW(snapshot, &mut entry);
        }
        let _ = CloseHandle(snapshot);
    }

    let own = std::process::id();
    let own_path = std::env::current_exe().ok();
    let parent = all
        .iter()
        .find(|(id, _)| *id == own)
        .map(|(_, parent)| *parent);
    Ok(all
        .iter()
        .filter(|(id, _)| *id != own)
        .filter_map(|(id, _)| Some((*id, path_of(*id)?)))
        .filter(|(id, path)| {
            is_inside(path, folder)
                && !(Some(*id) == parent
                    && own_path.as_deref().is_some_and(|own| is_inside(path, own)))
        })
        .map(|(_, path)| path)
        .collect())
}

/// `None` for a process that has just ended or may not be asked about.
fn path_of(id: u32) -> Option<PathBuf> {
    // Long enough for any path in Program Files.
    let mut buffer = [0u16; 1024];
    let mut length = buffer.len() as u32;
    // SAFETY: the length passed is the buffer's; the handle is closed.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, id).ok()?;
        let read = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut length,
        );
        let _ = CloseHandle(process);
        read.ok()?;
    }
    Some(String::from_utf16_lossy(&buffer[..length as usize]).into())
}
