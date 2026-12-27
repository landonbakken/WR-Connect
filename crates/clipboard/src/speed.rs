//! How long files of the other computer will take to arrive.

use std::time::Duration;

use wr_connect_protocol::files::Entry;

/// Bytes a second before anything is known. A home connection often sends no more than this, and the
/// client never sends more on a way of 60 ms (64 KiB for each round trip).
const FIRST: f64 = 1_000_000.0;
/// The part of what the connection carries that is counted on. Video is on its way too.
const PART: f64 = 0.5;
/// Between asking for a file and its first bytes, before that is known.
const FIRST_TRIP: Duration = Duration::from_millis(50);
/// Longer than this is a disk that wakes up, or a pause of the network.
const LONGEST_TRIP: Duration = Duration::from_millis(500);
/// Fewer bytes say nothing about the speed.
const ENOUGH: u64 = 256 * 1024;

/// What is known of files that come here.
pub struct Speed {
    /// Bytes a second of the last transfer, and what the connection expects.
    measured: Option<f64>,
    expected: Option<f64>,
    trip: Duration,
}

impl Default for Speed {
    fn default() -> Self {
        Self {
            measured: None,
            expected: None,
            trip: FIRST_TRIP,
        }
    }
}

impl Speed {
    /// So much is sent to here now, of everything together.
    pub fn carries(&mut self, kbps: u32) {
        self.expected = Some(f64::from(kbps) * 1000.0 / 8.0 * PART);
    }

    /// A file began to arrive this long after it was asked for.
    pub fn answered(&mut self, after: Duration) {
        self.trip = (self.trip * 3 + after.min(LONGEST_TRIP)) / 4;
    }

    /// So many bytes of a file arrived in this time.
    pub fn arrived(&mut self, bytes: u64, time: Duration) {
        if bytes >= ENOUGH {
            self.measured = Some(bytes as f64 / time.as_secs_f64().max(0.001));
        }
    }

    /// For all of these, one after the other.
    pub fn time(&self, entries: &[Entry]) -> Duration {
        let speed = self.measured.or(self.expected).unwrap_or(FIRST).max(1.0);
        let files = entries.iter().filter(|entry| !entry.folder).count();
        let bytes: u64 = entries.iter().map(|entry| entry.size).sum();
        Duration::from_secs_f64(bytes as f64 / speed) + self.trip * files as u32
    }
}
