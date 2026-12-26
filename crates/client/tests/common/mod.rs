//! A host for tests, made of the real network code and a video of generated pictures.

use std::net::{Ipv4Addr, SocketAddr};

use wr_connect_protocol::handshake::HostKey;
use wr_connect_protocol::video::{Frame, FrameInfo};

/// Any free port on this PC only.
pub const ANY: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST), 0);

/// Made up for the tests.
pub fn key() -> HostKey {
    HostKey::from_random([7; 32])
}

/// Splits H.264 before each access unit delimiter.
pub fn split(video: &[u8]) -> Vec<Vec<u8>> {
    let mut starts: Vec<usize> = (0..video.len())
        .filter(|&at| video[at..].starts_with(&[0, 0, 0, 1, 9]))
        .collect();
    starts.push(video.len());
    let frames = starts.windows(2);
    frames
        .map(|ends| video[ends[0]..ends[1]].to_vec())
        .collect()
}

/// The main part of `decode_clip.bin`: 12 frames of 320x180, with keyframes at 0 and 6.
pub fn clip() -> Vec<Vec<u8>> {
    let mut frames = split(include_bytes!("../decode_clip.bin"));
    frames.truncate(12);
    frames
}

pub fn frame(id: u32, keyframe: bool, captured_us: u64, data: &[u8]) -> Frame {
    Frame {
        info: FrameInfo {
            id,
            keyframe,
            captured_us,
        },
        data: data.to_vec(),
    }
}
