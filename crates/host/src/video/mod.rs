//! The host's picture: capture of the main monitor, conversion to the format that encoders take,
//! and H.264. The picture stays on the graphics card until it is encoded.
//!
//! ```text
//! Capture::next -> Image -> Converter::convert -> NV12 texture -> Encoder::submit, receive
//! ```
//!
//! Each part adapts by itself when the screen's size or the graphics card changes. Nothing uses
//! this yet. It is a library module so that tests can reach it.

pub mod capture;
pub mod convert;
pub mod cursor;
pub mod encode;
pub mod fallback;
pub mod gpu;
pub mod h264;
mod hdr;
mod library;
pub mod media;
pub mod recovery;
pub mod sps;

use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use wr_connect_update::Outcome;

/// Adds what was being done to a Windows error, and keeps the exact code.
trait Explain<T> {
    fn explain(self, what: &str) -> Outcome<T>;
}

impl<T> Explain<T> for windows::core::Result<T> {
    fn explain(self, what: &str) -> Outcome<T> {
        self.map_err(|e| explain(what, &e))
    }
}

fn explain(what: &str, e: &windows::core::Error) -> String {
    let code = e.code().0 as u32;
    format!("{what} failed: {} (0x{code:08X})", e.message().trim())
}

/// Microseconds on the clock that Windows stamps screen images with. Only differences mean
/// anything.
pub fn now_us() -> u64 {
    let mut ticks = 0;
    // SAFETY: valid out pointer. It cannot fail on any Windows this runs on.
    let _ = unsafe { QueryPerformanceCounter(&mut ticks) };
    ticks_to_us(ticks)
}

fn ticks_to_us(ticks: i64) -> u64 {
    let mut per_second = 0;
    // SAFETY: as above.
    let _ = unsafe { QueryPerformanceFrequency(&mut per_second) };
    (i128::from(ticks.max(0)) * 1_000_000 / i128::from(per_second.max(1))) as u64
}
