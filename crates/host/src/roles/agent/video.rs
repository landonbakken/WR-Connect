//! What the video thread does: looks at the screen, and sends pictures and the cursor.
//!
//! It never stops looking while a client is connected, so when main allows a frame, the newest
//! picture is the one that goes out. A still screen costs nothing after a few extra frames.

use std::io::{self, Write};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use wr_connect_protocol::messages::MAX_STAT_US;
use wr_connect_update::Outcome;

use super::pointer::Pointer;
use super::problems::Problems;
use crate::link::Sender;
use crate::link::messages::{AgentToMain, Frame, MAX_FRAME_LEN, MainToAgent};
use crate::video::cursor::{CursorPlace, CursorShape};
use crate::video::encode::Encoded;
use crate::video::recovery::Attempts;

/// How often main hears from this thread.
pub const ALIVE_EVERY: Duration = Duration::from_secs(1);
/// Frames that are sent of a picture that no longer changes. Each one looks better than the last.
/// After fast scrolling through text, which is the worst case, it took a hardware encoder about 45
/// to get it sharp. They cost at most one second of video.
pub const EXTRA_FRAMES: u32 = 60;
/// The place from the end of the extra keyframe for an encoder that needs one, so that another
/// frame still improves it.
const LAST_KEYFRAME: u32 = 2;
/// How long a picture must be still before the first of those, so that they never get in the way of
/// a video that plays with only 24 pictures per second.
pub const STILL_AFTER: Duration = Duration::from_millis(50);
/// The time between them, as at 60 frames per second.
pub const EXTRA_EVERY: Duration = Duration::from_micros(16_667);
/// The longest wait for a change on the screen. Messages from main have to wait for it.
const LOOK: Duration = Duration::from_millis(20);
/// The longest wait for main's permission before the cursor is looked at again.
const PEEK: Duration = Duration::from_millis(4);
/// Windows ends the capture for a moment when the desktop or the resolution changes, which is
/// nothing to report.
pub const PROBLEM_AFTER: Duration = Duration::from_secs(2);

/// What changed on the screen since the last look. Often nothing.
#[derive(Default)]
pub struct Change {
    pub picture: bool,
    pub cursor: Option<CursorPlace>,
    pub cursor_shape: Option<CursorShape>,
}

/// The screen and the encoder. The real one is `RealScreen`.
pub trait Screen {
    /// Waits up to `wait` for a change. It never fails for good, see [`Self::problem`].
    fn next(&mut self, wait: Duration) -> Change;

    /// The size of the desktop, or `None` while there is no picture of it.
    fn size(&self) -> Option<(u32, u32)>;

    /// Encodes the newest picture. `again` means that it was sent before.
    fn encode(&mut self, keyframe: bool, again: bool) -> Outcome<Encoded>;

    fn set_bitrate(&mut self, kbps: u32);

    /// True if the encoder may leave a still picture blurred until the next keyframe.
    fn stays_blurred(&self) -> bool;

    /// Which encoder is in use, for the log.
    fn encoder(&self) -> String;

    /// Why there is no picture right now.
    fn problem(&self) -> Option<String>;

    /// Lets go of the screen and the encoder. The next look starts them again, and gives the
    /// picture and the cursor even if they did not change.
    fn stop(&mut self);
}

/// The decisions of the video thread. Times are passed in.
pub struct Video<S> {
    screen: S,
    session: Option<Session>,
    alive_at: Instant,
    /// How long the frames since the last `Alive` took.
    encode_times: Vec<Duration>,
    problems: Problems,
}

/// From `Begin` to `End`.
struct Session {
    /// The ID of the frame that main allows.
    permit: Option<u32>,
    /// The newest picture has not been sent.
    fresh: bool,
    keyframe: bool,
    /// Extra frames that are left, and when the next one is due.
    extra: u32,
    extra_at: Instant,
    pointer: Pointer,
    /// Spaces out attempts to encode after errors.
    attempts: Attempts,
    trouble_since: Option<Instant>,
}

impl Session {
    fn new(now: Instant) -> Self {
        Self {
            permit: None,
            fresh: false,
            keyframe: true,
            extra: 0,
            extra_at: now,
            pointer: Pointer::default(),
            attempts: Attempts::default(),
            trouble_since: None,
        }
    }

    /// Whether to send a frame now, if there is a picture.
    fn is_due(&self, now: Instant) -> bool {
        self.permit.is_some()
            && (self.fresh || self.keyframe || (self.extra > 0 && now >= self.extra_at))
            && self.attempts.wait(now).is_zero()
    }
}

impl<S: Screen> Video<S> {
    pub fn new(screen: S, now: Instant) -> Self {
        Self {
            screen,
            session: None,
            alive_at: now,
            encode_times: Vec::new(),
            problems: Problems::default(),
        }
    }

    pub fn handle(&mut self, message: MainToAgent, now: Instant) {
        match (message, &mut self.session) {
            (MainToAgent::Begin { bitrate_kbps }, session) => {
                self.screen.stop();
                self.screen.set_bitrate(bitrate_kbps);
                *session = Some(Session::new(now));
            }
            (MainToAgent::End, session) => {
                self.screen.stop();
                *session = None;
            }
            (MainToAgent::Keyframe, Some(session)) => session.keyframe = true,
            (MainToAgent::Bitrate { kbps }, Some(_)) => self.screen.set_bitrate(kbps),
            (MainToAgent::SendNext { id }, Some(session)) => session.permit = Some(id),
            // Input is for the other thread, and the rest needs a client.
            _ => {}
        }
    }

    /// How long the thread may wait for a message before the next [`Self::turn`].
    pub fn rest(&self, now: Instant) -> Duration {
        match &self.session {
            None => self.alive_at.saturating_duration_since(now),
            Some(session) if session.permit.is_none() => PEEK,
            // Then the wait is for the screen.
            Some(_) => Duration::ZERO,
        }
    }

    /// Looks at the screen once and sends what is due.
    pub fn turn(&mut self, now: Instant, send: &mut impl FnMut(AgentToMain)) {
        if now >= self.alive_at {
            self.alive_at = now + ALIVE_EVERY;
            send(AgentToMain::Alive);
            let count = self.encode_times.len() as u32;
            if count > 0 {
                let average = self.encode_times.drain(..).sum::<Duration>() / count;
                let encode_us = average.as_micros().min(MAX_STAT_US.into()) as u32;
                send(AgentToMain::Stats { encode_us });
            }
        }
        let Some(session) = &mut self.session else {
            return;
        };
        let wait =
            if session.permit.is_none() || (session.is_due(now) && self.screen.size().is_some()) {
                Duration::ZERO
            } else if session.extra > 0 && session.extra_at > now {
                LOOK.min(session.extra_at - now)
            } else {
                LOOK
            };
        let change = self.screen.next(wait);
        session.fresh |= change.picture;
        let size = self.screen.size();
        session
            .pointer
            .update(change.cursor_shape, change.cursor, size, |cursor| {
                send(AgentToMain::Cursor(cursor));
            });
        match self.screen.problem() {
            Some(why) => {
                let since = *session.trouble_since.get_or_insert(now);
                if now.saturating_duration_since(since) >= PROBLEM_AFTER {
                    self.problems.say(&why, now, send);
                }
            }
            None => session.trouble_since = None,
        }
        if size.is_none() || !session.is_due(now) {
            return;
        }
        let new = session.fresh || session.keyframe;
        let sharpen = !new && session.extra == LAST_KEYFRAME && self.screen.stays_blurred();
        let encoded = self
            .screen
            .encode(session.keyframe || sharpen, !session.fresh)
            .and_then(|frame| match frame.data.len() {
                1..=MAX_FRAME_LEN => Ok(frame),
                size => Err(format!("The encoder gave a frame of {size} bytes.")),
            });
        match encoded {
            Ok(frame) => {
                (session.extra, session.extra_at) = if new {
                    (EXTRA_FRAMES, now + STILL_AFTER)
                } else {
                    (session.extra - 1, now + EXTRA_EVERY)
                };
                session.fresh = false;
                session.keyframe = false;
                session.attempts.worked();
                self.encode_times.push(frame.encode_time);
                if frame.keyframe {
                    // Another encoder always starts with one.
                    let text = format!("Encoding with {}.", self.screen.encoder());
                    self.problems.say(&text, now, send);
                }
                if let Some(id) = session.permit.take() {
                    send(AgentToMain::Frame(Frame {
                        id,
                        keyframe: frame.keyframe,
                        captured_us: frame.captured_us,
                        data: frame.data,
                    }));
                }
            }
            Err(why) => {
                // What was lost may be what later frames build on.
                session.keyframe = true;
                session.attempts.failed(now);
                self.problems.say(&why, now, send);
            }
        }
    }
}

/// The video thread. `problems` are those of the input thread. Ends after `Stop`, or with an error
/// when main can no longer be told anything.
pub fn run<S: Screen, W: Write>(
    screen: S,
    messages: &Receiver<MainToAgent>,
    problems: &Receiver<String>,
    to_main: &mut Sender<W, AgentToMain>,
) -> io::Result<()> {
    let mut video = Video::new(screen, Instant::now());
    loop {
        let mut rest = video.rest(Instant::now());
        loop {
            match messages.recv_timeout(rest) {
                Ok(MainToAgent::Stop) | Err(RecvTimeoutError::Disconnected) => return Ok(()),
                Ok(message) => video.handle(message, Instant::now()),
                Err(RecvTimeoutError::Timeout) => break,
            }
            rest = Duration::ZERO;
        }
        let now = Instant::now();
        let mut result = Ok(());
        let mut send = |message| {
            if result.is_ok() {
                result = to_main.send(&message);
            }
        };
        for problem in problems.try_iter() {
            video.problems.say(&problem, now, &mut send);
        }
        video.turn(now, &mut send);
        result?;
    }
}
