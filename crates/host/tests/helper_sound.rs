//! Sound from the user helper to the network process: how it is cut into packets, what counts as
//! silence, and what main lets through.
#![cfg(windows)]

use std::f32::consts::TAU;
use std::time::{Duration, Instant};

use wr_connect_host::link::messages::{HelperToMain, MainToHelper, MainToNetwork, NetworkToMain};
use wr_connect_host::roles::helper::sound::Packer;
use wr_connect_host::roles::main_loop::*;
use wr_connect_protocol::sound::{FULL_KBPS, Packet, data_len};

const SECOND: Duration = Duration::from_secs(1);
const START_US: u64 = 9_000_000;

/// A packer whose packets are noted as (number, time, has sound).
struct Cut {
    packer: Packer,
    out: Vec<(u32, u64, bool)>,
}

impl Cut {
    fn new() -> Self {
        Self {
            packer: Packer::new(FULL_KBPS, START_US).unwrap(),
            out: Vec::new(),
        }
    }

    fn note(out: &mut Vec<(u32, u64, bool)>, message: HelperToMain) {
        let HelperToMain::Sound(packet) = message else {
            panic!("not sound");
        };
        assert!(packet.check().is_ok());
        out.push((packet.number, packet.captured_us, packet.data.is_some()));
    }

    /// `ms` of sound, or of a program that plays nothing.
    fn add(&mut self, at_ms: u64, ms: usize, loud: f32) {
        let samples: Vec<f32> = (0..ms * 96)
            .map(|index| ((index / 2) as f32 / 48.0 * TAU).cos() * loud)
            .collect();
        let at_us = START_US + at_ms * 1000;
        self.packer
            .add(&samples, at_us, at_us + ms as u64 * 1000, &mut |m| {
                Self::note(&mut self.out, m)
            });
    }

    /// The times in milliseconds.
    fn take(&mut self) -> Vec<(u32, u64, bool)> {
        let out = std::mem::take(&mut self.out).into_iter();
        out.map(|(number, at, sound)| (number, (at - START_US) / 1000, sound))
            .collect()
    }
}

#[test]
fn packets_are_10_ms_whatever_the_device_gives() {
    let mut cut = Cut::new();
    // The time decides the first number.
    assert_eq!(START_US / 9_000, 1000);
    cut.add(0, 7, 0.5);
    assert_eq!(cut.take(), []);
    cut.add(7, 25, 0.5);
    assert_eq!(
        cut.take(),
        [(1000, 0, true), (1001, 10, true), (1002, 20, true)]
    );
    // The device's clock is a little behind.
    cut.add(31, 9, 0.5);
    assert_eq!(cut.take(), [(1003, 29, true)]);
    // It missed something, so the rest does not belong together with this.
    cut.add(60, 10, 0.5);
    assert_eq!(cut.take(), [(1004, 39, true), (1005, 60, true)]);
}

fn packet(number: u32) -> Packet {
    Packet {
        number,
        captured_us: 1,
        data: Some(vec![0; data_len(FULL_KBPS)]),
    }
}

/// Main with the network process as 1, the agent as 2 and the helper as 3.
struct Main(MainLoop, Instant);

impl Main {
    fn new() -> Self {
        let now = Instant::now();
        let mut main = Self(MainLoop::new(now), now);
        main.event(Event::Address(Some(([100, 64, 0, 1], 1000).into())));
        main.event(Event::Console(Some(7)));
        main.event(Event::User(Some(7)));
        main
    }

    /// What it does about sound.
    fn event(&mut self, event: Event) -> Vec<String> {
        let actions = self.0.handle(event, self.1).into_iter();
        actions
            .filter_map(|action| match action {
                Action::ToNetwork(MainToNetwork::Sound(packet)) => {
                    Some(format!("sound {}", packet.number))
                }
                Action::StartHelper { run, .. } => Some(format!("start {run}")),
                Action::ToHelper(MainToHelper::Begin { sound_kbps }) => {
                    Some(format!("begin {sound_kbps}"))
                }
                Action::ToHelper(MainToHelper::SoundBitrate { kbps }) => Some(format!("{kbps}")),
                Action::ToHelper(MainToHelper::End) => Some("end".into()),
                _ => None,
            })
            .collect()
    }

    fn network(&mut self, message: NetworkToMain) -> Vec<String> {
        self.event(Event::Network { run: 1, message })
    }

    fn sound(&mut self, number: u32) -> Vec<String> {
        let message = HelperToMain::Sound(packet(number));
        self.event(Event::Helper { run: 3, message })
    }
}

#[test]
fn main_passes_sound_on_only_to_a_client_and_no_more_than_there_can_be() {
    let mut main = Main::new();
    assert!(main.sound(1).is_empty());
    assert_eq!(main.network(NetworkToMain::Connected), ["begin 128"]);
    let passed = (0..1000).filter(|number| !main.sound(*number).is_empty());
    assert_eq!(passed.count(), MOST_SOUND as usize);
    main.1 += SECOND;
    assert_eq!(main.sound(7), ["sound 7"]);
    assert_eq!(main.network(NetworkToMain::Disconnected), ["end"]);
    assert!(main.sound(8).is_empty());
}
