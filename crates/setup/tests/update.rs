//! Updating an installed client and going back, with real programs in temporary folders.
//!
//! This test program also plays the starter, the setup program and the client: copies of it with
//! their names are installed and started. So it has a main function of its own, and no window. What
//! the copies do is in `log.txt` of the test's folder.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
#[path = "update/played.rs"]
mod played;
#[cfg(windows)]
#[path = "update/tests.rs"]
mod tests;

fn main() {
    #[cfg(windows)]
    if !played::play() {
        tests::run();
    }
}
