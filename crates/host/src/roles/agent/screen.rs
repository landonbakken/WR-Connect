//! The real screen and encoder, for the video thread.

use std::time::Duration;

use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use wr_connect_update::Outcome;

use super::video::{Change, Screen};
use crate::roles::desktop::ThreadDesktop;
use crate::video::capture::Capture;
use crate::video::convert::Converter;
use crate::video::encode::{Encoded, Encoder, MediaFoundation};
use crate::video::{gpu, now_us};

/// How long a frame may take before the picture is given once more. Some encoders hold on to a
/// picture until the next one comes.
const PATIENCE: Duration = Duration::from_millis(200);
/// More pictures than an encoder may hold. By then it reports an error itself.
const TRIES: u32 = 4;

/// Make it on the thread that uses it.
pub struct RealScreen {
    /// `None` until Windows lets this thread in.
    desktop: Option<ThreadDesktop>,
    desktop_problem: Option<String>,
    capture: Capture,
    converter: Converter,
    encoder: MediaFoundation,
}

impl RealScreen {
    pub fn new() -> Self {
        use_real_pixels();
        Self {
            desktop: None,
            desktop_problem: None,
            capture: Capture::new(),
            converter: Converter::new(),
            encoder: MediaFoundation::new(),
        }
    }

    /// Moves to the desktop that is showing. True if it is another one than before.
    fn follow(&mut self) -> Outcome<bool> {
        let Some(desktop) = &mut self.desktop else {
            self.desktop = Some(ThreadDesktop::attach()?);
            return Ok(true);
        };
        let moved = desktop.follow()?;
        if !moved && self.capture.problem().is_some() {
            // It may only seem to be the same one.
            desktop.reattach()?;
        }
        Ok(moved)
    }

    fn try_encode(&mut self, keyframe: bool, again: bool) -> Outcome<Encoded> {
        if keyframe {
            self.encoder.request_keyframe();
        }
        // One that came too late for its turn. The newest picture follows as an extra frame.
        if let Some(late) = self.encoder.receive(Duration::ZERO)? {
            return Ok(late);
        }
        let image = self.capture.latest().ok_or("There is no picture.")?.clone();
        // The screen still looks like this now.
        let captured_us = if again { now_us() } else { image.captured_us };
        for _ in 0..TRIES {
            let picture = self.converter.convert(&image)?;
            self.encoder.submit(&picture, captured_us)?;
            if let Some(frame) = self.encoder.receive(PATIENCE)? {
                return Ok(frame);
            }
        }
        Err("The encoder takes pictures but gives no video.".into())
    }
}

impl Default for RealScreen {
    fn default() -> Self {
        Self::new()
    }
}

impl Screen for RealScreen {
    fn next(&mut self, wait: Duration) -> Change {
        self.desktop_problem = match self.follow() {
            Ok(moved) => {
                if moved {
                    self.capture.restart();
                }
                None
            }
            Err(why) => Some(why),
        };
        let update = self.capture.next(wait);
        Change {
            picture: update.image.is_some(),
            cursor: update.cursor,
            cursor_shape: update.cursor_shape,
        }
    }

    fn size(&self) -> Option<(u32, u32)> {
        let desc = gpu::describe(&self.capture.latest()?.texture);
        Some((desc.Width, desc.Height))
    }

    fn encode(&mut self, keyframe: bool, again: bool) -> Outcome<Encoded> {
        let result = self.try_encode(keyframe, again);
        if result.is_err() {
            // The graphics card may be gone, which the capture finds out when it starts.
            self.capture.restart();
        }
        result
    }

    fn set_bitrate(&mut self, kbps: u32) {
        self.encoder.set_bitrate(kbps.saturating_mul(1000));
    }

    fn stays_blurred(&self) -> bool {
        self.encoder.is_software()
    }

    fn encoder(&self) -> String {
        self.encoder.describe()
    }

    fn problem(&self) -> Option<String> {
        let capture = self.capture.problem().map(String::from);
        capture.or_else(|| self.desktop_problem.clone())
    }

    fn stop(&mut self) {
        self.capture = Capture::new();
        self.converter = Converter::new();
        self.encoder = MediaFoundation::new();
    }
}

/// Tells Windows that this thread knows about display scaling, so that sizes and places are in the
/// monitor's own pixels.
pub fn use_real_pixels() {
    // SAFETY: a fixed value. It fails only on a Windows that is too old for the host.
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}
