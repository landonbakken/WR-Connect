//! When to use the hardware encoder and when Microsoft's software one.

use std::time::{Duration, Instant};

/// The hardware encoder gets another chance after a while, because the reason may pass: other
/// programs may be using all the encoders that the card has. Each failure doubles the pause, so
/// that hardware that never works is hardly ever tried.
#[derive(Default)]
pub struct Fallback {
    failures: u32,
    refusal: Option<(String, Instant)>,
}

impl Fallback {
    const FIRST_PAUSE: Duration = Duration::from_secs(60);
    const LONGEST_PAUSE: Duration = Duration::from_secs(3600);

    /// Frames after which an encoder has proved itself. If it fails later, a new one is started
    /// at once.
    const PROOF: u32 = 600;

    pub fn may_try_hardware(&self, now: Instant) -> bool {
        self.refusal.as_ref().is_none_or(|(_, until)| now >= *until)
    }

    pub fn hardware_failed(&mut self, why: String, now: Instant) {
        let pause = Self::FIRST_PAUSE * (1 << self.failures.min(6));
        self.failures = self.failures.saturating_add(1);
        self.refusal = Some((why, now + pause.min(Self::LONGEST_PAUSE)));
    }

    /// Takes note of how a running hardware encoder does: the frames it has given since it was
    /// started, and the error if it failed.
    pub fn hardware_ran(&mut self, frames: u32, error: Option<&str>, now: Instant) {
        if frames >= Self::PROOF {
            *self = Self::default();
        } else if let Some(why) = error {
            self.hardware_failed(why.into(), now);
        }
    }

    /// Why the hardware encoder was last given up.
    pub fn why(&self) -> Option<&str> {
        self.refusal.as_ref().map(|(why, _)| &why[..])
    }
}
