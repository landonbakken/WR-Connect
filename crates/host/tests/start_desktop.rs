//! Moving threads to the desktop that is showing. Only the normal one: the others need SYSTEM.
//! Run by hand, signed in and unlocked: `cargo test -p wr-connect-host --test start_desktop --
//! --ignored`. It changes nothing on the screen.
#![cfg(windows)]

use std::thread;
use windows::Win32::System::StationsAndDesktops::{GetThreadDesktop, HDESK};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThreadId, GetProcessHandleCount,
};
use wr_connect_host::roles::desktop::ThreadDesktop;

fn desktop_of_this_thread() -> HDESK {
    // SAFETY: no arguments that could be wrong.
    unsafe { GetThreadDesktop(GetCurrentThreadId()) }.unwrap()
}

fn open_handles() -> u32 {
    let mut count = 0;
    // SAFETY: a valid out pointer.
    unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut count) }.unwrap();
    count
}

#[test]
#[ignore = "needs a signed-in, unlocked screen"]
fn a_thread_moves_there_and_back_without_leaving_handles_open() {
    thread::spawn(|| {
        let first = desktop_of_this_thread();
        let mut place = ThreadDesktop::default();
        assert!(place.follow().unwrap());
        let attached = desktop_of_this_thread();
        assert_ne!(attached, first);
        assert!(!place.follow().unwrap());
        assert_eq!(desktop_of_this_thread(), attached);
        place.reattach().unwrap();
        assert!(!place.follow().unwrap());
        drop(place);
        assert_eq!(desktop_of_this_thread(), first);

        let before = open_handles();
        for _ in 0..200 {
            let mut place = ThreadDesktop::default();
            assert!(place.follow().unwrap());
            place.reattach().unwrap();
            assert!(!place.follow().unwrap());
        }
        assert!(open_handles() < before + 50);
    })
    .join()
    .unwrap();
}

#[test]
#[ignore = "needs a signed-in, unlocked screen; prints how long one look takes"]
fn looking_for_a_change_is_cheap() {
    thread::spawn(|| {
        let mut place = ThreadDesktop::default();
        assert!(place.follow().unwrap());
        let begin = std::time::Instant::now();
        for _ in 0..10_000 {
            assert!(!place.follow().unwrap());
        }
        let each = begin.elapsed() / 10_000;
        println!("{each:?} each");
        assert!(each < std::time::Duration::from_micros(100));
    })
    .join()
    .unwrap();
}
