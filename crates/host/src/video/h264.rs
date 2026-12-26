//! The little that must be understood of an H.264 stream: where its units start, and whether
//! each keyframe has the headers that a decoder needs to begin.

use super::sps;
use wr_connect_update::Outcome;

const KEYFRAME: u8 = 5;
const SPS: u8 = 7;
const PPS: u8 = 8;
/// Marks the start of a frame. It is optional.
const DELIMITER: u8 = 9;

/// The units (NALs) of an Annex B stream, without their start codes. None of them is empty.
pub fn units(stream: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut rest = after_start_code(stream);
    std::iter::from_fn(move || {
        let from = rest?;
        let end = from.windows(3).position(|w| w == [0, 0, 1]);
        rest = end.map(|end| &from[end + 3..]);
        let mut unit = &from[..end.unwrap_or(from.len())];
        // A longer start code, or padding. A unit itself never ends in zero.
        while let [shorter @ .., 0] = unit {
            unit = shorter;
        }
        Some(unit)
    })
    .filter(|unit| !unit.is_empty())
}

fn after_start_code(stream: &[u8]) -> Option<&[u8]> {
    let at = stream.windows(3).position(|w| w == [0, 0, 1])?;
    Some(&stream[at + 3..])
}

fn kind(unit: &[u8]) -> u8 {
    unit.first().map_or(0, |first| first & 0x1f)
}

/// Remembers the headers (SPS and PPS) and makes sure that every keyframe starts with them. Some
/// encoders write them only once.
#[derive(Default)]
pub struct Headers {
    sps: Vec<u8>,
    pps: Vec<u8>,
}

impl Headers {
    /// Takes one encoded frame. Returns it ready to send, and whether it is a keyframe.
    pub fn complete(&mut self, frame: Vec<u8>) -> Outcome<(Vec<u8>, bool)> {
        if !frame.starts_with(&[0, 0, 1]) && !frame.starts_with(&[0, 0, 0, 1]) {
            return Err("The encoder's output is not H.264 with start codes.".into());
        }
        self.learn(&frame);
        if !units(&frame).any(|unit| kind(unit) == KEYFRAME) {
            return Ok((frame, false));
        }
        if self.sps.is_empty() || self.pps.is_empty() {
            return Err("The encoder gave a keyframe without the headers it needs.".into());
        }
        let others = units(&frame).filter(|unit| !matches!(kind(unit), SPS | PPS | DELIMITER));
        let mut whole = Vec::with_capacity(frame.len() + 128);
        for unit in [&self.sps[..], &self.pps].into_iter().chain(others) {
            whole.extend_from_slice(&[0, 0, 0, 1]);
            whole.extend_from_slice(unit);
        }
        Ok((whole, true))
    }

    /// Takes headers from a frame, or ones that the encoder gives apart from the video.
    pub fn learn(&mut self, stream: &[u8]) {
        for unit in units(stream) {
            match kind(unit) {
                SPS => self.sps = sps::with_colours(unit).unwrap_or_else(|| unit.to_vec()),
                PPS => self.pps = unit.to_vec(),
                _ => {}
            }
        }
    }
}
