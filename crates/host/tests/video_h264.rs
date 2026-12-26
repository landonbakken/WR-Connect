//! Reading H.264 streams, and matching encoded frames with pictures. No hardware is needed.
#![cfg(windows)]

use std::time::Instant;
use wr_connect_host::video::encode::Inside;
use wr_connect_host::video::h264::{Headers, units};
use wr_connect_host::video::sps::with_colours;

const SPS: [u8; 3] = [0x67, 1, 2];
const PPS: [u8; 2] = [0x68, 3];
const KEY: [u8; 3] = [0x65, 4, 5];
const OTHER: [u8; 2] = [0x41, 6];

fn stream(parts: &[&[u8]]) -> Vec<u8> {
    parts
        .iter()
        .flat_map(|part| [&[0, 0, 0, 1], *part].concat())
        .collect()
}

fn found(stream: &[u8]) -> Vec<&[u8]> {
    units(stream).collect()
}

#[test]
fn units_are_found_after_short_and_long_start_codes() {
    let mixed = [
        0, 0, 1, 0x67, 1, 0, 0, 0, 1, 0x68, 0, 0, 3, 1, 0, 0, 1, 0x65, 9, 0, 0,
    ];
    assert_eq!(
        found(&mixed),
        [&[0x67, 1][..], &[0x68, 0, 0, 3, 1], &[0x65, 9]]
    );
    for nothing in [
        &[][..],
        &[0],
        &[0, 0, 1],
        &[0, 0, 0, 1],
        &[1, 2, 3],
        &[0; 9],
    ] {
        assert!(found(nothing).is_empty());
    }
    assert_eq!(found(&[0, 0, 1, 0, 0, 1, 7]), [&[7][..]]);
}

#[test]
fn random_bytes_never_panic() {
    // A small fixed generator, so that a failure repeats.
    let mut state = 1u32;
    for length in 0..2000 {
        let bytes: Vec<u8> = (0..length % 64)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                // Mostly zeros and ones, to hit start codes.
                (state >> 24) as u8 % 3 * ((state >> 20) as u8 % 2 + 1)
            })
            .collect();
        assert!(units(&bytes).all(|unit| !unit.is_empty()));
        let mut headers = Headers::default();
        headers.learn(&bytes);
        let _ = headers.complete(bytes);
    }
}

#[test]
fn a_keyframe_always_gets_its_headers() {
    let mut headers = Headers::default();
    let whole = stream(&[&SPS, &PPS, &KEY]);
    assert_eq!(headers.complete(whole.clone()), Ok((whole.clone(), true)));
    let other = stream(&[&OTHER]);
    assert_eq!(headers.complete(other.clone()), Ok((other, false)));
    // Later keyframes without headers get the ones from before.
    assert_eq!(headers.complete(stream(&[&KEY])), Ok((whole, true)));
    // They come first, once, and nothing else is lost.
    let info = [0x06, 9];
    assert_eq!(
        headers.complete(stream(&[&[0x09, 0x10], &info, &SPS, &PPS, &KEY, &KEY])),
        Ok((stream(&[&SPS, &PPS, &info, &KEY, &KEY]), true))
    );
}

#[test]
fn headers_can_come_apart_from_the_video() {
    let mut headers = Headers::default();
    assert!(headers.complete(stream(&[&KEY])).is_err());
    headers.learn(&stream(&[&SPS, &PPS]));
    let whole = stream(&[&SPS, &PPS, &KEY]);
    assert_eq!(headers.complete(stream(&[&KEY])), Ok((whole, true)));
}

#[test]
fn a_stream_without_start_codes_is_refused() {
    let with_lengths = [0, 0, 0, 3, 0x65, 4, 5];
    assert!(Headers::default().complete(with_lengths.into()).is_err());
    assert!(Headers::default().complete(Vec::new()).is_err());
}

#[test]
fn frames_are_matched_with_their_pictures() {
    let now = Instant::now();
    let mut inside = Inside::default();
    let first = inside.enter(1000, now);
    let second = inside.enter(17_667, now);
    // The same image again still gets a later time, and so does the next.
    let again = inside.enter(17_667, now);
    let fourth = inside.enter(17_700, now);
    assert!(first < second && second < again && again < fourth);
    // Rounded to another clock.
    assert_eq!(inside.leave(first - 40), Some((1000, now)));
    // The encoder dropped the second one.
    assert_eq!(inside.leave(again + 40), Some((17_667, now)));
    assert_eq!(inside.len(), 1);
    // A time that makes no sense still takes the oldest.
    assert_eq!(inside.leave(i64::MIN), Some((17_700, now)));
    assert_eq!(inside.leave(fourth), None);
    inside.enter(u64::MAX, now);
    inside.enter(u64::MAX, now);
    assert_eq!(inside.leave(i64::MAX), Some((u64::MAX, now)));
    assert!(inside.is_empty());
}

/// From Microsoft's software encoder at 1080p. It says nothing about colours.
const WITHOUT_COLOURS: [u8; 32] = [
    0x67, 0x64, 0x00, 0x2a, 0xac, 0x2b, 0x40, 0x3c, 0x01, 0x13, 0xf2, 0xe0, 0x22, 0x00, 0x00, 0x03,
    0x00, 0x02, 0x00, 0x00, 0x03, 0x00, 0xf0, 0x1b, 0x41, 0x10, 0x8d, 0x40, 0x00, 0x00, 0x00, 0x00,
];

/// From a hardware encoder at 1080p. It says BT.709 limited range.
const WITH_COLOURS: [u8; 35] = [
    0x67, 0x64, 0x04, 0x2a, 0xac, 0xb2, 0x80, 0xf0, 0x04, 0x4f, 0xcb, 0xff, 0x80, 0x00, 0x80, 0x00,
    0xa1, 0x01, 0x01, 0x01, 0x40, 0x00, 0x00, 0x03, 0x00, 0x40, 0x00, 0x00, 0x1e, 0x23, 0xc2, 0x21,
    0x19, 0x60, 0x00,
];

/// The bits as text, with the bytes that prevent start codes taken out.
fn bits(unit: &[u8]) -> String {
    let mut plain: Vec<u8> = Vec::new();
    let mut zeros = 0;
    for &byte in unit {
        if zeros == 2 && byte == 3 {
            zeros = 0;
            continue;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        plain.push(byte);
    }
    let text: String = plain.iter().map(|b| format!("{b:08b}")).collect();
    let end = text.rfind('1').unwrap();
    text[..end].into()
}

/// "Colours are described", then no particular format.
const PRESENT: &str = "1101";

#[test]
fn colours_are_added_and_nothing_else_changes() {
    let old = units(&[&[0, 0, 1], &WITHOUT_COLOURS[..]].concat())
        .next()
        .unwrap()
        .to_vec();
    let new = with_colours(&old).unwrap();
    let signal = format!("{PRESENT}01{}", "00000001".repeat(3));
    let (old, new_bits) = (bits(&old), bits(&new));
    assert_eq!(new_bits.len(), old.len() + signal.len() - 1);
    // The one bit that said "nothing about colours" is replaced by them.
    let at = new_bits.find(&signal).unwrap();
    assert_eq!(new_bits[..at], old[..at]);
    assert_eq!(&old[at..at + 1], "0");
    assert_eq!(new_bits[at + signal.len()..], old[at + 1..]);
    // Doing it again changes nothing.
    assert_eq!(with_colours(&new), None);
    // No start code appeared.
    assert_eq!(units(&[&[0, 0, 1], &new[..]].concat()).count(), 1);
}

#[test]
fn right_colours_are_left_alone_and_wrong_ones_are_replaced() {
    let right = &WITH_COLOURS[..34];
    assert_eq!(with_colours(right), None);
    // Full range instead of limited: the bit after the three of the format.
    let text = bits(right);
    let signal = text.rfind(&format!("01{}", "00000001".repeat(3)));
    let at = signal.unwrap();
    // No protection bytes come before this place, so bits and bytes line up.
    let mut wrong = right.to_vec();
    wrong[at / 8] |= 0x80 >> (at % 8);
    let fixed = bits(&with_colours(&wrong).unwrap());
    assert_eq!(fixed[at..], text[at..]);
    assert_eq!(fixed.len(), text.len());
}

#[test]
fn a_header_without_the_display_part_gets_one() {
    // Baseline, 16 by 16 pixels: 66, no flags, level 10, then the shortest fields.
    let short = "01000010 00000000 00001010 1 1 1 1 010 0 1 1 1 1 0 0";
    let text = short.replace(' ', "");
    let bytes: Vec<u8> = format!("{text}1000000")
        .as_bytes()
        .as_chunks::<8>()
        .0
        .iter()
        .map(|c| u8::from_str_radix(std::str::from_utf8(c).unwrap(), 2).unwrap())
        .collect();
    let new = with_colours(&[&[0x67], &bytes[..]].concat()).unwrap();
    let start = &text[..text.len() - 1];
    let expected = format!(
        "01100111{start}1001{}01{}000000",
        "101",
        "00000001".repeat(3)
    );
    assert_eq!(bits(&new), expected);
}

#[test]
fn a_broken_header_is_left_alone() {
    // Cut off before the part about display.
    for length in 0..12 {
        assert_eq!(with_colours(&WITHOUT_COLOURS[..length]), None, "{length}");
    }
    assert_eq!(with_colours(&[0; 40]), None);
    // Anything else must only not panic.
    for good in [&WITHOUT_COLOURS[..], &WITH_COLOURS] {
        for length in 12..good.len() {
            let _ = with_colours(&good[..length]);
        }
        for at in 0..good.len() * 8 {
            let mut bad = good.to_vec();
            bad[at / 8] ^= 0x80 >> (at % 8);
            let _ = with_colours(&bad);
        }
    }
}
