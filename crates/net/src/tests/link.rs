//! A model of one direction of a network path, with times passed in: a queue in front of a slow
//! link, then a delay. The same seed drops the same packets, as long as the same ones are sent.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
pub struct Conditions {
    /// One way.
    pub delay: Duration,
    pub jitter: Duration,
    pub loss: f64,
    /// Losses come in runs of about 20 packets, of which half are lost.
    pub bursty: bool,
    pub bits_per_second: f64,
    /// Packets that would wait behind more than this many bytes are dropped.
    pub queue: usize,
    /// About once a second nothing gets through for up to this long, as on bad Wi-Fi.
    pub stall: Duration,
    /// Another program downloads something: it keeps as much in the queue as fits, and halves that
    /// after a loss.
    pub competing: bool,
}

impl Conditions {
    /// 40 Mbps with 2 ms of jitter.
    pub fn new(delay_ms: u64, loss: f64) -> Self {
        Self {
            delay: Duration::from_millis(delay_ms),
            jitter: Duration::from_millis(2),
            loss,
            bursty: false,
            bits_per_second: 40e6,
            queue: 128 * 1024,
            stall: Duration::ZERO,
            competing: false,
        }
    }

    /// 25 ms each way, with room for seconds of video in its queue.
    pub fn deep(mbps: f64) -> Self {
        Self {
            bits_per_second: mbps * 1e6,
            queue: 1024 * 1024,
            ..Self::new(25, 0.0)
        }
    }
}

const COMPETING_PACKET: usize = 1400;

/// A packet of the competing download has no content.
struct Queued<T> {
    came: Instant,
    size: usize,
    content: Option<T>,
}

pub struct Link<T> {
    pub conditions: Conditions,
    random: Random,
    /// Inside a run of losses.
    bad: bool,
    queue: VecDeque<Queued<T>>,
    queued: usize,
    /// When the link has sent what it has begun.
    free_at: Instant,
    stall_at: Instant,
    travelling: VecDeque<(Instant, T)>,
    /// How many packets the download may have on their way, how many it has, and when each of
    /// those that have left the queue is answered.
    window: f64,
    downloading: usize,
    answers: VecDeque<Instant>,
    held_back_at: Instant,
}

impl<T> Link<T> {
    pub fn new(conditions: Conditions, seed: u64, now: Instant) -> Self {
        Self {
            conditions,
            random: Random(seed),
            bad: false,
            queue: VecDeque::new(),
            queued: 0,
            free_at: now,
            stall_at: now + Duration::from_secs(1),
            travelling: VecDeque::new(),
            window: 10.0,
            downloading: 0,
            answers: VecDeque::new(),
            held_back_at: now,
        }
    }

    /// Someone sends a packet of this many bytes, headers included.
    pub fn send(&mut self, now: Instant, size: usize, content: T) {
        let c = self.conditions;
        let lost = if c.bursty {
            let fraction = c.loss / 0.5;
            let start = 0.05 * fraction / (1.0 - fraction);
            self.bad = self.random.fraction() < if self.bad { 0.95 } else { start };
            self.bad && self.random.fraction() < 0.5
        } else {
            self.random.fraction() < c.loss
        };
        if !lost {
            self.enqueue(now, size, Some(content));
        }
    }

    fn enqueue(&mut self, now: Instant, size: usize, content: Option<T>) -> bool {
        let fits = self.queued <= self.conditions.queue;
        if fits {
            self.queued += size;
            let came = now;
            self.queue.push_back(Queued {
                came,
                size,
                content,
            });
        }
        fits
    }

    /// The next packet that has arrived by now. Call it often: the link works only in here.
    pub fn receive(&mut self, now: Instant) -> Option<T> {
        let c = self.conditions;
        self.download(now);
        while now >= self.stall_at {
            let long = c.stall.mul_f64(0.125 + 0.875 * self.random.fraction());
            if !c.stall.is_zero() {
                self.free_at = self.free_at.max(self.stall_at + long);
            }
            let pause = Duration::from_secs(1).mul_f64(0.5 + self.random.fraction());
            self.stall_at += long + pause;
        }
        while let Some(first) = self.queue.front() {
            let time = Duration::from_secs_f64(first.size as f64 * 8.0 / c.bits_per_second);
            let sent = self.free_at.max(first.came) + time;
            if sent > now {
                break;
            }
            self.free_at = sent;
            let Some(Queued { size, content, .. }) = self.queue.pop_front() else {
                break;
            };
            self.queued -= size;
            let arrives = sent + c.delay + c.jitter.mul_f64(self.random.fraction());
            match content {
                Some(content) => {
                    let last = self.travelling.back().map_or(arrives, |(last, _)| *last);
                    self.travelling.push_back((arrives.max(last), content));
                }
                None => self.answers.push_back(sent + 2 * c.delay),
            }
        }
        let arrived = self.travelling.front().is_some_and(|(at, _)| *at <= now);
        arrived.then(|| self.travelling.pop_front().unwrap().1)
    }

    fn download(&mut self, now: Instant) {
        while self.answers.front().is_some_and(|at| *at <= now) {
            self.answers.pop_front();
            self.downloading -= 1;
            self.window += 1.0 / self.window;
        }
        while self.conditions.competing && (self.downloading as f64) < self.window {
            if !self.enqueue(now, COMPETING_PACKET, None) {
                if now > self.held_back_at {
                    self.window = (self.window / 2.0).max(2.0);
                    self.held_back_at = now + Duration::from_millis(500);
                }
                break;
            }
            self.downloading += 1;
        }
    }
}

/// SplitMix64.
pub struct Random(pub u64);

impl Random {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn fraction(&mut self) -> f64 {
        self.next() as f64 / 2f64.powi(64)
    }
}
