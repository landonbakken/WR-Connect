//! The agent has no window, so Windows 11 stops giving it precise timers when another program covers
//! the screen, unless it asked for them in a way that Windows may not ignore.
#![cfg(windows)]

use std::ffi::c_void;
use std::time::Instant;

use windows::Win32::System::Threading::{
    GetCurrentProcess, GetProcessInformation, PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
    PROCESS_POWER_THROTTLING_STATE, ProcessPowerThrottling,
};
use wr_connect_host::link::messages::MainToAgent;
use wr_connect_host::roles::agent::screen::RealScreen;
use wr_connect_host::roles::agent::video::Video;

/// Whether this process has said that Windows may never ignore its timers.
fn never_ignored() -> bool {
    let mut state = PROCESS_POWER_THROTTLING_STATE {
        Version: 1,
        ..Default::default()
    };
    // SAFETY: the structure is the one for this class, and its size is passed with it.
    unsafe {
        GetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            (&raw mut state).cast::<c_void>(),
            size_of_val(&state) as u32,
        )
    }
    .unwrap();
    let ignore = PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION;
    state.ControlMask & ignore != 0 && state.StateMask & ignore == 0
}

/// Nothing is captured before the first turn.
#[test]
fn a_session_has_precise_timers() {
    let now = Instant::now();
    let mut video = Video::new(RealScreen::new(), now);
    assert!(!never_ignored());
    let bitrate_kbps = 15_000;
    video.handle(MainToAgent::Begin { bitrate_kbps }, now);
    assert!(never_ignored());
}
