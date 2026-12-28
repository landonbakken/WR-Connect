//! What main and the other roles say to each other, one type for each direction.
//!
//! None of them has `Debug`: they hold the host key, keystrokes, what was copied or pictures of
//! the screen.

use std::fmt;
use std::net::SocketAddr;

use serde::de::{Error as _, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use wr_connect_protocol::clipboard::Clip;
use wr_connect_protocol::framing::{Error, Message};
use wr_connect_protocol::handshake::{HostKey, MAX_TEXT};
use wr_connect_protocol::messages::{Cursor, Input, MAX_STAT_US, check_target};
use wr_connect_protocol::sound::{FULL_KBPS, LOW_KBPS, Packet};
use wr_connect_update::state::MAX_REASON_BYTES;
use wr_connect_update::status::{CheckResult, UpdateStatus};

/// The largest encoded video frame.
pub const MAX_FRAME_LEN: usize = 4 * 1024 * 1024;
/// Room for a frame and what is said about it.
const FRAME_LIMIT: usize = MAX_FRAME_LEN + 64;
const SMALL_LIMIT: usize = 4 * 1024;

fn in_range(ok: bool) -> Result<(), Error> {
    if ok { Ok(()) } else { Err(Error::OutOfRange) }
}

#[derive(Serialize, Deserialize)]
pub enum MainToNetwork {
    /// Always the first message, and sent once. A new address means a new process.
    Start {
        address: SocketAddr,
        #[serde(with = "key_text")]
        key: HostKey,
    },
    /// Answer each one with `FrameSent`, even if it was thrown away.
    Frame(Frame),
    Cursor(Cursor),
    Sound(Packet),
    /// Something copied here. The next one only after `ClipSent`.
    Clip(Clip),
    /// The answer to each `NetworkToMain::Clip`.
    ClipTaken,
    Stats {
        encode_us: u32,
    },
    /// What to tell clients with another version.
    UpdateStatus(UpdateStatus),
    /// Close the connection and exit.
    Stop,
}

impl Message for MainToNetwork {
    const LIMIT: usize = FRAME_LIMIT;

    fn check(&self) -> Result<(), Error> {
        match self {
            Self::Start { address, .. } => in_range(address.port() != 0),
            Self::Frame(frame) => frame.check(),
            Self::Cursor(cursor) => cursor.check(),
            Self::Sound(packet) => packet.check(),
            Self::Clip(clip) => clip.check(),
            Self::Stats { encode_us } => in_range(*encode_us <= MAX_STAT_US),
            Self::UpdateStatus(status) => {
                let rolled_back = status.rolled_back.iter().map(|failure| &failure.reason);
                let check = match &status.check {
                    CheckResult::Failed(why) => Some(why),
                    _ => None,
                };
                let mut reasons = rolled_back.chain(check);
                in_range(reasons.all(|reason| reason.len() <= MAX_REASON_BYTES))
            }
            Self::ClipTaken | Self::Stop => Ok(()),
        }
    }
}

/// From the process that handles untrusted data, so main believes none of it without checking.
#[derive(Serialize, Deserialize)]
pub enum NetworkToMain {
    Listening,
    /// A client passed the key check and has the same version. Only then.
    Connected,
    /// Also sent first when another client takes over.
    Disconnected,
    Input(Input),
    /// The client needs a keyframe.
    KeyframeRequest,
    /// The client wants the screen locked.
    LockHost,
    /// How much video the network carries, up to the client's limit. It starts at
    /// `wr_connect_net::START_KBPS`.
    Bitrate {
        kbps: u32,
    },
    /// The frame has left, so there is room for the next one.
    FrameSent {
        id: u32,
    },
    /// Something copied on the client. The next one comes only after `ClipTaken`.
    Clip(Clip),
    /// There is room for the next `MainToNetwork::Clip`.
    ClipSent,
    Check,
    Retry,
    /// Something for the log.
    Problem(String),
    /// Every second, from the loop that does the work, so that a hang shows.
    Alive,
}

impl Message for NetworkToMain {
    const LIMIT: usize = SMALL_LIMIT;

    fn check(&self) -> Result<(), Error> {
        match self {
            Self::Input(input) => input.check(),
            Self::Bitrate { kbps } => check_target(*kbps),
            Self::Clip(clip) => clip.check(),
            Self::Problem(text) => check_text(text),
            Self::Listening
            | Self::Connected
            | Self::Disconnected
            | Self::KeyframeRequest
            | Self::LockHost
            | Self::FrameSent { .. }
            | Self::ClipSent
            | Self::Check
            | Self::Retry
            | Self::Alive => Ok(()),
        }
    }
}

#[derive(Serialize, Deserialize)]
pub enum MainToAgent {
    /// A client is there. The first frame is a keyframe, and the cursor's shape and place are sent
    /// again.
    Begin {
        bitrate_kbps: u32,
    },
    /// The client is gone. Release every key and button, and forget any `SendNext`.
    End,
    Input(Input),
    /// Make the next frame a keyframe.
    Keyframe,
    Bitrate {
        kbps: u32,
    },
    /// Permission to encode and send one frame, which must carry this ID. Until it comes, the
    /// screen is still watched, so that the frame then shows the newest picture.
    SendNext {
        id: u32,
    },
    /// Release every key and button, and exit.
    Stop,
}

impl Message for MainToAgent {
    const LIMIT: usize = SMALL_LIMIT;

    fn check(&self) -> Result<(), Error> {
        match self {
            Self::Begin { bitrate_kbps: kbps } | Self::Bitrate { kbps } => check_target(*kbps),
            Self::Input(input) => input.check(),
            Self::End | Self::Keyframe | Self::SendNext { .. } | Self::Stop => Ok(()),
        }
    }
}

#[derive(Serialize, Deserialize)]
pub enum AgentToMain {
    Frame(Frame),
    Cursor(Cursor),
    Stats {
        encode_us: u32,
    },
    /// Something for the log.
    Problem(String),
    /// Every second, from the loop that does the work, so that a hang shows.
    Alive,
}

impl Message for AgentToMain {
    const LIMIT: usize = FRAME_LIMIT;

    fn check(&self) -> Result<(), Error> {
        match self {
            Self::Frame(frame) => frame.check(),
            Self::Cursor(cursor) => cursor.check(),
            Self::Stats { encode_us } => in_range(*encode_us <= MAX_STAT_US),
            Self::Problem(text) => check_text(text),
            Self::Alive => Ok(()),
        }
    }
}

#[derive(Serialize, Deserialize)]
pub enum MainToHelper {
    /// A client is there.
    Begin { sound_kbps: u32 },
    /// How much sound to send from now on.
    SoundBitrate { kbps: u32 },
    /// Permission to send one `Clip`, which must carry this ID.
    ClipNext { id: u32 },
    /// Something copied on the client. Answer each one with `ClipTaken`.
    Clip(Clip),
    /// The client is gone.
    End,
    /// Lock the signed-in user's screen.
    Lock,
    /// Exit.
    Stop,
}

impl Message for MainToHelper {
    const LIMIT: usize = SMALL_LIMIT;

    fn check(&self) -> Result<(), Error> {
        match self {
            Self::Begin { sound_kbps: kbps } | Self::SoundBitrate { kbps } => {
                in_range([LOW_KBPS, FULL_KBPS].contains(kbps))
            }
            Self::Clip(clip) => clip.check(),
            Self::ClipNext { .. } | Self::End | Self::Lock | Self::Stop => Ok(()),
        }
    }
}

/// From a process that every other program of the signed-in user can change, so main believes none
/// of it without checking.
#[derive(Serialize, Deserialize)]
pub enum HelperToMain {
    /// What the PC plays, between `Begin` and `End`.
    Sound(Packet),
    /// Something copied here, with the ID of the `ClipNext` that it answers.
    Clip { id: u32, clip: Clip },
    /// The last `MainToHelper::Clip` is done with.
    ClipTaken,
    /// Something for the log.
    Problem(String),
    /// Every second, from the loop that does the work, so that a hang shows.
    Alive,
}

impl Message for HelperToMain {
    const LIMIT: usize = SMALL_LIMIT;

    fn check(&self) -> Result<(), Error> {
        match self {
            Self::Sound(packet) => packet.check(),
            Self::Clip { clip, .. } => clip.check(),
            Self::Problem(text) => check_text(text),
            Self::ClipTaken | Self::Alive => Ok(()),
        }
    }
}

/// One encoded video frame.
#[derive(Serialize, Deserialize)]
pub struct Frame {
    /// The ID of the `SendNext` it answers. The network process numbers the frames of a connection
    /// itself, because some of these never reach it.
    pub id: u32,
    pub keyframe: bool,
    /// When it was captured, in microseconds on this PC's clock.
    pub captured_us: u64,
    #[serde(with = "all_at_once")]
    pub data: Vec<u8>,
}

impl Frame {
    fn check(&self) -> Result<(), Error> {
        in_range((1..=MAX_FRAME_LEN).contains(&self.data.len()))
    }
}

/// Short, and without line ends or other control characters that could fake lines in the log.
fn check_text(text: &str) -> Result<(), Error> {
    in_range(text.len() <= MAX_TEXT && !text.chars().any(char::is_control))
}

/// The key travels as the text it is also stored as, which has a checksum.
mod key_text {
    use super::*;

    pub fn serialize<S: Serializer>(key: &HostKey, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&key.to_text())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<HostKey, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(D::Error::custom)
    }
}

/// Copies the bytes in one go. Serde's own way for a `Vec<u8>` goes byte by byte.
mod all_at_once {
    use super::*;

    pub fn serialize<S: Serializer>(data: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(data)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        struct Bytes;
        impl Visitor<'_> for Bytes {
            type Value = Vec<u8>;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("bytes")
            }

            fn visit_bytes<E>(self, bytes: &[u8]) -> Result<Vec<u8>, E> {
                Ok(bytes.to_vec())
            }
        }
        deserializer.deserialize_bytes(Bytes)
    }
}
