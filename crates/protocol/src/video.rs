//! How video travels: one QUIC stream for each frame, never reset, and nothing lost for good.
//!
//! A stream has a header of [`HEADER_LEN`] bytes, numbers big-endian, and then the encoded frame up
//! to its end. The first frame of a connection is a keyframe with ID 0, and each one after it has
//! the next ID. QUIC sends lost packets again, so only the order of the frames is left to restore.

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

/// The ID (`u32`), the flags (`u8`, 1 for a keyframe) and the time of the capture (`u64`).
pub const HEADER_LEN: usize = 13;
pub const MAX_FRAME_LEN: usize = 4 * 1024 * 1024;

/// The most that waits for an earlier frame. At 60 frames a second and 40 Mbps, both are over a
/// second, which is longer than the host sends without hearing back.
pub const MAX_HELD: usize = 120;
pub const MAX_HELD_BYTES: usize = 16 * 1024 * 1024;

/// How far the client may fall behind, on top of the round trip, before captures are skipped.
pub const BEHIND: Duration = Duration::from_millis(75);
/// How soon after a keyframe the host ignores requests, as they were likely sent before it arrived.
pub const KEYFRAME_GAP: Duration = Duration::from_millis(200);
/// The shortest round trip is forgotten after one to two of these, in case the route changed.
const FORGET_AFTER: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameInfo {
    pub id: u32,
    /// Can be decoded without any earlier frame.
    pub keyframe: bool,
    /// When the host captured the frame, in microseconds on the host's own clock.
    pub captured_us: u64,
}

impl FrameInfo {
    pub fn to_bytes(self) -> [u8; HEADER_LEN] {
        let mut bytes = [0; HEADER_LEN];
        bytes[..4].copy_from_slice(&self.id.to_be_bytes());
        bytes[4] = self.keyframe.into();
        bytes[5..].copy_from_slice(&self.captured_us.to_be_bytes());
        bytes
    }

    /// `None` if the flags are not valid.
    pub fn from_bytes(bytes: [u8; HEADER_LEN]) -> Option<Self> {
        let [a, b, c, d, flags, time @ ..] = bytes;
        (flags <= 1).then_some(Self {
            id: u32::from_be_bytes([a, b, c, d]),
            keyframe: flags == 1,
            captured_us: u64::from_be_bytes(time),
        })
    }
}

/// A complete encoded frame. No `Debug`, because it is a picture of the screen.
#[derive(Clone, PartialEq, Eq)]
pub struct Frame {
    pub info: FrameInfo,
    pub data: Vec<u8>,
}

/// The client's side: puts frames that overtook each other back in order.
#[derive(Default)]
pub struct Ordered {
    /// The frame to hand on next. Earlier ones are ignored.
    next: u32,
    /// Some frame before `next` is missing for good, so only a keyframe helps.
    waiting: bool,
    held: BTreeMap<u32, Frame>,
}

impl Ordered {
    /// Takes a frame and returns those that can be decoded now, oldest first. A keyframe goes out
    /// at once, and what is older than it is thrown away.
    pub fn add(&mut self, frame: Frame) -> Vec<Frame> {
        let FrameInfo { id, keyframe, .. } = frame.info;
        if id < self.next {
            return Vec::new();
        }
        self.held.insert(id, frame);
        if keyframe {
            self.held = self.held.split_off(&id);
            self.next = id;
            self.waiting = false;
        }
        let mut frames = Vec::new();
        while !self.waiting
            && let Some(frame) = self.held.remove(&self.next)
        {
            self.next = self.next.saturating_add(1);
            frames.push(frame);
        }
        while self.held.len() > MAX_HELD || self.held_bytes() > MAX_HELD_BYTES {
            if let Some((id, _)) = self.held.pop_first() {
                self.next = id.saturating_add(1);
                self.waiting = true;
            }
        }
        frames
    }

    /// A frame that was handed on got lost, so those after it are useless until a keyframe.
    pub fn lose(&mut self) {
        self.waiting = true;
    }

    /// Nothing comes out until the next keyframe, so ask for one.
    pub fn needs_keyframe(&self) -> bool {
        self.waiting
    }

    fn held_bytes(&self) -> usize {
        self.held.values().map(|frame| frame.data.len()).sum()
    }
}

/// The host's side: says when the network has fallen so far behind that a capture must be skipped.
/// QUIC is set up not to slow down for lost packets, so this alone keeps old video from piling up.
pub struct Pace {
    /// The frames newer than the newest that arrived, and when they were sent.
    unanswered: VecDeque<(u32, Instant)>,
    /// The shortest round trip since `since`, and in the time before that.
    shortest: Duration,
    shortest_before: Duration,
    since: Instant,
}

impl Pace {
    pub fn new(now: Instant, round_trip: Duration) -> Self {
        Self {
            unanswered: VecDeque::new(),
            shortest: round_trip,
            shortest_before: round_trip,
            since: now,
        }
    }

    pub fn sent(&mut self, id: u32, now: Instant) {
        self.unanswered.push_back((id, now));
    }

    /// The client has all of this frame. Older ones no longer matter: if packets were lost, they
    /// are on their way again.
    pub fn acked(&mut self, id: u32) {
        self.unanswered.retain(|(other, _)| *other > id);
    }

    /// Ask before each capture, with the newest measured round trip.
    pub fn should_skip(&mut self, now: Instant, round_trip: Duration) -> bool {
        if now.saturating_duration_since(self.since) > FORGET_AFTER {
            self.shortest_before = self.shortest;
            self.shortest = round_trip;
            self.since = now;
        }
        self.shortest = self.shortest.min(round_trip);
        let limit = self.shortest.min(self.shortest_before) + BEHIND;
        self.unanswered
            .front()
            .is_some_and(|(_, sent)| now.saturating_duration_since(*sent) > limit)
    }
}

/// The host's limit on keyframe requests, which come only after a decoder error or a client that
/// was too slow.
#[derive(Default)]
pub struct KeyframeLimit {
    last: Option<Instant>,
}

impl KeyframeLimit {
    /// Call for every keyframe sent, whatever the reason for it.
    pub fn sent(&mut self, now: Instant) {
        self.last = Some(now);
    }

    /// Whether to answer a request that arrived now. If not, forget it: the client asks again.
    pub fn allows(&self, now: Instant) -> bool {
        self.last
            .is_none_or(|last| now.saturating_duration_since(last) >= KEYFRAME_GAP)
    }
}
