//! A program that keeps a copy of a role's end of the pipe and never stops writing.
#![cfg(windows)]

use std::fs::{File, OpenOptions};
use std::io::{BufRead, stdin};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use windows::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE};
use windows::Win32::System::Threading::GetCurrentProcess;
use wr_connect_host::link::Sender;
use wr_connect_host::link::messages::AgentToMain;
use wr_connect_host::link::pipes::Waiting;

const SOON: Duration = Duration::from_secs(20);
const PIPE: &str = "WR_CONNECT_FLOOD_PIPE";

/// Does nothing as a test. As the other process, it opens both pipes, says which handle it writes
/// with, and waits to be ended.
#[test]
fn as_another_process() {
    let Ok(pipe) = std::env::var(PIPE) else {
        return;
    };
    let path = |way| format!(r"\\.\pipe\wr-connect-{pipe}-{way}-role");
    let _read = File::open(path("to")).unwrap();
    let write = OpenOptions::new().write(true).open(path("from")).unwrap();
    // Handle values are small.
    let encode_us = write.as_raw_handle() as u32;
    let mut sender = Sender::new(write);
    sender.send(&AgentToMain::Stats { encode_us }).unwrap();
    let _ = stdin().lock().read_line(&mut String::new());
}

#[test]
fn reading_ends_when_the_process_has_ended_though_messages_keep_coming() {
    let waiting = Waiting::new().unwrap();
    let mut other = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "as_another_process"])
        .env(PIPE, waiting.name())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let (_sender, mut receiver) = waiting.accept(&other, SOON).unwrap();
    let Some(AgentToMain::Stats { encode_us }) = receiver.next_message().unwrap() else {
        panic!("no handle");
    };
    let mut copy = HANDLE::default();
    // SAFETY: the process is ours and runs, and the copy is owned at once.
    let copy = unsafe {
        DuplicateHandle(
            HANDLE(other.as_raw_handle()),
            HANDLE(encode_us as usize as *mut _),
            GetCurrentProcess(),
            &mut copy,
            0,
            false,
            DUPLICATE_SAME_ACCESS,
        )
        .unwrap();
        OwnedHandle::from_raw_handle(copy.0)
    };
    // Ends once the reader has closed its end.
    let flood = thread::spawn(move || {
        let mut sender = Sender::new(File::from(copy));
        while sender.send(&AgentToMain::Alive).is_ok() {}
    });
    // The messages are there before the process ends.
    for _ in 0..100 {
        assert!(receiver.next_message().unwrap().is_some());
    }
    other.kill().unwrap();
    other.wait().unwrap();
    let (done, ended) = mpsc::channel();
    thread::spawn(move || {
        // A message may have been cut in two, which is an error and ends the reader as well.
        while let Ok(Some(_)) = receiver.next_message() {}
        drop(receiver);
        let _ = done.send(());
    });
    ended.recv_timeout(SOON).expect("the reader did not end");
    flood.join().unwrap();
}
