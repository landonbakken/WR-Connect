//! How sound travels: one QUIC datagram for every 10 ms, never sent again.
//!
//! A datagram has a header of [`HEADER_LEN`] bytes, numbers big-endian, and then the Opus data up to
//! its end.
//!
//! While nothing plays, a [`Packet`] without data says so about ten times a second. So the client can
//! tell silence from loss: a missing number is a lost packet, and what never got a number was never
//! played. It costs a few kilobits a second, and it does not matter if some of these are lost.

use serde::{Deserialize, Serialize};

use crate::framing::Error;

/// Samples a second.
pub const RATE: u32 = 48_000;
/// Left, then right.
pub const CHANNELS: usize = 2;
pub const PACKET_US: u64 = 10_000;
/// Values in the sound of one packet, for both channels together.
pub const PACKET_VALUES: usize = RATE as usize / 100 * CHANNELS;

/// How much sound to send. Every packet at one of these has the same size.
pub const FULL_KBPS: u32 = 128;
/// Next to very little video. It is still stereo, but not as clear.
pub const LOW_KBPS: u32 = 48;
/// With less video than the first, sound gets less too, until there is more than the second.
const LITTLE_VIDEO_KBPS: u32 = 1_000;
const ENOUGH_VIDEO_KBPS: u32 = 1_500;

/// The kind (`u8`, 0 for sound and 1 for silence), the number (`u32`) and the time (`u64`).
pub const HEADER_LEN: usize = 13;
/// The Opus data of one packet at [`FULL_KBPS`].
pub const MAX_DATA_LEN: usize = data_len(FULL_KBPS);

/// The bytes of 10 ms.
pub const fn data_len(kbps: u32) -> usize {
    (kbps * 10 / 8) as usize
}

/// How much sound to send next to this much video, if it was `kbps` until now.
pub fn kbps_beside(video_kbps: u32, kbps: u32) -> u32 {
    match video_kbps {
        ..LITTLE_VIDEO_KBPS => LOW_KBPS,
        LITTLE_VIDEO_KBPS..=ENOUGH_VIDEO_KBPS => kbps,
        _ => FULL_KBPS,
    }
}

/// Packets can arrive in any order. No `Debug`, because it is what somebody listens to.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Packet {
    /// Each packet with sound has the next number. The first can have any, and it wraps around. After
    /// something started again on the host, numbers are left out, but none comes twice. Silence has
    /// the number of the sound that will follow it.
    pub number: u32,
    /// When the host played the first sample, or was silent, in microseconds on the same clock as
    /// [`FrameInfo::captured_us`](crate::video::FrameInfo::captured_us).
    pub captured_us: u64,
    /// 10 ms of Opus, or `None` while nothing plays.
    pub data: Option<Vec<u8>>,
}

impl Packet {
    pub fn check(&self) -> Result<(), Error> {
        match &self.data {
            Some(data) if !(1..=MAX_DATA_LEN).contains(&data.len()) => Err(Error::OutOfRange),
            _ => Ok(()),
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let data = self.data.as_deref();
        let mut bytes = Vec::with_capacity(HEADER_LEN + data.map_or(0, <[u8]>::len));
        bytes.push(data.is_none().into());
        bytes.extend(self.number.to_be_bytes());
        bytes.extend(self.captured_us.to_be_bytes());
        bytes.extend(data.unwrap_or_default());
        bytes
    }

    /// `None` if it is not a valid packet.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let (header, data) = bytes.split_first_chunk::<HEADER_LEN>()?;
        let [kind, a, b, c, d, time @ ..] = *header;
        let packet = Self {
            number: u32::from_be_bytes([a, b, c, d]),
            captured_us: u64::from_be_bytes(time),
            data: match kind {
                0 => Some(data.to_vec()),
                1 if data.is_empty() => None,
                _ => return None,
            },
        };
        packet.check().ok()?;
        Some(packet)
    }
}
