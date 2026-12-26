//! What comes out of the decoder is what went into the encoder, also when packets are lost.

use std::f32::consts::TAU;

use wr_connect_protocol::sound::{FULL_KBPS, LOW_KBPS, PACKET_VALUES, data_len};
use wr_connect_sound::{Decoder, Encoder, Samples};

/// What the encoder and decoder add together, in samples of each channel.
const DELAY: usize = 120;

/// A different tone on each side.
fn tone(packet: usize) -> Samples {
    std::array::from_fn(|index| {
        let time = (packet * PACKET_VALUES / 2 + index / 2) as f32 / 48_000.0;
        let pitch = [440.0, 1000.0][index % 2];
        (time * pitch * TAU).sin() * 0.3
    })
}

/// How much louder the sound is than what differs from it, in decibels.
fn clean(sent: &[f32], heard: &[f32]) -> f32 {
    let heard = &heard[DELAY * 2..];
    let power = |values: &mut dyn Iterator<Item = f32>| values.map(|v| v * v).sum::<f32>();
    let noise = power(&mut sent.iter().zip(heard).map(|(sent, heard)| sent - heard));
    10.0 * (power(&mut sent[..heard.len()].iter().copied()) / noise).log10()
}

#[test]
fn a_tone_comes_back() {
    for (kbps, least) in [(FULL_KBPS, 30.0), (LOW_KBPS, 15.0)] {
        let mut encoder = Encoder::new(FULL_KBPS).unwrap();
        encoder.set_kbps(kbps).unwrap();
        let mut decoder = Decoder::new().unwrap();
        let (mut sent, mut heard) = (Vec::new(), Vec::new());
        for packet in 0..100 {
            let data = encoder.encode(&tone(packet)).unwrap();
            assert_eq!(data.len(), data_len(kbps));
            sent.extend(tone(packet));
            heard.extend(decoder.decode(Some(&data)).unwrap());
        }
        let clean = clean(&sent[9600..], &heard[9600..]);
        println!("{kbps} kbps: {clean:.1} dB");
        assert!(clean > least, "{kbps} kbps: {clean} dB");
    }
}

#[test]
fn a_lost_packet_is_hidden() {
    let mut encoder = Encoder::new(FULL_KBPS).unwrap();
    let mut decoder = Decoder::new().unwrap();
    let (mut sent, mut heard) = (Vec::new(), Vec::new());
    for packet in 0..60 {
        let data = encoder.encode(&tone(packet)).unwrap();
        sent.extend(tone(packet));
        let arrived = (packet != 50).then_some(&data[..]);
        heard.extend(decoder.decode(arrived).unwrap());
    }
    let lost = 50 * PACKET_VALUES;
    // Nothing at all would be 0 dB.
    let hidden = clean(&sent[lost..lost + 960], &heard[lost..lost + 960 + 240]);
    println!("the lost packet: {hidden:.1} dB");
    assert!(hidden > 6.0, "{hidden} dB");
    let after = clean(&sent[lost + 4800..], &heard[lost + 4800..]);
    assert!(after > 30.0, "{after} dB");
}

#[test]
fn garbage_is_no_panic() {
    let mut decoder = Decoder::new().unwrap();
    let mut random = 1_u32;
    for round in 0..3000 {
        let data: Vec<u8> = (0..1 + round % 160)
            .map(|_| {
                random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (random >> 24) as u8
            })
            .collect();
        if decoder.decode(Some(&data)).is_err() {
            decoder.decode(None).unwrap();
        }
    }
}
