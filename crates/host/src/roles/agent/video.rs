//! What the video thread does: looks at the screen, and sends pictures and the cursor.
//!
//! It never stops looking while a client is connected, so when main allows a frame, the newest
//! picture is the one that goes out. A still screen costs nothing after a few extra frames.

use std::io::{self, Write};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use wr_connect_net::PreciseTimers;
use wr_connect_protocol::messages::MAX_STAT_US;
use wr_connect_update::Outcome;

use super::Timed;
use super::input::LastTurn;
use super::pointer::Pointer;
use super::problems::Problems;
use super::quality::{Quality, encoder_kbps};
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
/// The same after a small change: a letter, a clock, or a blinking caret, which never stops. They
/// are sharp after one or two.
pub const FEW_EXTRA_FRAMES: u32 = 2;
/// When an encoder that needs it gets a keyframe to sharpen the picture, if that is still then.
pub const SHARPEN_AFTER: Duration = Duration::from_secs(1);
/// The same after a small change. Such keyframes are large and may never stop, so they are rare.
pub const SHARPEN_SMALL_AFTER: Duration = Duration::from_secs(10);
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
/// How long Windows may refuse to move this thread to the desktop that is showing.
pub const REFUSED_FOR: Duration = Duration::from_secs(10);
/// The input thread hangs if its last turn is longer ago than this. It never waits this long.
const INPUT_HANGS_AFTER: Duration = Duration::from_secs(3);

/// For an encoder with this bitrate. A changed picture that takes more bytes than this is a large change: three times what a frame
/// may take on average. Measured at 2, 15 and 40 Mbps: carets, clocks and typed letters take up to
/// 0.6 times. Hardware encoders also improve the whole picture now and then, in any frame, which
/// takes up to 1.9 times again and again. Scrolling the whole screen takes at least 8 times. What
/// takes fewer than 3 has bits to spare, and is sharp soon.
pub fn large_frame(kbps: u32) -> usize {
    kbps as usize * 1000 / 8 / 60 * 3
}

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

    /// Encodes the newest picture, with at most `limit` pixels. `again` means that it was sent
    /// before. Another size than before gives a keyframe.
    fn encode(&mut self, keyframe: bool, again: bool, limit: (u32, u32)) -> Outcome<Encoded>;

    /// Keeps the PC awake with its display on, until it is called with `false` or this is dropped.
    fn keep_awake(&mut self, on: bool) -> Outcome<()>;

    /// What to give the encoder.
    fn set_bitrate(&mut self, kbps: u32);

    /// True if the encoder may leave a still picture blurred until the next keyframe.
    fn stays_blurred(&self) -> bool;

    /// Which encoder is in use, for the log.
    fn encoder(&self) -> String;

    /// Why there is no picture right now.
    fn problem(&self) -> Option<String>;

    /// True while Windows refuses to move this thread to the desktop that is showing.
    fn is_refused(&self) -> bool;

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
    quality: Quality,
    /// See [`large_frame`].
    large_frame: usize,
    /// Extra frames that are left, and when the next one is due.
    extra: u32,
    extra_at: Instant,
    /// When a keyframe is due that sharpens the picture.
    sharpen_at: Option<Instant>,
    pointer: Pointer,
    /// Spaces out attempts to encode after errors.
    attempts: Attempts,
    trouble_since: Option<Instant>,
    refused_since: Option<Instant>,
    /// Why the PC may not stay awake, until it is said.
    awake_problem: Option<String>,
    /// For the encoder.
    _timers: PreciseTimers,
}

impl Session {
    fn new(bitrate_kbps: u32, now: Instant) -> Self {
        Self {
            permit: None,
            fresh: false,
            keyframe: true,
            quality: Quality::new(bitrate_kbps, now),
            large_frame: large_frame(encoder_kbps(bitrate_kbps)),
            extra: 0,
            extra_at: now,
            sharpen_at: None,
            pointer: Pointer::default(),
            attempts: Attempts::default(),
            trouble_since: None,
            refused_since: None,
            awake_problem: None,
            _timers: PreciseTimers::start(),
        }
    }

    /// Whether to send a frame now, if there is a picture.
    fn is_due(&self, now: Instant) -> bool {
        self.permit.is_some()
            && (self.fresh
                || self.keyframe
                || (now >= self.extra_at && (self.extra > 0 || self.is_blurred(now))))
            && self.attempts.wait(now).is_zero()
    }

    /// Whether it is time to sharpen the picture with a keyframe.
    fn is_blurred(&self, now: Instant) -> bool {
        self.sharpen_at.is_some_and(|at| now >= at)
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
                self.screen.set_bitrate(encoder_kbps(bitrate_kbps));
                let mut new = Session::new(bitrate_kbps, now);
                new.awake_problem = self.screen.keep_awake(true).err();
                *session = Some(new);
            }
            (MainToAgent::End, session) => {
                self.screen.stop();
                // Ending it cannot fail.
                let _ = self.screen.keep_awake(false);
                *session = None;
            }
            (MainToAgent::Keyframe, Some(session)) => session.keyframe = true,
            (MainToAgent::Bitrate { kbps }, Some(session)) => {
                session.quality.set_target(kbps, now);
                session.large_frame = large_frame(encoder_kbps(kbps));
                self.screen.set_bitrate(encoder_kbps(kbps));
            }
            (MainToAgent::SendNext { id }, Some(session)) => session.permit = Some(id),
            // Input is for the other thread, and the rest needs a client.
            _ => {}
        }
    }

    /// Whether Windows has kept this thread from the desktop that is showing for so long that only a
    /// new process helps.
    pub fn is_stuck(&self, now: Instant) -> bool {
        let since = self.session.as_ref().and_then(|s| s.refused_since);
        since.is_some_and(|since| now.saturating_duration_since(since) >= REFUSED_FOR)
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
        if let Some(why) = session.awake_problem.take() {
            self.problems.say(&why, now, send);
        }
        let wait =
            if session.permit.is_none() || (session.is_due(now) && self.screen.size().is_some()) {
                Duration::ZERO
            } else if session.extra > 0 && session.extra_at > now {
                LOOK.min(session.extra_at - now)
            } else {
                LOOK
            };
        let change = self.screen.next(wait);
        if change.picture {
            session.fresh = true;
        }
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
        if !self.screen.is_refused() {
            session.refused_since = None;
        } else if session.refused_since.is_none() {
            session.refused_since = Some(now);
        }
        if size.is_none() {
            return;
        }
        // A still picture gets its new size too.
        session.keyframe |= session.quality.has_new_limit(now);
        if !session.is_due(now) {
            return;
        }
        let new = session.fresh || session.keyframe;
        let sharpen = !new && session.is_blurred(now);
        let keyframe = session.keyframe || sharpen;
        let limit = session.quality.limit();
        let encoded = self.screen.encode(keyframe, !session.fresh, limit);
        let encoded = encoded.and_then(|frame| match frame.data.len() {
            1..=MAX_FRAME_LEN => Ok(frame),
            size => Err(format!("The encoder gave a frame of {size} bytes.")),
        });
        match encoded {
            Ok(frame) => {
                // An encoder that started again by itself gives a soft keyframe, however small.
                let large =
                    session.keyframe || frame.keyframe || frame.data.len() > session.large_frame;
                session.extra = match (new, sharpen) {
                    (true, _) if large => EXTRA_FRAMES,
                    (false, false) if frame.keyframe => EXTRA_FRAMES,
                    // They also improve a keyframe.
                    (true, _) | (_, true) => session.extra.max(FEW_EXTRA_FRAMES),
                    _ => session.extra - 1,
                };
                session.extra_at = now + if new { STILL_AFTER } else { EXTRA_EVERY };
                if sharpen {
                    session.sharpen_at = None;
                } else if new && self.screen.stays_blurred() {
                    session.sharpen_at = match session.sharpen_at {
                        _ if large => Some(now + SHARPEN_AFTER),
                        None => Some(now + SHARPEN_SMALL_AFTER),
                        planned => planned,
                    };
                }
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

/// The video thread. `problems` and `input` are about the input thread. Ends after `Stop`, or with
/// an error when main can no longer be told anything or only a new process can see the screen.
pub fn run<S: Screen, W: Write>(
    screen: S,
    messages: &Receiver<Timed>,
    problems: &Receiver<String>,
    input: &LastTurn,
    to_main: &mut Sender<W, AgentToMain>,
) -> io::Result<()> {
    let mut video = Video::new(screen, Instant::now());
    loop {
        let mut rest = video.rest(Instant::now());
        loop {
            match messages.recv_timeout(rest) {
                Ok((_, MainToAgent::Stop)) | Err(RecvTimeoutError::Disconnected) => return Ok(()),
                Ok((_, message)) => video.handle(message, Instant::now()),
                Err(RecvTimeoutError::Timeout) => break,
            }
            rest = Duration::ZERO;
        }
        let now = Instant::now();
        let mut result = Ok(());
        // Main replaces an agent that says nothing. After sleep, this may skip one sign of life
        // until the input thread has woken up as well.
        let input_hangs = input.age() > INPUT_HANGS_AFTER;
        let mut send = |message| {
            if result.is_ok() && !(input_hangs && matches!(message, AgentToMain::Alive)) {
                result = to_main.send(&message);
            }
        };
        for problem in problems.try_iter() {
            video.problems.say(&problem, now, &mut send);
        }
        video.turn(now, &mut send);
        result?;
        if video.is_stuck(now) {
            return Err(io::Error::other(
                "the screen that is showing is out of reach",
            ));
        }
    }
}
