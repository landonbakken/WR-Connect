//! What the PC plays, as packets for the client, while one is connected. It has a thread of its own,
//! because a device's driver can hang.

use std::sync::mpsc::{Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
};
use wr_connect_protocol::handshake::MAX_TEXT;
use wr_connect_protocol::sound::{CHANNELS, PACKET_US, PACKET_VALUES, Packet, RATE};
use wr_connect_sound::{Encoder, Samples};
use wr_connect_update::Outcome;

use super::loopback::Loopback;
use super::pulse::Pulse;
use crate::link::messages::{HelperToMain, MainToHelper};
use crate::video::now_us;

/// How soon to try again after a failure.
const AGAIN_AFTER: Duration = Duration::from_millis(500);
/// How long to wait for Windows, which has something every 10 ms while anything plays.
const WAIT: Duration = Duration::from_millis(20);
/// Without anything from the device for this long, nothing plays.
const NOTHING_FOR_US: u64 = 50_000;
/// Some programs play nothing all the time. After this many packets of it, it is silence too.
const QUIET: u32 = 20;
/// Less than the last bit of a CD.
const QUIETEST: f32 = 1.0 / 65536.0;
const SAY_SILENT_EVERY_US: u64 = 100_000;

/// Until `orders` ends. `tell` must not wait.
pub fn run(orders: Receiver<MainToHelper>, mut tell: impl FnMut(HelperToMain), pulse: Pulse) {
    // A game may keep every processor busy. If this fails, sound only has more gaps then.
    // SAFETY: the handle always means this thread.
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
    loop {
        pulse.rest();
        let Ok(order) = orders.recv() else {
            return;
        };
        pulse.beat();
        let mut order = Some(order);
        while let Some(MainToHelper::Begin { sound_kbps }) = order {
            let mut problem = Problem::default();
            order = match capture(&orders, sound_kbps, &mut problem, &mut tell, &pulse) {
                Ok(next) => next,
                Err(why) => {
                    problem.say(why, &mut tell);
                    None
                }
            };
        }
    }
}

/// The last problem of this client's time, so that one that stays is said once.
#[derive(Default)]
struct Problem(Option<String>);

impl Problem {
    fn say(&mut self, text: String, tell: &mut impl FnMut(HelperToMain)) {
        if self.0.as_ref() != Some(&text) {
            // Main takes one line of limited length.
            let mut line = text.replace(char::is_control, " ");
            line.truncate(line.floor_char_boundary(MAX_TEXT));
            tell(HelperToMain::Problem(line));
            self.0 = Some(text);
        }
    }
}

/// Sends sound until an order ends it, and returns that.
fn capture(
    orders: &Receiver<MainToHelper>,
    kbps: u32,
    problem: &mut Problem,
    tell: &mut impl FnMut(HelperToMain),
    pulse: &Pulse,
) -> Outcome<Option<MainToHelper>> {
    let mut packer = Packer::new(kbps, now_us())?;
    let mut playing: Option<Loopback> = None;
    let mut open_at = Instant::now();
    loop {
        pulse.beat();
        match orders.try_recv() {
            Ok(MainToHelper::SoundBitrate { kbps }) => packer.set_kbps(kbps)?,
            Ok(order) => return Ok(Some(order)),
            Err(TryRecvError::Disconnected) => return Ok(None),
            Err(TryRecvError::Empty) => {}
        }
        let now = Instant::now();
        if playing.is_none() && now >= open_at {
            open_at = now + AGAIN_AFTER;
            // This process plays nothing.
            match Loopback::open(std::process::id()) {
                Ok(open) => playing = Some(open),
                Err(why) => problem.say(why, tell),
            }
        }
        let read = match &playing {
            Some(playing) => playing.read(WAIT, |samples, at_us| {
                packer.add(samples, at_us, now_us(), tell)
            }),
            None => {
                thread::sleep(WAIT);
                Ok(())
            }
        };
        if let Err(why) = read {
            playing = None;
            if let Some(why) = why {
                problem.say(why, tell);
            }
        }
        packer.tick(now_us(), tell);
    }
}

/// Cuts what comes from the device into packets, and notices silence. Every time is passed in.
pub struct Packer {
    encoder: Encoder,
    number: u32,
    /// What is not enough for a packet yet, and when its first sample was played.
    waiting: Vec<f32>,
    start_us: u64,
    /// When the device last gave something. It can be late, above all when Windows has to convert.
    heard_us: u64,
    /// The packets without any sound in a row. From [`QUIET`] on they are not sent.
    quiet: u32,
    said_silent_us: u64,
}

fn length_us(values: usize) -> u64 {
    (values / CHANNELS) as u64 * 1_000_000 / u64::from(RATE)
}

impl Packer {
    pub fn new(kbps: u32, now_us: u64) -> Outcome<Self> {
        Ok(Self {
            encoder: Encoder::new(kbps)?,
            // Grows a little faster than packets can come, so a helper that is started again during a
            // connection goes on with higher numbers than the last one had.
            number: (now_us / (PACKET_US * 9 / 10)) as u32,
            waiting: Vec::new(),
            start_us: now_us,
            heard_us: now_us,
            quiet: QUIET,
            said_silent_us: 0,
        })
    }

    pub fn set_kbps(&mut self, kbps: u32) -> Outcome<()> {
        self.encoder.set_kbps(kbps)
    }

    /// Takes any number of samples, left and right in turn. The first one was played at `at_us`.
    pub fn add(
        &mut self,
        samples: &[f32],
        at_us: u64,
        now_us: u64,
        tell: &mut impl FnMut(HelperToMain),
    ) {
        let expected = self.start_us + length_us(self.waiting.len());
        if at_us.abs_diff(expected) > PACKET_US {
            self.finish(tell);
        }
        // Again each time, because the device's clock runs a little differently.
        self.start_us = at_us.saturating_sub(length_us(self.waiting.len()));
        self.heard_us = now_us;
        self.waiting.extend(samples);
        let waiting = std::mem::take(&mut self.waiting);
        let (packets, rest) = waiting.as_chunks::<PACKET_VALUES>();
        for packet in packets {
            self.packet(packet, tell);
            self.start_us += PACKET_US;
        }
        self.waiting = rest.to_vec();
    }

    /// Call it often, also while nothing comes.
    pub fn tick(&mut self, now_us: u64, tell: &mut impl FnMut(HelperToMain)) {
        if now_us > self.heard_us + NOTHING_FOR_US {
            self.finish(tell);
            self.quiet = QUIET;
        }
        if self.quiet >= QUIET && now_us >= self.said_silent_us + SAY_SILENT_EVERY_US {
            self.said_silent_us = now_us;
            tell(HelperToMain::Sound(Packet {
                number: self.number,
                captured_us: now_us,
                data: None,
            }));
        }
    }

    /// Sends what waits, because nothing follows it directly.
    fn finish(&mut self, tell: &mut impl FnMut(HelperToMain)) {
        if !self.waiting.is_empty() {
            let mut packet = [0.0; PACKET_VALUES];
            packet[..self.waiting.len()].copy_from_slice(&self.waiting);
            self.waiting.clear();
            self.packet(&packet, tell);
        }
    }

    fn packet(&mut self, samples: &Samples, tell: &mut impl FnMut(HelperToMain)) {
        match samples.iter().all(|sample| sample.abs() < QUIETEST) {
            true => self.quiet = (self.quiet + 1).min(QUIET),
            false => self.quiet = 0,
        }
        if self.quiet >= QUIET {
            return;
        }
        // It cannot fail with samples of this length. If it did, the client would hear a gap.
        let data = self.encoder.encode(samples).ok();
        if data.is_some() {
            tell(HelperToMain::Sound(Packet {
                number: self.number,
                captured_us: self.start_us,
                data,
            }));
        }
        self.number = self.number.wrapping_add(1);
    }
}
