//! What to do when Windows ends the capture, and when to look for the next image.

use std::time::{Duration, Instant};
use windows::Win32::Foundation::E_ACCESSDENIED;
use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_DEVICE_HUNG, DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET,
    DXGI_ERROR_DRIVER_INTERNAL_ERROR, DXGI_ERROR_NOT_CURRENTLY_AVAILABLE,
    DXGI_ERROR_SESSION_DISCONNECTED, DXGI_ERROR_UNSUPPORTED,
};
use windows::core::HRESULT;

/// True if the graphics card or its driver was reset, so that the device must be opened again.
/// After any other error it is enough to start the capture again: another resolution, HDR
/// switched, another desktop, display sleep.
pub fn needs_new_device(code: HRESULT) -> bool {
    matches!(
        code,
        DXGI_ERROR_DEVICE_REMOVED
            | DXGI_ERROR_DEVICE_RESET
            | DXGI_ERROR_DEVICE_HUNG
            | DXGI_ERROR_DRIVER_INTERNAL_ERROR
    )
}

/// Why Windows refuses to start the capture, for the errors that are expected.
pub fn refusal(code: HRESULT) -> Option<&'static str> {
    Some(match code {
        E_ACCESSDENIED => "Windows is showing a screen that this program may not see",
        DXGI_ERROR_UNSUPPORTED => "the main monitor is off or in a mode that cannot be captured",
        DXGI_ERROR_NOT_CURRENTLY_AVAILABLE => "too many other programs are capturing the screen",
        DXGI_ERROR_SESSION_DISCONNECTED => "this Windows session is not on the screen",
        _ => return None,
    })
}

/// Spaces out attempts: the first at once, then slower, but never slower than twice a second,
/// so that the picture is back soon after the monitor is.
#[derive(Default)]
pub struct Attempts {
    failures: u32,
    not_before: Option<Instant>,
}

impl Attempts {
    pub fn wait(&self, now: Instant) -> Duration {
        self.not_before
            .map_or(Duration::ZERO, |t| t.saturating_duration_since(now))
    }

    pub fn failed(&mut self, now: Instant) {
        let pause = if self.failures == 0 {
            0
        } else {
            25 << self.failures.min(5)
        };
        self.failures = self.failures.saturating_add(1);
        self.not_before = Some(now + Duration::from_millis(pause.min(500)));
    }

    pub fn worked(&mut self) {
        *self = Self::default();
    }
}

/// Keeps a fast monitor from giving more than about 60 images per second.
///
/// Times are in microseconds. They are the times at which Windows showed the images, not the ones
/// at which they were taken, so the work on an image and late wake-ups add no delay.
#[derive(Default)]
pub struct Pacer {
    next: u64,
}

impl Pacer {
    /// Under one frame at 60 Hz, so that a monitor with about 60 Hz is never held back.
    const GAP: u64 = 16_000;

    pub fn wait(&self, now: u64) -> Duration {
        Duration::from_micros(self.next.saturating_sub(now))
    }

    /// The gaps are right on average: after a late image the next may come sooner.
    pub fn took_image(&mut self, shown: u64) {
        self.next = shown.max(self.next + Self::GAP);
    }
}
