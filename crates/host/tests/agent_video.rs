//! What the agent's video thread decides, with a pretend screen and a pretend clock.
#![cfg(windows)]

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use wr_connect_host::link::messages::{AgentToMain, MainToAgent};
use wr_connect_host::roles::agent::awake::Awake;
use wr_connect_host::roles::agent::video::{
    Change, EXTRA_EVERY, EXTRA_FRAMES, PROBLEM_AFTER, STILL_AFTER, Screen, Video,
};
use wr_connect_host::video::cursor::{CursorPlace, CursorShape};
use wr_connect_host::video::encode::Encoded;
use wr_connect_protocol::framing::Message;
use wr_connect_protocol::messages::Cursor;
use wr_connect_update::Outcome;

const MS: Duration = Duration::from_millis(1);
const BEGIN: MainToAgent = MainToAgent::Begin {
    bitrate_kbps: 15_000,
};

/// A screen whose picture is a number. The video is that number too.
#[derive(Default)]
struct Pc {
    awake: bool,
    shows: u8,
    /// The picture that the capture has, once it runs.
    taken: Option<u8>,
    cursor: Option<CursorPlace>,
    cursor_shape: Option<CursorShape>,
    away: bool,
    refused: bool,
    encoder_fails: bool,
    blurs: bool,
    frame_size: Option<usize>,
    /// The size of the last one.
    limit: (u32, u32),
    /// The encoder starts again by itself with the next picture.
    restarts: bool,
    kbps: u32,
    stops: u32,
    waits: Vec<Duration>,
}

struct Fake(Rc<RefCell<Pc>>);

impl Screen for Fake {
    fn next(&mut self, wait: Duration) -> Change {
        let mut pc = self.0.borrow_mut();
        pc.waits.push(wait);
        if pc.away {
            pc.taken = None;
            return Change::default();
        }
        let picture = pc.taken != Some(pc.shows);
        pc.taken = Some(pc.shows);
        Change {
            picture,
            cursor: pc.cursor.take(),
            cursor_shape: pc.cursor_shape.take(),
        }
    }

    fn size(&self) -> Option<(u32, u32)> {
        self.0.borrow().taken.map(|_| (1920, 1080))
    }

    fn encode(&mut self, keyframe: bool, again: bool, limit: (u32, u32)) -> Outcome<Encoded> {
        let mut pc = self.0.borrow_mut();
        // As a new encoder does.
        let keyframe = std::mem::take(&mut pc.restarts) || keyframe || pc.limit != limit;
        pc.limit = limit;
        if pc.encoder_fails {
            return Err("The encoder\r\nis broken.".into());
        }
        let picture = pc.taken.ok_or("no picture")?;
        Ok(Encoded {
            data: vec![picture; pc.frame_size.unwrap_or(1)],
            keyframe,
            captured_us: again.into(),
            encode_time: 3 * MS,
        })
    }

    fn keep_awake(&mut self, on: bool) -> Outcome<()> {
        self.0.borrow_mut().awake = on;
        Ok(())
    }

    fn set_bitrate(&mut self, kbps: u32) {
        self.0.borrow_mut().kbps = kbps;
    }

    fn stays_blurred(&self) -> bool {
        self.0.borrow().blurs
    }

    fn encoder(&self) -> String {
        "a pretend encoder".into()
    }

    fn problem(&self) -> Option<String> {
        self.0.borrow().away.then(|| "The screen is away.".into())
    }

    fn is_refused(&self) -> bool {
        self.0.borrow().refused
    }

    fn stop(&mut self) {
        let mut pc = self.0.borrow_mut();
        pc.taken = None;
        pc.stops += 1;
    }
}

struct Test {
    pc: Rc<RefCell<Pc>>,
    video: Video<Fake>,
    now: Instant,
}

impl Test {
    fn new() -> Self {
        let pc = Rc::new(RefCell::new(Pc::default()));
        let now = Instant::now();
        Self {
            video: Video::new(Fake(pc.clone()), now),
            pc,
            now,
        }
    }

    /// With a client, whose first frame has gone out.
    fn streaming() -> Self {
        let mut test = Self::new();
        test.tell(BEGIN);
        test.next(1);
        assert_eq!(
            test.turn(),
            [
                "alive",
                "problem: Encoding with a pretend encoder.",
                "frame 1: 0 key"
            ]
        );
        test
    }

    fn tell(&mut self, message: MainToAgent) {
        self.video.handle(message, self.now);
    }

    fn next(&mut self, id: u32) {
        self.tell(MainToAgent::SendNext { id });
    }

    fn turn(&mut self) -> Vec<String> {
        let mut said = Vec::new();
        self.video.turn(self.now, &mut |message| {
            assert!(message.check().is_ok(), "main would refuse this");
            said.push(name(&message));
        });
        said
    }

    /// Without the parts that come every second.
    fn turn_after(&mut self, time: Duration) -> Vec<String> {
        self.now += time;
        let mut said = self.turn();
        said.retain(|text| text != "alive" && !text.starts_with("stats"));
        said
    }
}

fn name(message: &AgentToMain) -> String {
    match message {
        AgentToMain::Frame(frame) => format!(
            "frame {}: {}{}{}",
            frame.id,
            frame.data[0],
            if frame.keyframe { " key" } else { "" },
            if frame.captured_us == 1 { " again" } else { "" }
        ),
        AgentToMain::Cursor(Cursor::Shape(shape)) => {
            format!("shape {}x{}", shape.width, shape.height)
        }
        AgentToMain::Cursor(Cursor::Place(None)) => "cursor hidden".into(),
        AgentToMain::Cursor(Cursor::Place(Some(place))) => {
            format!("cursor {} {}", place.x, place.y)
        }
        AgentToMain::Stats { encode_us } => format!("stats {encode_us}"),
        AgentToMain::Problem(text) => format!("problem: {text}"),
        AgentToMain::Alive => "alive".into(),
    }
}

const NOTHING: [&str; 0] = [];

#[test]
fn the_pc_is_kept_awake_while_a_client_is_connected() {
    let mut test = Test::new();
    assert!(!test.pc.borrow().awake);
    test.tell(BEGIN);
    assert!(test.pc.borrow().awake);
    test.tell(MainToAgent::End);
    assert!(!test.pc.borrow().awake);
}

/// For real, and only for this moment.
#[test]
fn windows_takes_the_request_to_stay_awake() {
    drop(Awake::new().unwrap());
}

#[test]
fn one_frame_for_each_permission_and_always_the_newest_picture() {
    let mut test = Test::streaming();
    for shows in 1..=3 {
        test.pc.borrow_mut().shows = shows;
        assert_eq!(test.turn_after(16 * MS), NOTHING);
        // It keeps looking, without waiting for the screen.
        assert_eq!(test.pc.borrow().waits.last(), Some(&Duration::ZERO));
    }
    test.next(7);
    assert_eq!(test.turn_after(MS), ["frame 7: 3"]);
    test.pc.borrow_mut().shows = 4;
    assert_eq!(test.turn_after(16 * MS), NOTHING);
}

#[test]
fn a_still_screen_gets_the_extra_frames_and_then_nothing() {
    let mut test = Test::streaming();
    for id in 0..EXTRA_FRAMES {
        test.next(id);
        // Not faster than ordinary video, and not between the pictures of a slow one.
        let gap = if id == 0 { STILL_AFTER } else { EXTRA_EVERY };
        assert_eq!(test.turn_after(gap - MS), NOTHING);
        assert_eq!(test.turn_after(MS), [format!("frame {id}: 0 again")]);
    }
    test.next(1_000);
    for _ in 0..1_000 {
        assert_eq!(test.turn_after(20 * MS), NOTHING);
        assert!(*test.pc.borrow().waits.last().unwrap() > Duration::ZERO);
    }
    test.pc.borrow_mut().shows = 1;
    assert_eq!(test.turn_after(MS), ["frame 1000: 1"]);
}

#[test]
fn a_missing_screen_is_reported_once_and_comes_back_by_itself() {
    let mut test = Test::streaming();
    test.next(2);
    test.pc.borrow_mut().away = true;
    // Switching desktops is too short to report.
    for _ in 0..(PROBLEM_AFTER.as_millis() / 20) {
        assert_eq!(test.turn_after(20 * MS), NOTHING);
    }
    let mut said = Vec::new();
    for _ in 0..10_000 {
        said.extend(test.turn_after(20 * MS));
        // No spinning.
        assert!(*test.pc.borrow().waits.last().unwrap() > Duration::ZERO);
    }
    assert_eq!(said, ["problem: The screen is away."]);
    test.pc.borrow_mut().away = false;
    test.pc.borrow_mut().shows = 1;
    assert_eq!(test.turn_after(MS), ["frame 2: 1"]);
}

#[test]
fn a_slow_network_makes_even_a_still_picture_smaller_and_later_full_again() {
    let mut test = Test::new();
    test.video.handle(BEGIN, test.now);
    for (id, kbps, limit) in [
        (1, 15_000, (1920, 1080)),
        (2, 500, (1280, 720)),
        (3, 5_000, (1920, 1080)),
    ] {
        test.video.handle(MainToAgent::Bitrate { kbps }, test.now);
        test.turn_after(Duration::from_secs(60));
        test.video.handle(MainToAgent::SendNext { id }, test.now);
        let said = test.turn_after(MS);
        assert_eq!(test.pc.borrow().limit, limit, "{said:?}");
    }
}
