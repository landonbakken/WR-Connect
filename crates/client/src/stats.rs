//! Statistics about the video. Nothing here says what is on the screen, what is typed or who is
//! connected, so all of it may be logged.

use std::fmt;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use wr_connect_protocol::video::Frame;

/// The fastest frame is forgotten after one to two of these, because the two clocks drift apart,
/// typically by a few milliseconds a minute.
const FORGET_AFTER: Duration = Duration::from_secs(60);

/// Estimates how long ago the host captured a picture.
///
/// The clocks of two computers differ by an unknown amount, so the times cannot simply be
/// subtracted. Instead the fastest recent frame is taken to have needed only the least that is
/// known of that time: encoding and half a round trip. Every other frame is compared with that
/// one. So growing delay shows, but a delay that every frame has had for minutes shows only as far
/// as it is in what is known.
#[derive(Default)]
pub struct Delay {
    /// Since `since`, and in the time before that.
    fastest: Option<Fastest>,
    fastest_before: Option<Fastest>,
    since: Duration,
}

/// The smallest of each, in microseconds. What is known is an average that comes up to a second
/// late, so it says little about one frame. Taking it from the same frame would let one second of
/// slow encoding spoil the clocks for minutes.
#[derive(Clone, Copy)]
struct Fastest {
    /// From the capture on one clock to the arrival on the other.
    travel: i128,
    known: i128,
}

impl Fastest {
    fn min(self, other: Self) -> Self {
        Self {
            travel: self.travel.min(other.travel),
            known: self.known.min(other.known),
        }
    }
}

impl Delay {
    /// `captured` is on the host's clock. `arrived` and `done` are on this computer's. `known` is
    /// the time to encode and half a round trip.
    pub fn add(
        &mut self,
        captured: Duration,
        arrived: Duration,
        done: Duration,
        known: Duration,
    ) -> Duration {
        let us = |time: Duration| time.as_micros() as i128;
        if arrived.saturating_sub(self.since) > FORGET_AFTER {
            self.fastest_before = self.fastest.take();
            self.since = arrived;
        }
        let this = Fastest {
            travel: us(arrived) - us(captured),
            known: us(known),
        };
        let fastest = self.fastest.map_or(this, |fastest| fastest.min(this));
        self.fastest = Some(fastest);
        let fastest = self.fastest_before.map_or(fastest, |old| old.min(fastest));
        let delay = us(done) - us(captured) - fastest.travel + fastest.known;
        Duration::from_micros(delay.try_into().unwrap_or(0))
    }
}

#[derive(Default)]
struct Sum {
    count: u32,
    total: Duration,
    longest: Duration,
}

impl Sum {
    fn add(&mut self, time: Duration) {
        self.count += 1;
        self.total += time;
        self.longest = self.longest.max(time);
    }

    fn average(&self) -> Option<Duration> {
        self.total.checked_div(self.count)
    }
}

struct Counts {
    since: Instant,
    shown_before: u64,
    /// Every frame that the host sent, from the newest one's ID.
    sent: u64,
    bytes: u64,
    decoding: Sum,
    delays: Sum,
    delay: Delay,
    round_trip: Duration,
    encoding: Option<Duration>,
    target_kbps: Option<u32>,
    size: Option<(u32, u32)>,
}

/// Counts what the threads of a session do.
pub struct Stats {
    start: Instant,
    counts: Mutex<Counts>,
}

impl Stats {
    pub fn new(now: Instant) -> Self {
        Self {
            start: now,
            counts: Mutex::new(Counts {
                since: now,
                shown_before: 0,
                sent: 0,
                bytes: 0,
                decoding: Sum::default(),
                delays: Sum::default(),
                delay: Delay::default(),
                round_trip: Duration::ZERO,
                encoding: None,
                target_kbps: None,
                size: None,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Counts> {
        self.counts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn arrived(&self, frame: &Frame) {
        let mut counts = self.lock();
        counts.sent = u64::from(frame.info.id) + 1;
        counts.bytes += frame.data.len() as u64;
    }

    /// A frame arrived, was decoded and was handed to the window at these times.
    pub fn decoded(&self, captured_us: u64, arrived: Instant, decoded: Instant, done: Instant) {
        let mut counts = self.lock();
        counts.decoding.add(decoded - arrived);
        // The host tells it within a second. Counting it as nothing would spoil what follows.
        let Some(encoding) = counts.encoding else {
            return;
        };
        let known = encoding + counts.round_trip / 2;
        let delay = counts.delay.add(
            Duration::from_micros(captured_us),
            arrived - self.start,
            done - self.start,
            known,
        );
        counts.delays.add(delay);
    }

    pub fn encoding(&self, time: Duration) {
        self.lock().encoding = Some(time);
    }

    pub fn target(&self, kbps: u32) {
        self.lock().target_kbps = Some(kbps);
    }

    /// Of the newest picture.
    pub fn size(&self, width: u32, height: u32) {
        self.lock().size = Some((width, height));
    }

    pub fn round_trip(&self, time: Duration) {
        self.lock().round_trip = time;
    }

    /// What happened since the last report. `shown` is how many pictures were shown in total.
    pub fn report(&self, now: Instant, shown: u64) -> Report {
        let mut counts = self.lock();
        let decoding = std::mem::take(&mut counts.decoding);
        let delays = std::mem::take(&mut counts.delays);
        Report {
            time: now - std::mem::replace(&mut counts.since, now),
            shown: shown - std::mem::replace(&mut counts.shown_before, shown),
            bytes: std::mem::take(&mut counts.bytes),
            target_kbps: counts.target_kbps,
            size: counts.size,
            round_trip: counts.round_trip,
            decoding: decoding.average(),
            encoding: counts.encoding,
            delay: delays.average().map(|average| (average, delays.longest)),
            skipped: counts.sent.saturating_sub(shown),
        }
    }
}

/// What to show or log. The times are averages.
#[derive(Debug, Clone)]
pub struct Report {
    pub time: Duration,
    pub shown: u64,
    pub bytes: u64,
    /// How much video the host aims for, which is less on a slow connection.
    pub target_kbps: Option<u32>,
    /// Of the newest picture, which is smaller on a slow connection while much moves.
    pub size: Option<(u32, u32)>,
    pub round_trip: Duration,
    /// `None` if there were no frames, as when the screen is still.
    pub decoding: Option<Duration>,
    pub encoding: Option<Duration>,
    /// From the capture until the picture was handed to the window, see [`Delay`], and the longest
    /// one. The window and the display add up to a few more milliseconds.
    pub delay: Option<(Duration, Duration)>,
    /// How many frames were sent but not shown since the start. It may count one that is about to
    /// be shown.
    pub skipped: u64,
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let seconds = self.time.as_secs_f64().max(0.001);
        let ms = |time: Duration| time.as_secs_f64() * 1000.0;
        write!(f, "{:.1} pictures a second", self.shown as f64 / seconds)?;
        if let Some((width, height)) = self.size {
            write!(f, " of {width}x{height}")?;
        }
        write!(f, ", {:.1}", self.bytes as f64 * 8.0 / 1e6 / seconds)?;
        if let Some(kbps) = self.target_kbps {
            write!(f, " of at most {:.1}", f64::from(kbps) / 1000.0)?;
        }
        write!(f, " Mbps, round trip {:.1} ms", ms(self.round_trip))?;
        if let Some(time) = self.encoding {
            write!(f, ", encoding {:.1} ms", ms(time))?;
        }
        if let Some(time) = self.decoding {
            write!(f, ", decoding {:.1} ms", ms(time))?;
        }
        if let Some((average, longest)) = self.delay {
            let (average, longest) = (ms(average), ms(longest));
            write!(f, ", delay about {average:.0} ms (longest {longest:.0})")?;
        }
        write!(f, ", {} skipped so far", self.skipped)
    }
}
