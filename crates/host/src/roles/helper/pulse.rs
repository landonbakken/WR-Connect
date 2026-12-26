//! Notices a thread for sound or the clipboard that hangs in a call, or has panicked. Every time is passed in.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Clearly longer than any call of a device or the clipboard takes, also while a device is changed. It is also the least
/// time between two starts of the helper because of this.
pub const HUNG_AFTER: Duration = Duration::from_secs(30);
/// Longer between two looks means that this process, or the whole PC, was paused.
const PAUSED: Duration = Duration::from_secs(5);

/// The thread counts here while it works. Zero means that it only waits for main, which can
/// take any time. One that has panicked stops counting.
#[derive(Clone, Default)]
pub struct Pulse(Arc<AtomicU64>);

impl Pulse {
    pub fn beat(&self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }

    pub fn rest(&self) {
        self.0.store(0, Ordering::Relaxed);
    }
}

/// Looks at a [`Pulse`].
pub struct Watch {
    pulse: Pulse,
    seen: u64,
    /// When the count was last seen to change.
    since: Instant,
    looked: Instant,
}

impl Watch {
    pub fn new(pulse: Pulse, now: Instant) -> Self {
        Self {
            pulse,
            seen: 0,
            since: now,
            looked: now,
        }
    }

    /// Whether the thread has stopped working. Call it about every second.
    pub fn is_hung(&mut self, now: Instant) -> bool {
        let paused = now.saturating_duration_since(self.looked) > PAUSED;
        self.looked = now;
        let count = self.pulse.0.load(Ordering::Relaxed);
        if count == 0 || count != self.seen || paused {
            (self.seen, self.since) = (count, now);
        }
        now.saturating_duration_since(self.since) >= HUNG_AFTER
    }
}
