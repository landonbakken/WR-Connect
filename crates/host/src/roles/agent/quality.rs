//! What to spend on each picture when the network carries little. Only decisions: times are passed
//! in.
//!
//! A small change to a still screen costs almost nothing, so it always has the full size. But a
//! page that scrolls cannot be read at the full size below a few Mbps, and one new page takes
//! seconds. So while much moves, the picture is made smaller, and coarser as well. Once it is still,
//! one full picture follows, and the frames after that sharpen it.

use std::time::{Duration, Instant};

use wr_connect_protocol::messages::MIN_VIDEO_KBPS;

/// The bitrate from which an encoder gets exactly the target.
const PLENTY_KBPS: u32 = 15_000;
/// Each is for targets below the first number, until they are above the second. A change costs a
/// keyframe, so the two are far apart. Coarse pictures may take far less than the target, which then
/// hardly rises, so the first level has none.
const LEVELS: [(Smaller, u32, u32); 3] = [
    (Smaller::new((1280, 720), false), 3_500, 4_500),
    (Smaller::new((1280, 720), true), 1_800, 2_400),
    (Smaller::new((960, 540), true), 700, 1_000),
];
/// How much video of new pictures may wait for the network before they are made smaller.
const WAITS: Duration = Duration::from_millis(150);
/// The part of the target that new pictures may take for long at the full size.
const SHARE: f64 = 0.7;
/// A smaller picture with more bytes than this shows that much still moves. Carets, clocks and
/// letters stay below.
const MOVES: usize = 800;
/// Once nothing has moved for this long, the picture gets its full size again. That takes seconds on
/// the slowest networks, so there it waits longer.
pub const STILL_FOR: Duration = Duration::from_secs(1);
pub const STILL_FOR_LONG: Duration = Duration::from_secs(2);

/// What to tell the encoder for this target. It spends a 60th of a second's worth on each picture,
/// and the network then lets fewer through. So below 7.5 Mbps there are at most about 30 pictures a
/// second, each with twice the bytes. With even more bytes each, a page that scrolls got far fewer
/// pictures that were hardly sharper.
pub fn encoder_kbps(target_kbps: u32) -> u32 {
    (target_kbps * 2).min(PLENTY_KBPS.max(target_kbps))
}

/// How to make a picture take fewer bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Smaller {
    /// The most pixels it may have.
    pub limit: (u32, u32),
    /// Do not make it finer even if there are bits to spare.
    pub coarse: bool,
}

impl Smaller {
    pub const fn new(limit: (u32, u32), coarse: bool) -> Self {
        Self { limit, coarse }
    }
}

pub struct Quality {
    target_kbps: u32,
    /// How many of [`LEVELS`] the target is below.
    level: usize,
    /// When something last moved, while pictures are smaller for that.
    moved: Option<Instant>,
    /// Bytes of new pictures at the full size that wait for the network, and since when.
    owed: f64,
    owed_at: Instant,
}

impl Quality {
    pub fn new(target_kbps: u32, now: Instant) -> Self {
        let mut new = Self {
            target_kbps: MIN_VIDEO_KBPS,
            level: 0,
            moved: None,
            owed: 0.0,
            owed_at: now,
        };
        new.set_target(target_kbps);
        new
    }

    pub fn set_target(&mut self, kbps: u32) {
        self.target_kbps = kbps;
        let is_below = |(index, (_, down, up)): (usize, &(Smaller, u32, u32))| {
            kbps < if index < self.level { *up } else { *down }
        };
        self.level = LEVELS.iter().enumerate().filter(|l| is_below(*l)).count();
    }

    /// How to make the next picture, unless as usual.
    pub fn smaller(&self) -> Option<Smaller> {
        self.moved?;
        Some(LEVELS.get(self.level.checked_sub(1)?)?.0)
    }

    /// Whether the picture was small and is now still, so that it needs one of the full size. Do not
    /// ask while a picture waits in which much has changed.
    pub fn is_still(&mut self, now: Instant) -> bool {
        let long = match self.level == LEVELS.len() {
            true => STILL_FOR_LONG,
            false => STILL_FOR,
        };
        let still = |at: Instant| now.saturating_duration_since(at) >= long;
        self.moved.take_if(|at| still(*at)).is_some()
    }

    /// Takes note of a new picture of which much has changed. Returns true if it is too much for the network. Then encode it
    /// again, smaller.
    pub fn is_too_much(&mut self, bytes: usize, now: Instant) -> bool {
        if self.moved.is_some() {
            if bytes > MOVES {
                self.moved = Some(now);
            }
            return false;
        }
        let a_second = f64::from(self.target_kbps) * 1000.0 / 8.0;
        let time = now.saturating_duration_since(self.owed_at).as_secs_f64();
        self.owed = (self.owed - a_second * SHARE * time).max(0.0) + bytes as f64;
        self.owed_at = now;
        if self.level == 0 || self.owed < a_second * WAITS.as_secs_f64() {
            return false;
        }
        self.owed = 0.0;
        self.moved = Some(now);
        true
    }
}
