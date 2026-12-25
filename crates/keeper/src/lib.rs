//! The parts of the keeper, apart from `main.rs` so that tests can reach them. Windows only.
//!
//! - [`supervisor`] makes every decision. It reaches Windows only through its `World` trait.
//! - [`update`] checks for, downloads and writes a new version.
//! - [`log`] is the small log file.
//! - [`win`] is everything that talks to Windows.
#![cfg(windows)]

pub mod log;
pub mod supervisor;
pub mod update;
pub mod win;
