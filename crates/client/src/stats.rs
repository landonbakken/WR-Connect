//! Statistics about the video. Nothing here says what is on the screen, what is typed or who is
//! connected, so all of it may be logged.

use std::fmt;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use wr_connect_protocol::video::Frame;

use crate::tailscale::Route;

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

/// What one reader of the statistics has not been told yet.
struct Period {
    since: Instant,
    shown_before: u64,
    bytes: u64,
    decoding: Sum,
    delays: Sum,
    packets_sent: u64,
    packets_lost: u64,
}

impl Period {
    fn new(since: Instant, shown_before: u64) -> Self {
        Self {
            since,
            shown_before,
            bytes: 0,
            decoding: Sum::default(),
            delays: Sum::default(),
            packets_sent: 0,
            packets_lost: 0,
        }
    }
}

/// The console and the overlay, which ask at different times.
const CONSOLE: usize = 0;
const OVERLAY: usize = 1;

struct Counts {
    periods: [Period; 2],
    /// Every frame that the host sent, from the newest one's ID.
    sent: u64,
    delay: Delay,
    round_trip: Duration,
    encoding: Option<Duration>,
    target_kbps: Option<u32>,
    size: Option<(u32, u32)>,
    decoder: Option<&'static str>,
    route: Option<Route>,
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
                periods: [Period::new(now, 0), Period::new(now, 0)],
                sent: 0,
                delay: Delay::default(),
                round_trip: Duration::ZERO,
                encoding: None,
                target_kbps: None,
                size: None,
                decoder: None,
                route: None,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Counts> {
        self.counts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn arrived(&self, frame: &Frame) {
        let mut counts = self.lock();
        counts.sent = u64::from(frame.info.id) + 1;
        for period in &mut counts.periods {
            period.bytes += frame.data.len() as u64;
        }
    }

    /// A frame arrived, was decoded and was handed to the window at these times.
    pub fn decoded(&self, captured_us: u64, arrived: Instant, decoded: Instant, done: Instant) {
        let mut counts = self.lock();
        for period in &mut counts.periods {
            period.decoding.add(decoded - arrived);
        }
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
        for period in &mut counts.periods {
            period.delays.add(delay);
        }
    }

    pub fn encoding(&self, time: Duration) {
        self.lock().encoding = Some(time);
    }

    /// Packets that the host sent, and those that it found to be lost.
    pub fn packets(&self, sent: u32, lost: u32) {
        for period in &mut self.lock().periods {
            period.packets_sent += u64::from(sent);
            period.packets_lost += u64::from(lost);
        }
    }

    pub fn target(&self, kbps: u32) {
        self.lock().target_kbps = Some(kbps);
    }

    /// Of the newest picture.
    pub fn size(&self, width: u32, height: u32) {
        self.lock().size = Some((width, height));
    }

    pub fn decoder(&self, name: &'static str) {
        self.lock().decoder = Some(name);
    }

    pub fn route(&self, route: Option<Route>) {
        self.lock().route = route;
    }

    pub fn round_trip(&self, time: Duration) {
        self.lock().round_trip = time;
    }

    /// What happened since the last report. `shown` is how many pictures were shown in total.
    pub fn report(&self, now: Instant, shown: u64) -> Report {
        self.take(CONSOLE, now, shown)
    }

    /// The same since the last one of these, which does not disturb [`Self::report`].
    pub fn overlay_report(&self, now: Instant, shown: u64) -> Report {
        self.take(OVERLAY, now, shown)
    }

    fn take(&self, reader: usize, now: Instant, shown: u64) -> Report {
        let mut counts = self.lock();
        let period = std::mem::replace(&mut counts.periods[reader], Period::new(now, shown));
        let lost = (period.packets_sent > 0)
            .then(|| (period.packets_lost as f64 * 100.0 / period.packets_sent as f64).min(100.0));
        Report {
            time: now - period.since,
            shown: shown - period.shown_before,
            bytes: period.bytes,
            target_kbps: counts.target_kbps,
            size: counts.size,
            round_trip: counts.round_trip,
            lost,
            decoding: period.decoding.average(),
            encoding: counts.encoding,
            decoder: counts.decoder,
            delay: period
                .delays
                .average()
                .map(|average| (average, period.delays.longest)),
            skipped: counts.sent.saturating_sub(shown),
            route: counts.route,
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
    /// Which part of the host's packets was lost, in percent. `None` if the host said nothing.
    pub lost: Option<f64>,
    /// `None` if there were no frames, as when the screen is still.
    pub decoding: Option<Duration>,
    pub encoding: Option<Duration>,
    /// Its name, once it has decoded something.
    pub decoder: Option<&'static str>,
    /// From the capture until the picture was handed to the window, see [`Delay`], and the longest
    /// one. The window and the display add up to a few more milliseconds.
    pub delay: Option<(Duration, Duration)>,
    /// How many frames were sent but not shown since the start. It may count one that is about to
    /// be shown.
    pub skipped: u64,
    /// `None` if Tailscale says nothing about the host.
    pub route: Option<Route>,
}

impl Report {
    /// The statistics one by one, for the lines of the overlay and the console's one line.
    pub fn parts(&self) -> Vec<String> {
        let seconds = self.time.as_secs_f64().max(0.001);
        let ms = |time: Duration| time.as_secs_f64() * 1000.0;
        let mut pictures = format!("{:.1} pictures a second", self.shown as f64 / seconds);
        if let Some((width, height)) = self.size {
            pictures += &format!(" of {width}x{height}");
        }
        let mut speed = format!("{:.1}", self.bytes as f64 * 8.0 / 1e6 / seconds);
        if let Some(kbps) = self.target_kbps {
            speed += &format!(" of at most {:.1}", f64::from(kbps) / 1000.0);
        }
        let mut parts = vec![pictures, speed + " Mbps"];
        parts.push(format!("round trip {:.1} ms", ms(self.round_trip)));
        parts.extend(self.lost.map(|lost| format!("{lost:.1}% lost")));
        parts.extend(
            self.encoding
                .map(|time| format!("encoding {:.1} ms", ms(time))),
        );
        parts.extend(
            self.decoding
                .map(|time| format!("decoding {:.1} ms", ms(time))),
        );
        parts.extend(self.decoder.map(|name| format!("{name} decoder")));
        parts.extend(self.delay.map(|(average, longest)| {
            let (average, longest) = (ms(average), ms(longest));
            format!("delay about {average:.0} ms (longest {longest:.0})")
        }));
        parts.push(format!("{} skipped so far", self.skipped));
        parts.extend(self.route.map(|route| route.to_string()));
        parts
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.parts().join(", "))
    }
}
