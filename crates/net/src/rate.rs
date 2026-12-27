//! How much video the network can carry, and when to skip a capture. Only decisions: every time is
//! passed in.
//!
//! Sending more than the network carries fills a queue somewhere on the way, and every picture then
//! waits in it. So the signal is the round trip: when even the fastest packets of a while are later
//! than usual, the rate drops to a little less than what arrives, and nothing new is sent until
//! the queue is empty. Afterwards it rises, slowly at first.
//!
//! What is usual must not include that queue. So it is learned only from packets that were sent
//! while nothing else was on its way, and from those that were even faster. This also learns how
//! much bad Wi-Fi varies by itself, and a new route, or the queue of somebody else's download.
//!
//! Lost packets are sent again and are no sign of a slow network, unless there are very many.
//!
//! The rate is for everything together. Sound takes its part first and never waits for its share, so
//! the video gets the rest, from the first packet of sound to a little after the last one. While
//! something long that was copied is sent, that gets a small part too, and all that the video leaves
//! over.

use std::any::Any;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use quinn::congestion::{Controller, ControllerFactory};
use wr_connect_protocol::messages::{FIRST_LIMIT_KBPS, MIN_VIDEO_KBPS};
use wr_connect_protocol::sound::PACKET_US;

/// The least video, in bits a second.
const LEAST: f64 = MIN_VIDEO_KBPS as f64 * 1000.0;
/// What a connection starts with. It takes about two seconds to reach the first limit from here.
pub const START_KBPS: u32 = 5_000;

/// More than this above the usual round trip is a queue. If that is long already, more than a
/// quarter of it.
const QUEUE: Duration = Duration::from_millis(40);
/// How long the fastest packets must be late before the rate drops. A stall of the Wi-Fi also makes
/// packets late, but those that were sent at its end are not.
const LATE_FOR: Duration = Duration::from_millis(200);
/// While nothing new is sent, a queue of ours gets shorter all the time. If packets sent this long
/// after it last did are still no faster, the way is longer now.
const DRAINS_WITHIN: Duration = Duration::from_secs(1);
/// Less faster than that is only how much the network varies.
const FASTER: Duration = Duration::from_millis(10);
/// Longer without any packet is a stall, which says nothing about how much the network carries. At
/// the lowest rate packets are almost this far apart.
const PAUSE: Duration = Duration::from_millis(80);
/// Unless there are so many that packets have been late for this long.
const LATE_FOR_LONG: Duration = Duration::from_secs(1);
/// Longer than this is never only a slow network, and measuring starts again after it.
const OUTAGE: Duration = Duration::from_millis(400);
/// The part of what arrives that is used afterwards. The rest empties the queue.
const USE: f64 = 0.85;
/// The usual round trip is what it was in this time.
const REMEMBER: Duration = Duration::from_secs(10);
const EACH: Duration = Duration::from_millis(100);
/// Until the first packets are answered.
const FIRST_ROUND_TRIP: Duration = Duration::from_millis(100);
/// Packets sent with no more than this on its way find no queue of ours.
const NOTHING: u64 = 1_500;

/// How fast the rate rises each second, as a part of itself: at once after a drop, how much more
/// that gets with each second since, the most, before there ever was a drop, and while little of it
/// is used.
const RISE: f64 = 0.03;
const RISE_MORE: f64 = 0.03;
const RISE_MOST: f64 = 0.35;
const RISE_FIRST: f64 = 1.0;
const RISE_UNUSED: f64 = 0.05;
/// It rises like that only while at least this part of it is used. What has not been tried is not
/// known, so otherwise it only drifts back to what a connection starts with.
/// A still desktop uses little, and with a lower part here the first big change after it, such as a
/// window that is minimized, was more than the network carries.
const USED: f64 = 0.6;

/// Losses are counted in windows of this length. If more than this part is lost in two of them in a
/// row, the network throws away what it cannot carry.
const WINDOW: Duration = Duration::from_millis(500);
const MOST_LOST: f64 = 0.2;
/// If a drop does not help against losses, they have another reason. Then they are ignored this
/// long.
const IGNORE_LOSSES: Duration = Duration::from_secs(10);

/// How much may be on its way, as time on top of the usual round trip.
const AHEAD: Duration = Duration::from_millis(20);
/// A capture this much too early is not worth skipping.
const SOON: Duration = Duration::from_millis(4);
/// How late the oldest frame may be, on top of the usual round trip and its own size, before
/// captures are skipped. This notices an outage.
const BEHIND: Duration = Duration::from_millis(75);
/// While the network carries all that is wanted, only [`AHEAD`] and [`BEHIND`] limit a burst.
const FULL_WINDOW: u64 = 512 * 1024;
const MIN_WINDOW: u64 = 16 * 1024;

/// What QUIC adds to a datagram: its own two headers and the check at the end.
const AROUND_SOUND: usize = 32;
/// Without sound for this long, the video gets its part.
const SOUND_ENDS: Duration = Duration::from_millis(500);

/// The part of the rate that something copied gets next to video that uses all it can. More would
/// spoil the picture, and less would take minutes on a slow network.
const COPIED: f64 = 0.25;
/// Up to this much is soon gone, and the video keeps everything. Less room for a moment could make
/// the picture smaller for longer.
const SHORT_COPY: usize = 8 * 1024;
/// Without any of it for this long, the video gets its part.
const COPIED_ENDS: Duration = Duration::from_millis(200);

pub struct Rate {
    /// The most video, in bits a second.
    limit: f64,
    /// For video and sound together, in bits a second.
    target: f64,
    /// What sound costs now, in bits a second, and when the last of it was sent.
    sound: f64,
    sound_at: Instant,
    /// The round trips of [`REMEMBER`] that had no queue of ours in them.
    usual: VecDeque<(Instant, Duration)>,
    /// When packets were sent that will measure that.
    alone: VecDeque<Instant>,
    late: Option<Late>,
    /// Nothing new until the queue is empty.
    draining: Option<Draining>,
    /// When the network was last found full. `None` before the first time.
    full_at: Option<Instant>,
    in_flight: u64,
    /// What was handed to QUIC, but not sent yet, without sound.
    waiting: u64,
    window: Window,
    /// When the last packet arrived.
    arrived_at: Instant,
    /// What arrived in the window before, in bits a second, and which part of it was lost.
    arrived: f64,
    lost: f64,
    /// What the video was allowed when that window began.
    allowed: f64,
    /// The same at the start of this window.
    allowed_now: f64,
    ignore_losses_until: Option<Instant>,
    ticked: Instant,
    /// Bytes of video that were sent but, at this rate, cannot have left yet.
    owed: f64,
    owed_at: Instant,
    /// The same for something copied, and when the last of it was sent.
    copied: f64,
    copied_at: Option<Instant>,
    /// How many bytes of it there were since it last paused that long.
    copied_in_a_row: usize,
    /// The frames newer than the newest that arrived, when they were sent, and their bytes.
    unanswered: VecDeque<(u32, Instant, usize)>,
}

struct Draining {
    /// The rate from before the drop, in case the queue turns out to be somebody else's.
    before: f64,
    since: Instant,
    /// The fastest packet sent since, and when the last one was that got faster. Those from before
    /// are the queue itself, and its first ones hardly waited.
    fastest: Duration,
    faster_at: Instant,
}

/// Since the first of an unbroken row of late packets.
struct Late {
    since: Instant,
    /// When the last one arrived.
    last: Instant,
    /// How long they took to arrive, without stalls.
    busy: Duration,
    arrived: u64,
}

struct Window {
    since: Instant,
    arrived: u64,
    /// How long that took, without stalls.
    busy: Duration,
    lost: u64,
}

impl Window {
    fn new(since: Instant) -> Self {
        Self {
            since,
            arrived: 0,
            busy: Duration::ZERO,
            lost: 0,
        }
    }
}

/// Bits a second.
fn speed(bytes: u64, time: Duration) -> f64 {
    bytes as f64 * 8.0 / time.as_secs_f64().max(0.001)
}

impl Rate {
    pub fn new(now: Instant) -> Self {
        Self {
            limit: f64::from(FIRST_LIMIT_KBPS) * 1000.0,
            target: f64::from(START_KBPS) * 1000.0,
            sound: 0.0,
            sound_at: now,
            usual: VecDeque::new(),
            alone: VecDeque::new(),
            late: None,
            draining: None,
            full_at: None,
            in_flight: 0,
            waiting: 0,
            window: Window::new(now),
            arrived_at: now,
            arrived: 0.0,
            lost: 0.0,
            allowed: f64::from(START_KBPS) * 1000.0,
            allowed_now: f64::from(START_KBPS) * 1000.0,
            ignore_losses_until: None,
            ticked: now,
            owed: 0.0,
            owed_at: now,
            copied: 0.0,
            copied_at: None,
            copied_in_a_row: 0,
            unanswered: VecDeque::new(),
        }
    }

    pub fn set_limit(&mut self, kbps: u32) {
        self.limit = f64::from(kbps) * 1000.0;
        self.target = self.target.min(self.most());
    }

    /// For the video alone.
    pub fn target_kbps(&self) -> u32 {
        (self.video() / 1000.0) as u32
    }

    /// What the others leave to the video, in bits a second. Never less than the least video.
    fn video(&self) -> f64 {
        let copied = match self.copied_at {
            Some(_) if self.copied_in_a_row > SHORT_COPY => self.target * COPIED,
            _ => 0.0,
        };
        (self.target - self.sound - copied).max(LEAST)
    }

    /// Video at the limit, and sound.
    fn most(&self) -> f64 {
        self.limit + self.sound
    }

    /// A packet of sound with this many bytes is sent. There is one every 10 ms.
    pub fn sound_sent(&mut self, now: Instant, bytes: usize) {
        self.sound_at = now;
        self.set_sound(speed(
            (bytes + AROUND_SOUND) as u64,
            Duration::from_micros(PACKET_US),
        ));
    }

    fn set_sound(&mut self, sound: f64) {
        let enough = self.is_enough();
        self.sound = sound;
        // A network that carried all the video that is wanted is not in doubt because of sound.
        if enough || self.target > self.most() {
            self.target = self.most();
        }
    }

    /// No more than this on its way is no queue of ours.
    fn nothing(&self) -> u64 {
        NOTHING + (self.sound / 8.0 * self.usual().as_secs_f64()) as u64
    }

    /// The shortest round trip without a queue of ours, plus how much it varies.
    fn usual(&self) -> Duration {
        let mut trips: Vec<_> = self.usual.iter().map(|(_, trip)| *trip).collect();
        trips.sort_unstable();
        let most = trips.get(trips.len() * 4 / 5);
        most.copied().unwrap_or(FIRST_ROUND_TRIP)
    }

    fn shortest(&self) -> Option<Duration> {
        self.usual.iter().map(|(_, trip)| *trip).min()
    }

    pub fn packets_sent(&mut self, now: Instant, bytes: u64) {
        if self.in_flight <= self.nothing() {
            self.alone.push_back(now);
        }
        self.in_flight += bytes;
        self.waiting = self.waiting.saturating_sub(bytes);
    }

    pub fn packet_arrived(&mut self, now: Instant, sent: Instant, bytes: u64) {
        let trip = now.saturating_duration_since(sent);
        self.window.arrived += bytes;
        let pause = now.saturating_duration_since(self.arrived_at);
        if pause <= PAUSE {
            self.window.busy += pause;
        }
        self.arrived_at = now;
        while self.alone.front().is_some_and(|alone| *alone < sent) {
            self.alone.pop_front();
        }
        let alone = self.alone.pop_front_if(|alone| *alone == sent).is_some();
        if alone || self.shortest().is_none_or(|shortest| trip < shortest) {
            self.remember(now, trip);
        }
        let usual = self.usual();
        let is_late = trip > usual + QUEUE.max(usual / 4);
        let stays_late = is_late
            && !alone
            && self.draining.as_mut().is_some_and(|draining| {
                if sent >= draining.since && trip.saturating_add(FASTER) < draining.fastest {
                    (draining.fastest, draining.faster_at) = (trip, now);
                }
                sent.saturating_duration_since(draining.faster_at) >= DRAINS_WITHIN
            });
        if is_late && !alone && !stays_late {
            let late = self.late.get_or_insert(Late {
                since: now,
                last: now,
                busy: Duration::ZERO,
                arrived: 0,
            });
            let pause = now.saturating_duration_since(late.last);
            if pause <= PAUSE {
                late.busy += pause;
            } else if pause > OUTAGE {
                (late.since, late.busy, late.arrived) = (now, Duration::ZERO, 0);
            }
            late.last = now;
            late.arrived += bytes;
            return;
        }
        self.late = None;
        if let Some(Draining { before, .. }) = self.draining.take()
            && is_late
        {
            // The queue is not ours, or the way is longer now. Less video changes nothing.
            self.target = before.min(self.most());
            self.usual.clear();
            self.remember(now, trip);
        }
    }

    /// Keeps the shortest of every tenth of a second.
    fn remember(&mut self, now: Instant, trip: Duration) {
        let within = |at: Instant, time| now.saturating_duration_since(at) <= time;
        if let Some((_, last)) = self.usual.back_mut().filter(|(at, _)| within(*at, EACH)) {
            *last = trip.min(*last);
            return;
        }
        while self
            .usual
            .front()
            .is_some_and(|(at, _)| !within(*at, REMEMBER))
        {
            self.usual.pop_front();
        }
        self.usual.push_back((now, trip));
    }

    pub fn packets_lost(&mut self, bytes: u64) {
        self.window.lost += bytes;
        self.in_flight = self.in_flight.saturating_sub(bytes);
    }

    /// Everything that arrived at once was passed to [`Self::packet_arrived`].
    pub fn arrived_with(&mut self, now: Instant, in_flight: u64) {
        self.in_flight = in_flight;
        let nothing = self.nothing();
        let Some(late) = &mut self.late else {
            return;
        };
        if in_flight <= 3 * nothing {
            // There may be no queue left, so what arrives is only what was sent.
            (late.since, late.busy, late.arrived) = (now, Duration::ZERO, 0);
            return;
        }
        let long = now.saturating_duration_since(late.since);
        let time = if late.busy >= LATE_FOR {
            late.busy
        } else if long >= LATE_FOR_LONG {
            long
        } else {
            return;
        };
        let carries = speed(late.arrived, time);
        (late.since, late.busy, late.arrived) = (now, Duration::ZERO, 0);
        // More than the rate means that the queue is getting shorter.
        self.full(now, carries);
    }

    /// The network cannot carry more than this.
    fn full(&mut self, now: Instant, carries: f64) {
        self.full_at = Some(now);
        if carries < self.target {
            self.draining.get_or_insert(Draining {
                before: self.target,
                since: now,
                fastest: Duration::MAX,
                faster_at: now,
            });
            self.target = (carries * USE).max(LEAST + self.sound);
        }
    }

    /// Call it several times a second.
    pub fn tick(&mut self, now: Instant) {
        let time = now.saturating_duration_since(self.window.since);
        if time >= WINDOW {
            self.end_window(now, time);
        }
        let since = std::mem::replace(&mut self.ticked, now);
        if self.sound > 0.0 && now.saturating_duration_since(self.sound_at) >= SOUND_ENDS {
            self.set_sound(0.0);
        }
        let ended = |at: &mut Instant| now.saturating_duration_since(*at) >= COPIED_ENDS;
        if self.copied_at.take_if(ended).is_some() {
            self.copied_in_a_row = 0;
        }
        if self.late.is_some() || self.draining.is_some() {
            return;
        }
        let rise = match self.full_at {
            // Not the rate of now, which has gone up since, or a quick rise would stop itself.
            _ if self.arrived - self.sound < self.allowed.min(self.video()) * USED => {
                if self.target_kbps() >= START_KBPS {
                    return;
                }
                RISE_UNUSED
            }
            Some(at) => {
                let time = now.saturating_duration_since(at).as_secs_f64();
                (RISE + RISE_MORE * time).min(RISE_MOST)
            }
            None => RISE_FIRST,
        };
        let time = now.saturating_duration_since(since).as_secs_f64().min(1.0);
        self.target = (self.target * (1.0 + rise * time)).min(self.most());
    }

    fn end_window(&mut self, now: Instant, time: Duration) {
        let Window {
            arrived,
            busy,
            lost,
            ..
        } = std::mem::replace(&mut self.window, Window::new(now));
        self.arrived = speed(arrived, time);
        self.allowed = self.allowed_now;
        self.allowed_now = self.video();
        let before =
            std::mem::replace(&mut self.lost, lost as f64 / (arrived + lost).max(1) as f64);
        // A few packets say nothing, and neither does a moment between stalls.
        if lost + arrived < 20 * 1200
            || busy < LATE_FOR
            || self.lost < MOST_LOST
            || before < MOST_LOST
        {
            return;
        }
        if self.ignore_losses_until.is_none_or(|until| now >= until) {
            self.ignore_losses_until = Some(now + IGNORE_LOSSES);
            let carries = speed(arrived, busy);
            self.full(now, carries);
        }
    }

    pub fn frame_sent(&mut self, id: u32, bytes: usize, now: Instant) {
        self.settle(now);
        self.owed += bytes as f64;
        self.waiting += bytes as u64;
        self.unanswered.push_back((id, now, bytes));
    }

    /// The client has all of this frame. Older ones no longer matter: if packets were lost, they
    /// are on their way again.
    pub fn frame_arrived(&mut self, id: u32) {
        self.unanswered.retain(|(other, ..)| *other > id);
    }

    fn settle(&mut self, now: Instant) {
        let time = now.saturating_duration_since(self.owed_at).as_secs_f64();
        let video = self.video() / 8.0;
        let busy = time.min(self.owed / video);
        self.owed = (self.owed - video * time).max(0.0);
        // Its own part while there was video, and everything afterwards.
        let copied = self.target * COPIED * busy + (self.target - self.sound) * (time - busy);
        self.copied = (self.copied - copied.max(0.0) / 8.0).max(0.0);
        self.owed_at = now;
    }

    /// Whether this many bytes of something copied may follow now, which are then counted.
    pub fn has_room(&mut self, now: Instant, bytes: usize) -> bool {
        self.settle(now);
        // From the first try on, so that it cannot wait for ever for the video to make room.
        self.copied_at = Some(now);
        // The same limit as for a new picture, so that each of them gets its turn.
        let has_room = self.draining.is_none()
            && self.copied <= self.target / 8.0 * SOON.as_secs_f64()
            && (self.in_flight + self.waiting) as f64 <= self.carries(self.usual() + AHEAD);
        if has_room {
            self.copied += bytes as f64;
            self.copied_in_a_row = self.copied_in_a_row.saturating_add(bytes);
            self.waiting += bytes as u64;
        }
        has_room
    }

    /// Bytes in this time, of everything. With sound that is never less than the least video and the
    /// sound, which are sent whatever the target is. It is not raised to that for good, or each
    /// start of sound could leave a slow link with more video than before.
    fn carries(&self, time: Duration) -> f64 {
        let least = if self.sound > 0.0 {
            LEAST + self.sound
        } else {
            0.0
        };
        self.target.max(least) / 8.0 * time.as_secs_f64()
    }

    /// Whether everything that is wanted gets through.
    pub fn is_enough(&self) -> bool {
        self.target >= self.most()
    }

    /// Ask before each capture.
    pub fn should_skip(&mut self, now: Instant) -> bool {
        self.settle(now);
        let usual = self.usual();
        let oldest = self.unanswered.front();
        self.draining.is_some()
            || (self.owed > self.video() / 8.0 * SOON.as_secs_f64() && !self.is_enough())
            || (self.in_flight + self.waiting) as f64 > self.carries(usual + AHEAD)
            || oldest.is_some_and(|(_, sent, bytes)| {
                let own = Duration::from_secs_f64(*bytes as f64 * 8.0 / self.video());
                now.saturating_duration_since(*sent) > usual + BEHIND + own
            })
    }

    /// The most that may be on its way, of everything. The rest waits here, where the cursor can
    /// overtake it.
    fn most_in_flight(&self) -> u64 {
        let least = match self.is_enough() {
            true => FULL_WINDOW,
            false => MIN_WINDOW,
        };
        least.max((self.carries(self.usual() + AHEAD) * 1.5) as u64)
    }
}

/// QUIC tells it about every packet, and asks it how much it may send.
#[derive(Clone)]
pub struct Shared(Arc<Mutex<Rate>>);

impl Shared {
    /// The one that a connection made with [`Factory`] uses.
    pub fn of(connection: &quinn::Connection) -> Option<Self> {
        let controller = connection.congestion_state().into_any();
        controller.downcast().ok().map(|shared| *shared)
    }

    /// Never held for long. A panic elsewhere cannot leave it half changed.
    pub fn lock(&self) -> MutexGuard<'_, Rate> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub struct Factory;

impl ControllerFactory for Factory {
    fn build(self: Arc<Self>, now: Instant, _mtu: u16) -> Box<dyn Controller> {
        Box::new(Shared(Arc::new(Mutex::new(Rate::new(now)))))
    }
}

impl Controller for Shared {
    fn on_sent(&mut self, now: Instant, bytes: u64, _last_packet: u64) {
        self.lock().packets_sent(now, bytes);
    }

    fn on_ack(
        &mut self,
        now: Instant,
        sent: Instant,
        bytes: u64,
        _app_limited: bool,
        _rtt: &quinn_proto::RttEstimator,
    ) {
        self.lock().packet_arrived(now, sent, bytes);
    }

    fn on_end_acks(&mut self, now: Instant, in_flight: u64, _: bool, _: Option<u64>) {
        self.lock().arrived_with(now, in_flight);
    }

    fn on_congestion_event(&mut self, _now: Instant, _sent: Instant, _: bool, lost: u64) {
        self.lock().packets_lost(lost);
    }

    fn on_mtu_update(&mut self, _mtu: u16) {}

    fn window(&self) -> u64 {
        self.lock().most_in_flight()
    }

    fn clone_box(&self) -> Box<dyn Controller> {
        Box::new(self.clone())
    }

    fn initial_window(&self) -> u64 {
        FULL_WINDOW
    }

    fn into_any(self: Box<Self>) -> Box<dyn Any> {
        self
    }
}
