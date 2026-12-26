//! Reading H.264 streams, and matching encoded frames with pictures. No hardware is needed.
#![cfg(windows)]

use std::sync::LazyLock;
use std::time::Instant;
use wr_connect_host::video::encode::Inside;
use wr_connect_host::video::h264::{Headers, units};
use wr_connect_host::video::sps::completed;

/// A real one, as it is sent.
static SPS: LazyLock<Vec<u8>> = LazyLock::new(|| completed(&WITHOUT_COLOURS[..28]).unwrap());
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
fn padding_is_taken_out() {
    let padding = [0x0c, 0xff, 0xff, 0x80];
    let mut headers = Headers::default();
    assert_eq!(
        headers.complete(stream(&[&SPS, &PPS, &KEY, &padding])),
        Ok((stream(&[&SPS, &PPS, &KEY]), true))
    );
    assert_eq!(
        headers.complete(stream(&[&[0x09, 0x30], &OTHER, &padding])),
        Ok((stream(&[&OTHER]), false))
    );
    // New headers between keyframes are not lost.
    assert_eq!(
        headers.complete(stream(&[&PPS, &OTHER])),
        Ok((stream(&[&PPS, &OTHER]), false))
    );
}

#[test]
fn an_sps_is_corrected_wherever_it_comes() {
    let raw = &WITHOUT_COLOURS[..28];
    let mut headers = Headers::default();
    headers.learn(&stream(&[raw, &PPS]));
    let whole = stream(&[&SPS, &PPS, &KEY]);
    assert_eq!(headers.complete(stream(&[&KEY])), Ok((whole.clone(), true)));
    assert_eq!(
        headers.complete(stream(&[raw, &PPS, &KEY])),
        Ok((whole, true))
    );
    assert_eq!(
        headers.complete(stream(&[raw, &OTHER])),
        Ok((stream(&[&SPS, &OTHER]), false))
    );
    // One that cannot be corrected is an error, so that another encoder is used.
    let strange = [0x67, 1, 2];
    assert!(headers.complete(stream(&[&strange, &PPS, &KEY])).is_err());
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

/// The end of the header: the limits are there, motion may leave the picture, two sizes have no
/// limit, the longest motion both ways, no picture is shown later than its place.
const LIMITS: &str = "11110000100000000100001";

/// The opposite of [`bits`].
fn unit(bits: &str) -> Vec<u8> {
    let mut bits = format!("{bits}1");
    while bits.len() % 8 != 0 {
        bits.push('0');
    }
    let mut out: Vec<u8> = Vec::new();
    for byte in bits.as_bytes().chunks(8) {
        let byte = u8::from_str_radix(std::str::from_utf8(byte).unwrap(), 2).unwrap();
        if out.ends_with(&[0, 0]) && byte <= 3 {
            out.push(3);
        }
        out.push(byte);
    }
    out
}

/// The colours as bits: they are described, no particular format, limited range, BT.709.
fn colours() -> String {
    format!("110101{}", "00000001".repeat(3))
}

/// The same as [`WITH_COLOURS`] says them.
fn component_colours() -> String {
    format!("100001{}", "00000001".repeat(3))
}

#[test]
fn colours_and_order_are_added_and_nothing_else_changes() {
    let old = &WITHOUT_COLOURS[..28];
    let new = completed(old).unwrap();
    let (old_bits, new_bits) = (bits(old), bits(&new));
    // The one bit that said "nothing about colours" is replaced by them.
    let at = new_bits.find(&colours()).unwrap();
    assert_eq!(new_bits[..at], old_bits[..at]);
    assert_eq!(&old_bits[at..at + 1], "0");
    // One picture is kept, because one is referred to.
    let kept = "010";
    let rest = new_bits[at + colours().len()..].strip_suffix(&format!("{LIMITS}{kept}"));
    assert!(old_bits[at + 1..].starts_with(rest.unwrap()));
    // Doing it again changes nothing.
    assert_eq!(completed(&new), Some(new.clone()));
    // No start code appeared.
    assert_eq!(units(&[&[0, 0, 1], &new[..]].concat()).count(), 1);
}

#[test]
fn right_colours_do_not_keep_the_order_from_being_added() {
    let right = &WITH_COLOURS[..34];
    // It says "component video", which decoders ignore, where "no particular format" is written.
    let text = bits(right).replacen(&component_colours(), &colours(), 1);
    let new = bits(&completed(right).unwrap());
    // Four pictures are referred to.
    let kept = "00101";
    let same = new.strip_suffix(&format!("{LIMITS}{kept}")).unwrap();
    assert!(text.starts_with(same) && same.contains(&colours()));
    // An encoder that leaves the limits out ends with a zero in their place.
    let without = completed(&unit(&format!("{same}0"))).unwrap();
    assert_eq!(bits(&without), new);
}

#[test]
fn a_promise_of_late_pictures_is_replaced() {
    let right = bits(&completed(&WITH_COLOURS[..34]).unwrap());
    let kept = "00101";
    let same = right.strip_suffix(&format!("{LIMITS}{kept}")).unwrap();
    // The same limits, but one or two pictures are shown later.
    let start = LIMITS.strip_suffix('1').unwrap();
    for late in ["010", "011"] {
        let wrong = unit(&format!("{same}{start}{late}{kept}"));
        assert_eq!(bits(&completed(&wrong).unwrap()), right, "{late}");
    }
}

#[test]
fn wrong_colours_are_replaced() {
    let right = &WITH_COLOURS[..34];
    // Full range instead of limited: the bit after the format.
    let at = bits(right).find(&component_colours()).unwrap() + 4;
    // No protection bytes come before this place, so bits and bytes line up.
    let mut wrong = right.to_vec();
    wrong[at / 8] |= 0x80 >> (at % 8);
    assert_ne!(wrong, right);
    assert_eq!(completed(&wrong), completed(right));
}

#[test]
fn a_description_of_buffering_is_kept() {
    // The last bits before the limits: no buffering twice, no picture structure.
    let new = bits(&completed(&WITH_COLOURS[..34]).unwrap());
    let same = new.strip_suffix(&format!("{LIMITS}00101")).unwrap();
    let start = same.strip_suffix("000").unwrap();
    // One buffer of the first kind, with made-up sizes.
    let buffering = format!("1 1 00010010 010 011 1 {} 0 1 0", "10110".repeat(4));
    let with = format!("{start}{}", buffering.replace(' ', ""));
    let done = completed(&unit(&format!("{with}0"))).unwrap();
    assert_eq!(bits(&done), format!("{with}{LIMITS}00101"));
}

#[test]
fn a_header_without_the_display_part_gets_one() {
    // Baseline, 16 by 16 pixels: 66, no flags, level 10, then the shortest fields.
    let short = "01000010 00000000 00001010 1 1 1 1 010 0 1 1 1 1 0 0";
    let text = short.replace(' ', "");
    let new = completed(&unit(&format!("01100111{text}"))).unwrap();
    let start = &text[..text.len() - 1];
    // Display part, no pixel shape or overscan. One picture is referred to.
    let expected = format!("01100111{start}100{}00000{LIMITS}010", colours());
    assert_eq!(bits(&new), expected);
}

#[test]
fn a_broken_header_is_refused() {
    // Cut off before the part about display.
    for length in 0..12 {
        assert_eq!(completed(&WITHOUT_COLOURS[..length]), None, "{length}");
    }
    assert_eq!(completed(&[0; 40]), None);
    // Anything else must only not panic.
    for good in [&WITHOUT_COLOURS[..], &WITH_COLOURS] {
        for length in 12..good.len() {
            let _ = completed(&good[..length]);
        }
        for at in 0..good.len() * 8 {
            let mut bad = good.to_vec();
            bad[at / 8] ^= 0x80 >> (at % 8);
            let _ = completed(&bad);
        }
    }
}
