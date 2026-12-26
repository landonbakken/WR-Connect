//! Decides what to play and when. Packets go in as they arrive, and the speakers take samples out
//! at their own pace.
//!
//! A little sound always waits here, so that a packet can come late without a gap. How much is
//! right depends on the connection: it grows as soon as packets come too late, and shrinks slowly.
//! The two computers' clocks never run equally fast, so [`Buffer::speed`] says how much faster or
//! slower to play to keep that amount. Everything is measured in the host's time of the sound, so
//! lost packets and pauses count like any other.
//!
//! What is missing is made up by Opus and fades out, and after 50 ms it is silent. So silence needs
//! no handling of its own.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use wr_connect_protocol::sound::{CHANNELS, PACKET_US, PACKET_VALUES, Packet, RATE};
use wr_connect_sound::{Decoder, Samples};

const PACKET: i64 = PACKET_US as i64;
const HOUR: i64 = 3_600_000_000;
/// How much sound should wait when the speakers ask for more, in microseconds.
const LEAST: i64 = 30_000;
const MOST: i64 = 60_000;
/// With this much more than that, as after the connection or this computer stopped for a moment,
/// the oldest is left out.
const TOO_MUCH: i64 = 30_000;
/// Without a late packet for this long, less may do.
const SHRINK_AFTER: i64 = 30_000_000;
/// How much must always have been left in that time, for 10 ms less to be safe.
const SPARE: i64 = 15_000;
/// Two packets without a lost one between them can be this far off before there was a pause. The
/// host allows the same.
const UNEVEN: i64 = PACKET;
/// This many made-up packets in a row fade to silence.
const FADE: u32 = 5;
/// What waits is averaged over about this time.
const AVERAGE: f64 = 2_000_000.0;
/// How much faster to play for each microsecond too much, and at most. Nobody hears 0.3%.
const CORRECTION: f64 = 0.2e-6;
const MOST_CORRECTION: f64 = 0.003;
/// More than ever waits, unless the speakers stopped asking.
const MOST_PACKETS: usize = 32;

struct Waiting {
    number: u32,
    captured_us: u64,
    data: Vec<u8>,
    arrived: Instant,
}

pub struct Buffer {
    decoder: Decoder,
    /// In the order of their numbers.
    packets: VecDeque<Waiting>,
    /// The number played or given up last, and the host's time of what comes after it.
    last: u32,
    position_us: u64,
    /// Nothing plays, until there is enough to start with.
    idle: bool,
    /// Whether anything ever played.
    started: bool,
    /// The last of the samples taken from a packet, from this value on.
    samples: Samples,
    taken: usize,
    /// How loud the last sample was, so that everything starts and stops without a click.
    gain: f32,
    /// Packets made up in a row, and those of them that are not yet known to replace anything.
    made_up: u32,
    extra: i64,
    /// Whether to make up 10 ms next, so that more waits from then on.
    make_more: bool,
    target: i64,
    average: Option<f64>,
    /// The least that was left after the speakers took theirs, and how much they took since.
    least_left: i64,
    since: i64,
}

fn length_us(values: usize) -> i64 {
    (values / CHANNELS) as i64 * 1_000_000 / i64::from(RATE)
}

/// Positive if `number` comes after `other`, also when they wrapped around in between.
fn after(number: u32, other: u32) -> i32 {
    number.wrapping_sub(other) as i32
}

/// From one time of the host to another, at most an hour, so that no sum of these overflows.
fn between(from_us: u64, to_us: u64) -> i64 {
    (to_us.wrapping_sub(from_us) as i64).clamp(-HOUR, HOUR)
}

impl Buffer {
    pub fn new() -> Result<Self, String> {
        Ok(Self {
            decoder: Decoder::new()?,
            packets: VecDeque::new(),
            last: 0,
            position_us: 0,
            idle: true,
            started: false,
            samples: [0.0; PACKET_VALUES],
            taken: PACKET_VALUES,
            gain: 0.0,
            made_up: FADE,
            extra: 0,
            make_more: false,
            target: LEAST,
            average: None,
            least_left: MOST,
            since: 0,
        })
    }

    pub fn add(&mut self, packet: Packet, now: Instant) {
        // Silence sounds the same as nothing.
        let Some(data) = packet.data else { return };
        if self.started && after(packet.number, self.last) <= 0 {
            // Something was already made up for it. Making up more gets there at once.
            if self.target < MOST {
                self.make_more = true;
                self.grow(PACKET);
            }
            self.start_measuring();
            return;
        }
        let later = |other: &Waiting| after(other.number, packet.number) > 0;
        let place = self.packets.iter().rposition(|other| !later(other));
        let packet = Waiting {
            number: packet.number,
            captured_us: packet.captured_us,
            data,
            arrived: now,
        };
        self.packets.insert(place.map_or(0, |at| at + 1), packet);
        if self.packets.len() > MOST_PACKETS {
            self.packets.pop_front();
        }
    }

    /// Fills all of `out`, with silence if there is nothing to play.
    pub fn take(&mut self, out: &mut [f32], now: Instant) {
        if out.is_empty() {
            return;
        }
        self.measure(length_us(out.len()));
        for value in out {
            if self.taken == PACKET_VALUES {
                self.samples = self.next(now);
                self.taken = 0;
            }
            *value = self.samples[self.taken];
            self.taken += 1;
        }
    }

    /// How fast to play: 1.001 is 0.1% faster than the speakers' clock says.
    pub fn speed(&self) -> f64 {
        let too_much = self.average.map_or(0.0, |us| us - self.target as f64);
        1.0 + (too_much * CORRECTION).clamp(-MOST_CORRECTION, MOST_CORRECTION)
    }

    /// How much sound waits here now.
    pub fn waiting(&self) -> Duration {
        let us = if self.idle { 0 } else { self.waiting_us() };
        Duration::from_micros(us.try_into().unwrap_or(0))
    }

    fn waiting_us(&self) -> i64 {
        self.ahead() + length_us(PACKET_VALUES - self.taken)
    }

    /// The same, without what is left of the last packet.
    fn ahead(&self) -> i64 {
        self.packets.back().map_or(0, |newest| {
            between(self.position_us, newest.captured_us) + PACKET
        })
    }

    /// Looks at how much waits, just before `length` is taken.
    fn measure(&mut self, length: i64) {
        // What is made up for a late packet does not come out of what waits.
        if self.idle || self.extra > 0 {
            return;
        }
        let waiting = self.waiting_us();
        let weight = (length as f64 / AVERAGE).min(1.0);
        let average = self.average.get_or_insert(waiting as f64);
        *average += (waiting as f64 - *average) * weight;
        self.least_left = self.least_left.min(waiting - length);
        self.since += length;
        if self.since >= SHRINK_AFTER {
            if self.least_left >= SPARE {
                self.target = (self.target - PACKET).max(LEAST);
            }
            self.start_measuring();
        }
    }

    fn start_measuring(&mut self) {
        self.least_left = MOST;
        self.since = 0;
    }

    /// A packet came this much too late. Because of what was made up for it, this much more waits.
    fn grow(&mut self, late: i64) {
        self.target = (self.target + late).min(MOST);
        self.average = self.average.map(|us| us + late as f64);
        self.start_measuring();
    }

    fn next(&mut self, now: Instant) -> Samples {
        if self.idle {
            if !self.enough(now) {
                return [0.0; PACKET_VALUES];
            }
            self.start();
        } else if self.ahead() - self.extra * PACKET > self.target + TOO_MUCH {
            return self.catch_up();
        }
        self.follow()
    }

    /// Whether to start with what waits.
    fn enough(&self, now: Instant) -> bool {
        let Some(first) = self.packets.front() else {
            return false;
        };
        let time = now.saturating_duration_since(first.arrived).as_micros() as i64;
        self.length() >= self.target || time >= self.target - PACKET
    }

    fn start(&mut self) {
        if self.started
            && let Some(first) = self.packets.front()
        {
            // If it follows what played last, it was late. After a pause it was not.
            let late = self.extra * PACKET - between(self.position_us, first.captured_us);
            if late > PACKET / 2 {
                self.grow(late);
            }
        }
        self.leave_out();
        self.idle = false;
        self.started = true;
    }

    /// Leaves out the oldest packets until only as much waits as should.
    fn leave_out(&mut self) {
        while self.packets.len() > 1 && self.length() > self.target {
            if let Some(old) = self.packets.pop_front() {
                // Opus needs to have seen what comes before.
                let _ = self.decode(Some(&old.data));
            }
        }
        if let Some(first) = self.packets.front() {
            self.last = first.number.wrapping_sub(1);
            self.position_us = first.captured_us;
        }
        self.extra = 0;
        self.average = None;
    }

    /// From the start of the first packet to the end of the newest one.
    fn length(&self) -> i64 {
        let ends = self.packets.front().zip(self.packets.back());
        ends.map_or(0, |(first, newest)| {
            between(first.captured_us, newest.captured_us) + PACKET
        })
    }

    /// Goes from where it was to where it should be, by fading from one to the other.
    fn catch_up(&mut self) -> Samples {
        let mut mixed = self.follow();
        if self.packets.is_empty() {
            return mixed;
        }
        self.leave_out();
        let to = self.follow();
        for (at, (value, to)) in mixed.iter_mut().zip(to).enumerate() {
            let part = (at / CHANNELS) as f32 / (PACKET_VALUES / CHANNELS) as f32;
            *value += (to - *value) * part;
        }
        mixed
    }

    /// The 10 ms that follow what was played last.
    fn follow(&mut self) -> Samples {
        if std::mem::take(&mut self.make_more) {
            return self.make_up();
        }
        while let Some(first) = self.packets.front() {
            let lost = after(first.number, self.last) > 1;
            let gap = between(self.position_us, first.captured_us);
            if gap <= if lost { PACKET / 2 } else { UNEVEN } {
                break;
            }
            self.position_us = self.position_us.wrapping_add(PACKET_US);
            if lost {
                self.last = self.last.wrapping_add(1);
            }
            if self.extra == 0 {
                return self.make_up();
            }
            // That was already done, while it was not known yet what was missing.
            self.extra -= 1;
        }
        let Some(packet) = self.packets.pop_front() else {
            if self.made_up >= FADE {
                self.idle = true;
            }
            self.extra = (self.extra + 1).min(FADE.into());
            return self.make_up();
        };
        if self.extra > 0 {
            self.grow(self.extra * PACKET);
            self.extra = 0;
        }
        self.last = packet.number;
        self.position_us = packet.captured_us.wrapping_add(PACKET_US);
        self.made_up = 0;
        let samples = self.decode(Some(&packet.data));
        self.fade(samples, 1.0)
    }

    fn make_up(&mut self) -> Samples {
        if self.made_up >= FADE {
            return [0.0; PACKET_VALUES];
        }
        self.made_up += 1;
        let samples = self.decode(None);
        self.fade(samples, 1.0 - self.made_up as f32 / FADE as f32)
    }

    /// A damaged packet is the same as a lost one.
    fn decode(&mut self, data: Option<&[u8]>) -> Samples {
        self.decoder
            .decode(data)
            .or_else(|_| self.decoder.decode(None))
            .unwrap_or([0.0; PACKET_VALUES])
    }

    /// Changes how loud it is little by little, from what it was to `gain`.
    fn fade(&mut self, mut samples: Samples, gain: f32) -> Samples {
        let step = (gain - self.gain) / (PACKET_VALUES / CHANNELS) as f32;
        for (at, value) in samples.iter_mut().enumerate() {
            *value *= self.gain + step * (at / CHANNELS + 1) as f32;
        }
        self.gain = gain;
        samples
    }
}
