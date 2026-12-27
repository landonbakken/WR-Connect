//! What is played and when, with a pretend clock, a pretend network and pretend speakers. Nothing
//! is really played.

use std::f32::consts::TAU;
use std::ops::Range;
use std::time::{Duration, Instant};

use wr_connect_client::sound_buffer::Buffer;
use wr_connect_protocol::sound::{CHANNELS, PACKET_US, PACKET_VALUES, Packet, RATE};
use wr_connect_sound::Encoder;

/// From the host's capture to the arrival, at best.
const TRAVEL_US: u64 = 20_000;
const LOUDEST: f32 = 0.25;

/// A steady tone, which is quiet between two sounds.
fn tone(packets: usize) -> Vec<Vec<u8>> {
    let mut encoder = Encoder::new(128).unwrap();
    let encode = |packet: usize| {
        let mut samples = [0.0; PACKET_VALUES];
        for (at, value) in samples.iter_mut().enumerate() {
            let time = (packet * PACKET_VALUES + at) / CHANNELS;
            *value = (time as f32 * 400.0 * TAU / RATE as f32).sin() * LOUDEST;
        }
        encoder.encode(&samples).unwrap()
    };
    (0..packets).map(encode).collect()
}

struct Simulation {
    buffer: Buffer,
    start: Instant,
    /// What is on its way: when it arrives, and the packet.
    coming: Vec<(u64, Packet)>,
    now_us: u64,
    /// How much longer than 10 ms the speakers take for 10 ms.
    slower: f64,
    /// Parts of a sample that SDL would keep for the next time.
    rest: f64,
    /// The left side of everything played, and how much waited each 10 ms.
    played: Vec<f32>,
    waited: Vec<f64>,
}

impl Simulation {
    fn new() -> Self {
        Self {
            buffer: Buffer::new().unwrap(),
            start: Instant::now(),
            coming: Vec::new(),
            now_us: 5_000,
            slower: 1.0,
            rest: 0.0,
            played: Vec::new(),
            waited: Vec::new(),
        }
    }

    /// A packet for each of `data`, captured one after the other from `captured_us` on, with
    /// numbers from `number` on. `late` says how much later than at best each arrives, or `None`
    /// if it never does.
    fn send(
        &mut self,
        data: &[Vec<u8>],
        captured_us: u64,
        number: u32,
        late: impl Fn(usize) -> Option<u64>,
    ) {
        for (at, data) in data.iter().enumerate() {
            let captured_us = captured_us + at as u64 * PACKET_US;
            let packet = Packet {
                number: number.wrapping_add(at as u32),
                captured_us,
                data: Some(data.clone()),
            };
            if let Some(late) = late(at) {
                self.coming.push((captured_us + TRAVEL_US + late, packet));
            }
        }
        self.coming.sort_by_key(|(arrives, _)| *arrives);
    }

    fn run_until(&mut self, end_us: u64) {
        let step = (PACKET_US as f64 * self.slower) as u64;
        while self.now_us < end_us {
            let due = self.coming.partition_point(|(at, _)| *at <= self.now_us);
            for (at, packet) in self.coming.drain(..due) {
                self.buffer
                    .add(packet, self.start + Duration::from_micros(at));
            }
            self.waited
                .push(self.buffer.waiting().as_secs_f64() * 1000.0);
            let wanted = (PACKET_VALUES / CHANNELS) as f64 * self.buffer.speed() + self.rest;
            self.rest = wanted.fract();
            let mut out = vec![0.0; wanted as usize * CHANNELS];
            self.buffer
                .take(&mut out, self.start + Duration::from_micros(self.now_us));
            self.played.extend(out.chunks(CHANNELS).map(|both| both[0]));
            self.now_us += step;
        }
    }

    /// The least and most that waited in this part of the time, in ms.
    fn waited(&self, part: Range<usize>) -> (f64, f64) {
        let part = &self.waited[part];
        let least = part.iter().copied().fold(f64::MAX, f64::min);
        (least, part.iter().copied().fold(0.0, f64::max))
    }

    /// The loudest sample of each 10 ms.
    fn loudness(&self) -> Vec<f32> {
        let loudest = |part: &[f32; PACKET_VALUES / CHANNELS]| {
            part.iter().fold(0.0, |a: f32, b| a.max(b.abs()))
        };
        let (parts, _) = self.played.as_chunks();
        parts.iter().map(loudest).collect()
    }

    /// The tone itself never changes by more than 0.014 from one sample to the next.
    fn assert_no_click(&self) {
        let jump = |two: &[f32]| (two[1] - two[0]).abs();
        let most = self.played.windows(2).map(jump).fold(0.0, f32::max);
        assert!(most < 0.03, "a jump of {most}");
    }
}

#[test]
fn steady_sound_plays_whole_after_a_short_wait() {
    let mut test = Simulation::new();
    test.send(&tone(500), 0, 7, |_| Some(0));
    test.run_until(5_000_000);
    let loud = test.loudness();
    let first = loud.iter().position(|loud| *loud > 0.05).unwrap();
    assert!((3..=6).contains(&first), "{first}");
    assert!(loud[first + 1..].iter().all(|loud| *loud > 0.2));
    let (least, most) = test.waited(100..499);
    assert!(least >= 20.0 && most <= 40.0, "{least} to {most}");
    test.assert_no_click();
}

#[test]
fn lost_packets_are_hidden_and_take_no_extra_time() {
    let mut test = Simulation::new();
    test.send(&tone(1000), 0, 0, |at| (at % 20 != 10).then_some(0));
    test.run_until(9_900_000);
    assert!(test.loudness()[10..].iter().all(|loud| *loud > 0.1));
    let (least, most) = test.waited(100..900);
    assert!(least >= 10.0 && most <= 45.0, "{least} to {most}");
    test.assert_no_click();
}

#[test]
fn after_an_outage_it_does_not_play_old_sound() {
    for arrives_later in [true, false] {
        let mut test = Simulation::new();
        // Nothing comes for 300 ms, and then all of it at once, or it is lost.
        test.send(&tone(1000), 0, 0, |at| match at {
            200..230 if arrives_later => Some((230 - at as u64) * PACKET_US),
            200..230 => None,
            _ => Some(0),
        });
        test.run_until(9_900_000);
        let loud = test.loudness();
        assert!(loud[212..230].iter().all(|loud| *loud == 0.0));
        assert!(loud[242..].iter().all(|loud| *loud > 0.1));
        let (_, most) = test.waited(240..989);
        assert!(most <= 75.0, "{most}");
        test.assert_no_click();
    }
}

// Real clocks differ much less than this. In 10 minutes it is 180 ms.
