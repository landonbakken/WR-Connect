//! Sound from the user helper to the network process: how it is cut into packets, what counts as
//! silence, and what main lets through.
#![cfg(windows)]

use std::f32::consts::TAU;
use std::net::UdpSocket;
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread::{park, spawn};
use std::time::{Duration, Instant};

use wr_connect_host::link::messages::{HelperToMain, MainToHelper, MainToNetwork, NetworkToMain};
use wr_connect_host::link::pair;
use wr_connect_host::roles::helper;
use wr_connect_host::roles::helper::sound::Packer;
use wr_connect_host::roles::log::Log;
use wr_connect_host::roles::main_loop::*;
use wr_connect_host::roles::running::{Programs, Roles};
use wr_connect_host::roles::start::Mode;
use wr_connect_host::roles::watch::SharedKey;
use wr_connect_protocol::handshake::HostKey;
use wr_connect_protocol::sound::{FULL_KBPS, LOW_KBPS, PACKET_VALUES, Packet, data_len};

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

    fn tick(&mut self, at_ms: u64) {
        let at_us = START_US + at_ms * 1000;
        self.packer
            .tick(at_us, &mut |m| Self::note(&mut self.out, m));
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

#[test]
fn nothing_from_the_device_is_silence() {
    let mut cut = Cut::new();
    cut.tick(0);
    cut.tick(50);
    cut.tick(100);
    assert_eq!(cut.take(), [(1000, 0, false), (1000, 100, false)]);
    cut.add(150, 15, 0.5);
    cut.tick(215);
    assert_eq!(cut.take(), [(1000, 150, true)]);
    // The rest of the sound goes out first.
    cut.tick(216);
    assert_eq!(cut.take(), [(1001, 160, true), (1002, 216, false)]);
    cut.tick(300);
    assert_eq!(cut.take(), []);
    cut.add(310, 10, 0.5);
    assert_eq!(cut.take(), [(1002, 310, true)]);
}

#[test]
fn a_program_that_plays_nothing_is_silence_too() {
    let mut cut = Cut::new();
    cut.add(0, 10, 0.5);
    for at in 1..100 {
        cut.add(at * 10, 10, 0.0);
        cut.tick(at * 10 + 10);
    }
    let packets = cut.take();
    let sounds = packets.iter().filter(|(_, _, sound)| *sound).count();
    assert_eq!(sounds, 20);
    assert_eq!(packets[20..].len(), 8);
    assert!(packets[20..].iter().all(|(n, _, s)| *n == 1020 && !s));
    // Something quiet is still sound.
    cut.add(1000, 10, 0.001);
    assert_eq!(cut.take(), [(1020, 1000, true)]);
}

fn packet(number: u32) -> Packet {
    Packet {
        number,
        captured_us: 1,
        data: Some(vec![0; data_len(FULL_KBPS)]),
    }
}

#[test]
fn a_device_that_hangs_does_not_hold_up_the_helper() {
    let (mut to_helper, from_main) = pair().unwrap();
    let (to_main, mut from_helper) = pair().unwrap();
    let work = spawn(move || {
        let sound = |orders: mpsc::Receiver<_>, mut say: helper::Say, _| {
            assert!(matches!(
                orders.recv(),
                Ok(MainToHelper::Begin { sound_kbps: 128 })
            ));
            // More than can wait, and it does not wait for that.
            for number in 0..1000 {
                say(HelperToMain::Sound(packet(number)));
            }
            loop {
                park();
            }
        };
        helper::serve(from_main, to_main, sound, |_, _, _| {})
    });
    let sound_kbps = FULL_KBPS;
    to_helper.send(&MainToHelper::Begin { sound_kbps }).unwrap();
    let (mut alive, mut sounds) = (0, 0);
    while alive < 3 {
        match from_helper.next_message().unwrap().unwrap() {
            HelperToMain::Alive => alive += 1,
            HelperToMain::Sound(_) => sounds += 1,
            HelperToMain::Problem(why) => panic!("{why}"),
            HelperToMain::Clip { .. } | HelperToMain::ClipTaken => panic!("nothing was copied"),
        }
    }
    assert!(sounds > 0);
    to_helper.send(&MainToHelper::Stop).unwrap();
    work.join().unwrap().unwrap();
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

#[test]
fn main_tells_the_helper_how_much_and_tells_a_new_one_too() {
    let mut main = Main::new();
    main.network(NetworkToMain::Connected);
    let bitrate = |kbps| NetworkToMain::Bitrate { kbps };
    assert!(main.network(bitrate(3_000)).is_empty());
    assert_eq!(main.network(bitrate(500)), [LOW_KBPS.to_string()]);
    assert!(main.network(bitrate(600)).is_empty());
    let why = "it crashed".into();
    main.event(Event::Ended { run: 3, why });
    main.1 += FIRST_WAIT;
    assert_eq!(main.event(Event::Tick), ["start 4", "begin 48"]);
    assert_eq!(main.network(bitrate(2_000)), [FULL_KBPS.to_string()]);
}

/// Far more than the queue of a role holds, which would otherwise count as a role that hangs.
#[test]
fn sound_does_not_pile_up_in_front_of_the_network_process() {
    let none = PathBuf::from("none.exe");
    let programs = Programs {
        network: env!("CARGO_BIN_EXE_wr-connect-host").into(),
        agent: none.clone(),
        helper: none,
    };
    let key = SharedKey::default();
    assert!(key.set(HostKey::from_random([5; 32])).is_ok());
    // Nobody takes the events, so in the end the process waits too.
    let (tell, events) = mpsc::sync_channel(1);
    let (log, _) = Log::new(|_| ()).unwrap();
    let mut roles = Roles::new(Mode::Console, programs, key, &tell, log).unwrap();
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let address = socket.local_addr().unwrap();
    drop(socket);
    roles.perform(Action::StartNetwork { run: 1, address });
    for number in 0..100_000 {
        let action = Action::ToNetwork(MainToNetwork::Sound(packet(number)));
        assert!(roles.perform(action).is_none());
    }
    roles.perform(Action::Kill { run: 1 });
    drop(events);
    roles.finish(20 * SECOND);
}

#[test]
fn what_the_helper_may_not_say() {
    use wr_connect_protocol::framing::{decode, encode};
    let long = Packet {
        data: Some(vec![0; data_len(FULL_KBPS) + 1]),
        ..packet(1)
    };
    assert!(encode(&HelperToMain::Sound(long)).is_err());
    assert!(encode(&HelperToMain::Problem("a\nb".into())).is_err());
    assert!(encode(&MainToHelper::SoundBitrate { kbps: 64 }).is_err());
    let good = encode(&HelperToMain::Sound(packet(1))).unwrap();
    assert!(decode::<HelperToMain>(&good[4..]).is_ok());
    assert!(decode::<HelperToMain>(&good[4..good.len() - 1]).is_err());
    assert_eq!(PACKET_VALUES, 960);
}
