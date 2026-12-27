//! What size and bitrate the pictures get for what the network carries. Only decisions: times are
//! passed in.
//!
//! The bitrate gives way first. The size depends only on the speed, not on what the screen shows,
//! and gets smaller only once a page that scrolls is as blurred at the full size and too choppy.
//! Measured with a page of small text:
//!
//! | Mbps | 1080 lines | 720 lines | 540 lines |
//! | 1.0 | 9 a second, 19.7 dB | 24, 19.7 dB | |
//! | 0.7 | 6, 19.7 dB | 25, 19.1 dB | 26, 19.3 dB |
//! | 0.5 | 4, 19.6 dB | 25, 18.5 dB | 24, 19.1 dB |
//! | 0.3 | 1, 20.0 dB | 9, 18.2 dB | 25, 18.1 dB |
//!
//! Once still, only the full size gets sharp: 42 dB at 1 Mbps, and 24 dB with 720 lines.

use std::time::{Duration, Instant};

use crate::video::convert::MAX_SIZE;

/// The bitrate from which an encoder gets exactly the target.
const PLENTY_KBPS: u32 = 15_000;
/// Each size is for speeds below the first number, until they are above the second.
const SIZES: [((u32, u32), f64, f64); 2] =
    [((1280, 720), 700.0, 1_000.0), ((960, 540), 350.0, 500.0)];
/// The size follows the speed over about this long, so a short dip changes nothing.
const FOLLOWS: Duration = Duration::from_secs(5);

/// What to tell the encoder for this target. It spends a 60th of a second's worth on each picture,
/// and the network then lets fewer through. So below 7.5 Mbps there are at most about 30 pictures a
/// second, each with twice the bytes. With even more bytes each, a page that scrolls got far fewer
/// pictures that were hardly sharper.
pub fn encoder_kbps(target_kbps: u32) -> u32 {
    (target_kbps * 2).min(PLENTY_KBPS.max(target_kbps))
}

pub struct Quality {
    target_kbps: f64,
    /// The target over [`FOLLOWS`], and when that was worked out.
    speed: f64,
    speed_at: Instant,
    /// How many of [`SIZES`] the speed is below.
    level: usize,
}

impl Quality {
    pub fn new(target_kbps: u32, now: Instant) -> Self {
        let mut new = Self {
            target_kbps: target_kbps.into(),
            speed: target_kbps.into(),
            speed_at: now,
            level: 0,
        };
        new.has_new_limit(now);
        new
    }

    pub fn set_target(&mut self, kbps: u32, now: Instant) {
        self.follow(now);
        self.target_kbps = kbps.into();
    }

    /// In steps of the same factor, because half the speed matters as much at any speed.
    fn follow(&mut self, now: Instant) {
        let time = now.saturating_duration_since(self.speed_at);
        let left = (-time.as_secs_f64() / FOLLOWS.as_secs_f64()).exp();
        self.speed = self.target_kbps * (self.speed / self.target_kbps).powf(left);
        self.speed_at = now;
    }

    /// Whether the size changes now. Ask often.
    pub fn has_new_limit(&mut self, now: Instant) -> bool {
        self.follow(now);
        let is_below = |(index, (_, down, up)): (usize, &(_, f64, f64))| {
            self.speed < if index < self.level { *up } else { *down }
        };
        let level = SIZES
            .iter()
            .enumerate()
            .filter(|size| is_below(*size))
            .count();
        std::mem::replace(&mut self.level, level) != level
    }

    /// The most pixels that a picture may have.
    pub fn limit(&self) -> (u32, u32) {
        let smaller = self.level.checked_sub(1).map(|index| SIZES[index].0);
        smaller.unwrap_or(MAX_SIZE)
    }
}
