//! The parts of the real screen that can be tested without looking at it.
#![cfg(windows)]

#[allow(dead_code)]
mod common;

use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::System::StationsAndDesktops::{
    CreateDesktopW, DESKTOP_CONTROL_FLAGS, SetThreadDesktop,
};
use windows::core::w;
use wr_connect_host::roles::agent::screen::use_real_pixels;
use wr_connect_host::video::capture::Capture;
use wr_connect_host::video::convert::{Converter, MAX_SIZE};
use wr_connect_host::video::encode::{Encoder, MediaFoundation};

/// As when Windows says that another desktop is showing now, but it cannot be captured.
#[test]
fn a_capture_that_never_starts_is_not_tried_all_the_time() {
    // On a desktop of its own, which is never shown and is gone with the test.
    let tries = thread::spawn(|| {
        const GENERIC_ALL: u32 = 0x1000_0000;
        // SAFETY: a fixed name and a thread without windows. The desktop is left open until the
        // process ends, because the thread stays on it.
        unsafe {
            let desktop = CreateDesktopW(
                w!("WRConnectTest"),
                None,
                None,
                DESKTOP_CONTROL_FLAGS(0),
                GENERIC_ALL,
                None,
            )
            .unwrap();
            SetThreadDesktop(desktop).unwrap();
        }
        use_real_pixels();
        let mut capture = Capture::new();
        let start = Instant::now();
        let mut looks = 0;
        while start.elapsed() < Duration::from_secs(1) {
            capture.restart();
            assert!(capture.next(Duration::from_millis(20)).image.is_none());
            assert!(capture.problem().is_some());
            looks += 1;
        }
        looks
    });
    let looks = tries.join().unwrap();
    println!("{looks} looks");
    assert!(looks < 65, "{looks}");
}

#[test]
fn a_new_client_does_not_make_a_failed_encoder_start_again() {
    let mut encoder = MediaFoundation::new();
    // A new capture opens the card again.
    for _ in 0..2 {
        let image = common::patches(&common::software_device(), (320, 240));
        let picture = Converter::new().convert(&image, MAX_SIZE).unwrap();
        if let Err(why) = encoder.submit(&picture, 0) {
            eprintln!("SKIPPED: this test needs Media Foundation. {why}");
            return;
        }
        encoder.stop();
        let text = encoder.describe();
        assert!(text.contains("the hardware encoder is not used"), "{text}");
    }
}
