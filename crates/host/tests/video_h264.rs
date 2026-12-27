//! Reading H.264 streams, and matching encoded frames with pictures. No hardware is needed.
#![cfg(windows)]

use std::sync::LazyLock;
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

/// From Microsoft's software encoder at 1080p. It says nothing about colours.
const WITHOUT_COLOURS: [u8; 32] = [
    0x67, 0x64, 0x00, 0x2a, 0xac, 0x2b, 0x40, 0x3c, 0x01, 0x13, 0xf2, 0xe0, 0x22, 0x00, 0x00, 0x03,
    0x00, 0x02, 0x00, 0x00, 0x03, 0x00, 0xf0, 0x1b, 0x41, 0x10, 0x8d, 0x40, 0x00, 0x00, 0x00, 0x00,
];
