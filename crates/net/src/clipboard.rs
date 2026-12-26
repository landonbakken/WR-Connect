//! Sends what was copied without holding up anything else.
//!
//! Its stream has the lowest priority, but that only decides what QUIC sends next. What has left
//! already is in front of everything that comes later, on a slow network in a long queue. So this
//! hands over a little at a time, and only when `rate` on the host or [`Uplink`] on the client says
//! that there is room.

use std::any::Any;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use quinn::congestion::{Controller, ControllerFactory};
use quinn::{Connection, SendStream};
use tokio::time::sleep;
use wr_connect_protocol::clipboard::Clip;
use wr_connect_protocol::framing::encode;

use crate::wire::{broke_rules, write_bytes};

/// After every picture, whose priorities go down from 0 by one each.
pub const PRIORITY: i32 = i32::MIN;
/// About what fits in one packet.
const CHUNK: usize = 1024;
/// How soon to look again whether there is room.
const AGAIN: Duration = Duration::from_millis(3);

/// `has_room` is asked before each part, and counts it if the answer is yes.
pub async fn send(
    stream: &mut SendStream,
    clip: &Clip,
    mut has_room: impl FnMut(usize) -> bool,
) -> Result<(), String> {
    for chunk in encode(clip).map_err(broke_rules)?.chunks(CHUNK) {
        while !has_room(chunk.len()) {
            sleep(AGAIN).await;
        }
        write_bytes(stream, chunk).await?;
    }
    Ok(())
}

/// The least that may be on its way, which is one part and some input.
const LEAST: u64 = 2_500;
/// The most. The host takes twice as much before anybody has read it. With more, a picture would
/// take less time, but input would be late for longer when the network suddenly gets slow.
const MOST: u64 = 64 * 1024;
/// More than this above the shortest round trip is a queue. QUIC may wait 25 ms with an answer.
const QUEUE: Duration = Duration::from_millis(50);
/// The shortest round trip is that of about this time, because the way can change.
const REMEMBER: Duration = Duration::from_secs(10);
/// Never reached by what the client sends, which is limited in other ways.
const WINDOW: u64 = 128 * 1024;

/// How much the client may have on its way. It sends so little else that only the clipboard can fill
/// a queue. That shows as a longer round trip, and then there is half as much on its way.
struct Room {
    budget: u64,
    in_flight: u64,
    /// Handed to QUIC, but not sent yet.
    waiting: u64,
    /// There was no room since the last answer, so more could be of use.
    wanted: bool,
    /// The budget doubles with each round trip until there is a queue for the first time. Then it
    /// only creeps up.
    found_queue: bool,
    shortest: Option<(Instant, Duration)>,
    /// The fastest of the packets that are answered together, and when it was sent.
    fastest: Option<(Instant, Duration)>,
    /// What was sent before this says nothing about the budget of now.
    halved: Instant,
}

impl Room {
    fn has_room(&mut self, bytes: usize) -> bool {
        let has_room = self.in_flight + self.waiting + bytes as u64 <= self.budget;
        match has_room {
            true => self.waiting += bytes as u64,
            false => self.wanted = true,
        }
        has_room
    }

    fn halve(&mut self, now: Instant, sent: Instant) {
        self.found_queue = true;
        if sent >= self.halved {
            self.halved = now;
            self.budget = (self.budget / 2).max(LEAST);
        }
    }

    fn answered(&mut self, now: Instant, in_flight: u64) {
        let bytes = self.in_flight.saturating_sub(in_flight);
        self.in_flight = in_flight;
        let Some((sent, trip)) = self.fastest.take() else {
            return;
        };
        let is_old = |at| now.saturating_duration_since(at) > REMEMBER;
        let shortest = match self.shortest {
            Some((at, shortest)) if shortest <= trip && !is_old(at) => shortest,
            _ => {
                self.shortest = Some((now, trip));
                trip
            }
        };
        if trip > shortest + QUEUE {
            self.halve(now, sent);
        } else if std::mem::take(&mut self.wanted) {
            let more = match self.found_queue {
                true => bytes * CHUNK as u64 / self.budget,
                false => bytes,
            };
            self.budget = (self.budget + more).min(MOST);
        }
    }
}

/// The client's side of QUIC's congestion control. It never holds QUIC back, also not after losses.
#[derive(Clone)]
pub struct Uplink(Arc<Mutex<Room>>);

impl Uplink {
    /// The one that a connection made with [`UplinkFactory`] uses.
    pub fn of(connection: &Connection) -> Option<Self> {
        let controller = connection.congestion_state().into_any();
        controller.downcast().ok().map(|uplink| *uplink)
    }

    /// Whether this many bytes may follow, which are then counted. `input` is what QUIC takes for
    /// everything else, and it gets that much more for these.
    pub fn has_room(&self, connection: &Connection, input: u64, bytes: usize) -> bool {
        let mut room = self.lock();
        let has_room = room.has_room(bytes);
        let window = input + room.budget;
        drop(room);
        if has_room {
            connection.set_send_window(window);
        }
        has_room
    }

    /// Never held for long. A panic elsewhere cannot leave it half changed.
    fn lock(&self) -> MutexGuard<'_, Room> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub struct UplinkFactory;

impl ControllerFactory for UplinkFactory {
    fn build(self: Arc<Self>, now: Instant, _mtu: u16) -> Box<dyn Controller> {
        Box::new(Uplink(Arc::new(Mutex::new(Room {
            budget: 2 * LEAST,
            in_flight: 0,
            waiting: 0,
            wanted: false,
            found_queue: false,
            shortest: None,
            fastest: None,
            halved: now,
        }))))
    }
}

impl Controller for Uplink {
    fn on_sent(&mut self, _now: Instant, bytes: u64, _last_packet: u64) {
        let mut room = self.lock();
        room.in_flight += bytes;
        room.waiting = room.waiting.saturating_sub(bytes);
    }

    fn on_ack(
        &mut self,
        now: Instant,
        sent: Instant,
        _bytes: u64,
        _app_limited: bool,
        _rtt: &quinn_proto::RttEstimator,
    ) {
        let trip = now.saturating_duration_since(sent);
        let mut room = self.lock();
        if room.fastest.is_none_or(|(_, fastest)| trip < fastest) {
            room.fastest = Some((sent, trip));
        }
    }

    fn on_end_acks(&mut self, now: Instant, in_flight: u64, _: bool, _: Option<u64>) {
        self.lock().answered(now, in_flight);
    }

    fn on_congestion_event(&mut self, now: Instant, sent: Instant, _: bool, lost: u64) {
        let mut room = self.lock();
        room.in_flight = room.in_flight.saturating_sub(lost);
        room.halve(now, sent);
    }

    fn on_mtu_update(&mut self, _mtu: u16) {}

    fn window(&self) -> u64 {
        WINDOW
    }

    fn clone_box(&self) -> Box<dyn Controller> {
        Box::new(self.clone())
    }

    fn initial_window(&self) -> u64 {
        WINDOW
    }

    fn into_any(self: Box<Self>) -> Box<dyn Any> {
        self
    }
}
