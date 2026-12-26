//! The little that must be understood of an H.264 stream: where its units start, and whether
//! each keyframe has the headers that a decoder needs to begin.

use super::sps;
use wr_connect_update::Outcome;

const KEYFRAME: u8 = 5;
const SPS: u8 = 7;
const PPS: u8 = 8;
/// Marks the start of a frame. It is optional.
const DELIMITER: u8 = 9;
/// Padding, which some hardware encoders add until each frame has the size that the bitrate
/// allows. With it Microsoft's decoder shows each picture one late, and a still desktop would
/// use the whole bitrate.
const FILLER: u8 = 12;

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
/// encoders write them only once. It also takes out padding.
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
        if self.sps.is_empty() || self.pps.is_empty() {
            return Err("The encoder gave no headers (SPS and PPS) that can be used.".into());
        }
        let keyframe = units(&frame).any(|unit| kind(unit) == KEYFRAME);
        let mut whole = Vec::with_capacity(frame.len() + 128);
        let mut add = |unit: &[u8]| {
            whole.extend_from_slice(&[0, 0, 0, 1]);
            whole.extend_from_slice(unit);
        };
        if keyframe {
            add(&self.sps);
            add(&self.pps);
        }
        for unit in units(&frame) {
            match kind(unit) {
                DELIMITER | FILLER => {}
                SPS | PPS if keyframe => {}
                SPS => add(&self.sps),
                _ => add(unit),
            }
        }
        Ok((whole, keyframe))
    }

    /// Takes headers from a frame, or ones that the encoder gives apart from the video. An SPS that
    /// cannot be understood is not used: the decoder might wait forever because of it.
    pub fn learn(&mut self, stream: &[u8]) {
        for unit in units(stream) {
            match kind(unit) {
                SPS => self.sps = sps::completed(unit).unwrap_or_default(),
                PPS => self.pps = unit.to_vec(),
                _ => {}
            }
        }
    }
}
