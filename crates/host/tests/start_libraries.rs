//! The network role starts without a desktop, so the program must start without the parts of
//! Windows that connect to one.
#![cfg(windows)]

use std::fs;
use std::io::Read;
use std::process::{Command, Stdio};

use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, Module32NextW, TH32CS_SNAPMODULE,
};
use wr_connect_winproc::{own, raw};

/// The names of the DLLs that a process has loaded, in lower case.
fn libraries(process: u32) -> Vec<String> {
    let mut entry = MODULEENTRY32W {
        dwSize: size_of::<MODULEENTRY32W>() as u32,
        ..Default::default()
    };
    let mut names = Vec::new();
    // SAFETY: the snapshot is owned at once, and the structure's size is set.
    unsafe {
        let snapshot = own(CreateToolhelp32Snapshot(TH32CS_SNAPMODULE, process).unwrap());
        let mut next = Module32FirstW(raw(&snapshot), &mut entry);
        while next.is_ok() {
            let name = String::from_utf16_lossy(&entry.szModule);
            names.push(name.trim_end_matches('\0').to_lowercase());
            next = Module32NextW(raw(&snapshot), &mut entry);
        }
    }
    names
}

/// The menu waits for an answer, with nothing loaded but what the program starts with.
#[test]
fn the_program_starts_without_a_desktop() {
    let mut program = Command::new(env!("CARGO_BIN_EXE_wr-connect-host"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    // The first text means that it has started.
    let read = program.stdout.as_mut().unwrap().read(&mut [0]);
    let names = libraries(program.id());
    program.kill().unwrap();
    program.wait().unwrap();
    assert_eq!(read.unwrap(), 1);
    assert!(names.iter().any(|name| name == "kernel32.dll"), "{names:?}");
    for unwanted in ["user32.dll", "gdi32.dll", "win32u.dll"] {
        assert!(!names.iter().any(|name| name == unwanted), "{names:?}");
    }
}

#[test]
fn what_is_loaded_later_always_comes_from_windows() {
    let script = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/build.rs")).unwrap();
    let (_, rest) = script.split_once("for dll in [").unwrap();
    let list = rest.split(']').next().unwrap();
    let key = r"HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\KnownDLLs";
    let output = Command::new("reg").args(["query", key]).output().unwrap();
    let known = String::from_utf8_lossy(&output.stdout).to_lowercase();
    let known: Vec<_> = known.split_whitespace().collect();
    for dll in list.split(',').map(|dll| dll.trim().trim_matches('"')) {
        assert!(known.contains(&dll), "{dll} could be loaded from elsewhere");
    }
}
