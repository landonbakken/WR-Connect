//! Looking at other processes, which every one of these tests has started itself.

use std::path::Path;
use std::thread::sleep;
use std::time::{Duration, Instant};

use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::core::PWSTR;
use wr_connect_host::files::is_inside;
use wr_connect_winproc::{own, raw};

pub fn until<T>(what: &str, limit: Duration, mut look: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + limit;
    loop {
        if let Some(found) = look() {
            return found;
        }
        assert!(Instant::now() < end, "waited too long for {what}");
        sleep(Duration::from_millis(20));
    }
}

/// The processes whose program is this file, or is in this folder.
pub fn running(path: &Path) -> Vec<u32> {
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut ids = Vec::new();
    // SAFETY: the handles are owned at once, and all sizes are the real ones.
    unsafe {
        let snapshot = own(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).unwrap());
        let mut next = Process32FirstW(raw(&snapshot), &mut entry);
        while next.is_ok() {
            let id = entry.th32ProcessID;
            if let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, id) {
                let process = own(process);
                let mut name = [0u16; 1024];
                let mut length = name.len() as u32;
                let text = PWSTR(name.as_mut_ptr());
                if QueryFullProcessImageNameW(raw(&process), PROCESS_NAME_WIN32, text, &mut length)
                    .is_ok()
                    && is_inside(
                        String::from_utf16_lossy(&name[..length as usize]).as_ref(),
                        path,
                    )
                {
                    ids.push(id);
                }
            }
            next = Process32NextW(raw(&snapshot), &mut entry);
        }
    }
    ids
}
