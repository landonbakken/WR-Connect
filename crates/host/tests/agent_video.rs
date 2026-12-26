//! What the agent's video thread decides, with a pretend screen and a pretend clock.
#![cfg(windows)]

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::{Duration, Instant};

use wr_connect_host::link::messages::{
    AgentToMain, MAX_FRAME_LEN, MainToAgent, MainToNetwork, NetworkToMain,
};
use wr_connect_host::roles::agent::pointer::Pointer;
use wr_connect_host::roles::agent::quality::Smaller;
use wr_connect_host::roles::agent::video::{
    ALIVE_EVERY, Change, EXTRA_EVERY, EXTRA_FRAMES, FEW_EXTRA_FRAMES, PROBLEM_AFTER, REFUSED_FOR,
    SHARPEN_AFTER, SHARPEN_SMALL_AFTER, STILL_AFTER, Screen, Video, large_frame,
};
use wr_connect_host::roles::main_loop::{Action, Event, MainLoop};
use wr_connect_host::video::cursor::{CursorPlace, CursorShape};
use wr_connect_host::video::encode::Encoded;
use wr_connect_protocol::framing::Message;
use wr_connect_protocol::messages::{Cursor, Input, Place};
use wr_connect_update::Outcome;

const MS: Duration = Duration::from_millis(1);
const BEGIN: MainToAgent = MainToAgent::Begin {
    bitrate_kbps: 15_000,
};

/// A screen whose picture is a number. The video is that number too.
#[derive(Default)]
struct Pc {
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
    /// The same for a smaller picture, and the size of the last one.
    small_size: usize,
    smaller: Option<Smaller>,
    /// The desktop is so small that a smaller picture needs no other encoder.
    same_encoder: bool,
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
            area: 1920 * 1080,
            cursor: pc.cursor.take(),
            cursor_shape: pc.cursor_shape.take(),
        }
    }

    fn size(&self) -> Option<(u32, u32)> {
        self.0.borrow().taken.map(|_| (1920, 1080))
    }

    fn encode(
        &mut self,
        keyframe: bool,
        again: bool,
        smaller: Option<Smaller>,
    ) -> Outcome<Encoded> {
        let mut pc = self.0.borrow_mut();
        // As a new encoder does.
        let keyframe = std::mem::take(&mut pc.restarts)
            || keyframe
            || (pc.smaller != smaller && !pc.same_encoder);
        pc.smaller = smaller;
        if pc.encoder_fails {
            return Err("The encoder\r\nis broken.".into());
        }
        let picture = pc.taken.ok_or("no picture")?;
        Ok(Encoded {
            data: vec![
                picture;
                if smaller.is_some() {
                    pc.small_size
                } else {
                    pc.frame_size.unwrap_or(1)
                }
            ],
            keyframe,
            captured_us: again.into(),
            encode_time: 3 * MS,
        })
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

    /// The same, after the extra frames.
    fn still() -> Self {
        let mut test = Self::streaming();
        for id in 0..EXTRA_FRAMES {
            test.next(100 + id);
            test.turn_after(STILL_AFTER);
        }
        test.next(2);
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

    /// Allows every frame for this long. `change` may change the screen, and gets the time in
    /// milliseconds. Returns how many frames came, and when the keyframes did.
    fn watch(&mut self, time: Duration, change: impl Fn(&mut Pc, u128)) -> (u32, Vec<u128>) {
        let start = self.now;
        let (mut frames, mut keyframes) = (0, Vec::new());
        while self.now < start + time {
            self.next(9);
            let said = self.turn_after(MS);
            let ms = (self.now - start).as_millis();
            for text in said.iter().filter(|text| text.starts_with("frame")) {
                frames += 1;
                if text.contains("key") {
                    keyframes.push(ms);
                }
            }
            change(&mut self.pc.borrow_mut(), ms);
        }
        (frames, keyframes)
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

fn place(x: i32, y: i32) -> CursorPlace {
    CursorPlace {
        visible: true,
        x,
        y,
    }
}

fn shape(width: u32, height: u32, pixel: [u8; 4]) -> CursorShape {
    CursorShape {
        width,
        height,
        hot_x: width / 2,
        hot_y: 0,
        rgba: pixel.repeat((width * height) as usize),
    }
}

#[test]
fn without_a_client_the_screen_is_left_alone() {
    let mut test = Test::new();
    test.next(1);
    test.tell(MainToAgent::Keyframe);
    assert_eq!(test.turn(), ["alive"]);
    assert_eq!(test.video.rest(test.now), ALIVE_EVERY);
    test.now += ALIVE_EVERY;
    assert_eq!(test.video.rest(test.now), Duration::ZERO);
    assert_eq!(test.turn(), ["alive"]);
    assert!(test.pc.borrow().waits.is_empty());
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
fn an_encoder_that_stays_blurred_gets_one_keyframe_of_a_still_picture() {
    let mut test = Test::still();
    test.pc.borrow_mut().blurs = true;
    test.pc.borrow_mut().frame_size = Some(large_frame(15_000) + 1);
    // Not while it changes.
    for shows in 1..100 {
        test.pc.borrow_mut().shows = shows;
        test.next(2);
        assert_eq!(test.turn_after(40 * MS), [format!("frame 2: {shows}")]);
    }
    let (frames, keyframes) = test.watch(Duration::from_secs(60), |_, _| {});
    let due = SHARPEN_AFTER.as_millis();
    // It takes the turn of an extra frame.
    assert!(matches!(keyframes[..], [at] if (due..due + 17).contains(&at)));
    assert!((EXTRA_FRAMES..EXTRA_FRAMES + 5).contains(&frames));
}

/// A caret blinks about this often, on every screen with a text field.
#[test]
fn a_blinking_caret_costs_only_a_few_frames() {
    const SECONDS: u32 = 60;
    for blurs in [false, true] {
        let mut test = Test::streaming();
        let mut pc = test.pc.borrow_mut();
        pc.blurs = blurs;
        // The most that still counts as small.
        pc.frame_size = Some(large_frame(15_000));
        drop(pc);
        let blink = |pc: &mut Pc, ms| pc.shows = (ms / 500 % 2) as u8;
        // The first picture still gets all of its extra frames.
        let (frames, _) = test.watch(Duration::from_secs(3), blink);
        assert!(frames >= EXTRA_FRAMES, "{frames}");
        let (frames, keyframes) = test.watch(Duration::from_secs(SECONDS.into()), blink);
        let expected = SECONDS * 2 * (1 + FEW_EXTRA_FRAMES);
        assert!((expected - 3..expected + 15).contains(&frames), "{frames}");
        // A letter that was typed must not stay blurred.
        let most = SECONDS / SHARPEN_SMALL_AFTER.as_secs() as u32;
        let count = keyframes.len() as u32;
        let right = if blurs { most - 1..=most } else { 0..=0 };
        assert!(right.contains(&count), "{keyframes:?}");
    }
}

#[test]
fn a_large_change_gets_all_extra_frames_and_a_small_one_a_few() {
    let mut test = Test::still();
    for (more, extra) in [(0, FEW_EXTRA_FRAMES), (1, EXTRA_FRAMES)] {
        test.pc.borrow_mut().frame_size = Some(large_frame(15_000) + more);
        test.pc.borrow_mut().shows += 1;
        let (frames, _) = test.watch(Duration::from_secs(3), |_, _| {});
        assert_eq!(frames, 1 + extra);
    }
    // What is large depends on the bitrate.
    test.tell(MainToAgent::Bitrate { kbps: 20_000 });
    test.pc.borrow_mut().shows += 1;
    let (frames, _) = test.watch(Duration::from_secs(3), |_, _| {});
    assert_eq!(frames, 1 + FEW_EXTRA_FRAMES);
}

/// The first of the two was thrown away, and the next picture may refer to it.
#[test]
fn a_picture_encoded_again_is_a_keyframe() {
    let mut test = Test::still();
    test.tell(MainToAgent::Bitrate { kbps: 1_000 });
    let mut pc = test.pc.borrow_mut();
    pc.same_encoder = true;
    pc.frame_size = Some(200_000);
    pc.small_size = 5_000;
    pc.shows = 1;
    drop(pc);
    assert_eq!(test.turn_after(MS), ["frame 2: 1 key"]);
    assert!(test.pc.borrow().smaller.is_some());
}

#[test]
fn an_encoder_that_starts_again_by_itself_gets_all_extra_frames() {
    let mut test = Test::still();
    // With a new picture.
    test.pc.borrow_mut().restarts = true;
    test.pc.borrow_mut().shows = 1;
    let (frames, _) = test.watch(Duration::from_secs(3), |_, _| {});
    assert_eq!(frames, 1 + EXTRA_FRAMES);
    // And with an extra frame of one that changed little.
    test.pc.borrow_mut().shows = 2;
    test.next(2);
    test.turn_after(MS);
    test.pc.borrow_mut().restarts = true;
    let (frames, keyframes) = test.watch(Duration::from_secs(3), |_, _| {});
    assert_eq!(keyframes.len(), 1);
    assert_eq!(frames, 1 + EXTRA_FRAMES);
}

#[test]
fn a_desktop_that_stays_out_of_reach_needs_a_new_process() {
    let mut test = Test::streaming();
    let most = REFUSED_FOR - MS;
    test.pc.borrow_mut().refused = true;
    test.turn_after(MS);
    test.turn_after(most);
    assert!(!test.video.is_stuck(test.now));
    // It worked once in between.
    test.pc.borrow_mut().refused = false;
    test.turn_after(MS);
    test.pc.borrow_mut().refused = true;
    test.turn_after(MS);
    test.turn_after(most);
    assert!(!test.video.is_stuck(test.now));
    test.turn_after(MS);
    assert!(test.video.is_stuck(test.now));
    // Without a client nobody looks at the screen.
    test.tell(MainToAgent::End);
    assert!(!test.video.is_stuck(test.now));
    test.tell(BEGIN);
    test.turn_after(MS);
    assert!(!test.video.is_stuck(test.now));
}

#[test]
fn the_cursor_never_causes_or_waits_for_a_frame() {
    let mut test = Test::still();
    let whole = shape(4, 4, [9; 4]);
    test.pc.borrow_mut().cursor_shape = Some(whole);
    test.pc.borrow_mut().cursor = Some(place(5, 6));
    assert_eq!(test.turn_after(MS), ["shape 4x4", "cursor 5 6"]);
    test.pc.borrow_mut().cursor = Some(place(5, 6));
    assert_eq!(test.turn_after(MS), NOTHING);
    // Without permission too.
    test.pc.borrow_mut().shows = 1;
    test.turn_after(MS);
    test.pc.borrow_mut().cursor = Some(CursorPlace {
        visible: false,
        ..place(0, 0)
    });
    assert_eq!(test.turn_after(MS), ["cursor hidden"]);
}

#[test]
fn a_keyframe_is_sent_even_of_a_still_screen() {
    let mut test = Test::still();
    test.tell(MainToAgent::Keyframe);
    assert_eq!(test.turn_after(MS), ["frame 2: 0 key again"]);
    // It is worth sharpening as well.
    test.next(3);
    assert_eq!(test.turn_after(STILL_AFTER), ["frame 3: 0 again"]);
}

#[test]
fn end_forgets_the_permission_and_begin_starts_afresh() {
    let mut test = Test::streaming();
    test.next(2);
    test.tell(MainToAgent::End);
    test.pc.borrow_mut().shows = 1;
    assert_eq!(test.turn_after(MS), NOTHING);
    assert_eq!(test.pc.borrow().taken, None);

    test.pc.borrow_mut().cursor_shape = Some(shape(4, 4, [9; 4]));
    test.pc.borrow_mut().cursor = Some(place(5, 6));
    test.tell(BEGIN);
    // The permission from before does not count.
    assert_eq!(test.turn_after(MS), ["shape 4x4", "cursor 5 6"]);
    test.next(3);
    assert_eq!(test.turn_after(MS), ["frame 3: 1 key"]);
    // The same again for the next client, although nothing changed.
    test.pc.borrow_mut().cursor = Some(place(5, 6));
    test.tell(MainToAgent::End);
    test.tell(BEGIN);
    test.next(4);
    assert_eq!(test.turn_after(MS), ["cursor 5 6", "frame 4: 1 key"]);
}

#[test]
fn the_bitrate_is_passed_on() {
    let mut test = Test::streaming();
    assert_eq!(test.pc.borrow().kbps, 15_000);
    test.tell(MainToAgent::Bitrate { kbps: 18_000 });
    assert_eq!(test.pc.borrow().kbps, 18_000);
}

#[test]
fn alive_and_the_average_encode_time_every_second() {
    let mut test = Test::streaming();
    let mut said = Vec::new();
    for _ in 0..250 {
        test.now += 10 * MS;
        said.extend(test.turn());
    }
    assert_eq!(said, ["alive", "stats 3000", "alive"]);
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
fn a_failing_encoder_is_tried_again_with_pauses_and_a_keyframe() {
    let mut test = Test::streaming();
    test.next(2);
    test.pc.borrow_mut().shows = 1;
    test.pc.borrow_mut().encoder_fails = true;
    let mut said = Vec::new();
    for _ in 0..500 {
        said.extend(test.turn_after(20 * MS));
    }
    // One line, as main needs it.
    assert_eq!(said, ["problem: The encoder  is broken."]);
    test.pc.borrow_mut().encoder_fails = false;
    test.turn_after(Duration::ZERO);
    let mut said = Vec::new();
    for _ in 0..25 {
        said.extend(test.turn_after(20 * MS));
    }
    assert!(said.len() <= 1, "{said:?}");
    test.next(3);
    test.pc.borrow_mut().shows = 2;
    assert_eq!(test.turn_after(MS), ["frame 3: 2"]);
}

#[test]
fn a_frame_that_main_would_refuse_is_not_sent() {
    let mut test = Test::streaming();
    for size in [0, MAX_FRAME_LEN + 1] {
        test.next(2);
        test.pc.borrow_mut().shows += 1;
        test.pc.borrow_mut().frame_size = Some(size);
        let said = test.turn_after(MS);
        let expected = format!("problem: The encoder gave a frame of {size} bytes.");
        assert_eq!(said, [expected]);
        // What was lost may be what the next one builds on.
        test.pc.borrow_mut().frame_size = None;
        let shows = test.pc.borrow().shows;
        let expected = format!("frame 2: {shows} key");
        assert_eq!(test.turn_after(Duration::from_secs(1)), [expected]);
    }
}

fn told(
    pointer: &mut Pointer,
    shape: Option<CursorShape>,
    place: Option<CursorPlace>,
    size: Option<(u32, u32)>,
) -> Vec<Cursor> {
    let mut all = Vec::new();
    pointer.update(shape, place, size, |cursor| all.push(cursor));
    assert!(all.iter().all(|cursor| cursor.check().is_ok()));
    all
}

#[test]
fn the_cursor_shrinks_with_a_large_desktop() {
    let mut pointer = Pointer::default();
    let mut whole = shape(4, 4, [200, 100, 50, 255]);
    // One clear pixel of the four that become one, whose colour must not count.
    whole.rgba[..4].copy_from_slice(&[0, 0, 0, 0]);
    // The size of the picture is not known yet.
    assert!(told(&mut pointer, Some(whole), Some(place(200, 100)), None).is_empty());
    let all = told(&mut pointer, None, None, Some((3840, 2160)));
    let [Cursor::Shape(small), Cursor::Place(at)] = &all[..] else {
        panic!("not a shape and a place");
    };
    assert_eq!((small.width, small.height), (2, 2));
    assert_eq!((small.hot_x, small.hot_y), (1, 0));
    assert_eq!(small.rgba[..4], [200, 100, 50, 191]);
    assert_eq!(small.rgba[4..8], [200, 100, 50, 255]);
    assert_eq!(*at, Some(Place { x: 100, y: 50 }));
    // Another resolution needs both again.
    let all = told(&mut pointer, None, None, Some((1920, 1080)));
    let [Cursor::Shape(full), Cursor::Place(at)] = &all[..] else {
        panic!("not a shape and a place");
    };
    assert_eq!((full.width, full.height), (4, 4));
    assert_eq!(*at, Some(Place { x: 200, y: 100 }));
}

#[test]
fn a_huge_or_far_away_cursor_still_fits_the_message() {
    let mut pointer = Pointer::default();
    let size = Some((1920, 1080));
    let huge = shape(512, 300, [1; 4]);
    let all = told(&mut pointer, Some(huge), Some(place(100, 100)), size);
    let [Cursor::Shape(small), Cursor::Place(Some(at))] = &all[..] else {
        panic!("not a shape and a place");
    };
    assert_eq!((small.width, small.height), (256, 150));
    // The point that clicks stays where it was.
    assert_eq!(i32::from(at.x) + i32::from(small.hot_x), 100 + 256);
    for (x, y) in [(i32::MIN, i32::MAX), (i32::MAX, i32::MIN), (-5_000, 5_000)] {
        assert_eq!(told(&mut pointer, None, Some(place(x, y)), size).len(), 1);
    }
}

/// A simple random generator, so that a failure can be repeated.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % limit
    }
}

/// The real main and the real video decisions, with a pretend network process and client.
struct World {
    main: MainLoop,
    test: Test,
    agent: Option<u32>,
    network: Option<u32>,
    connected: bool,
    /// Frames that the network process has not reported as sent.
    sending: VecDeque<u32>,
    /// The ID that main allows now.
    allowed: Option<u32>,
    needs_keyframe: bool,
    /// What the client sees.
    seen: Option<u8>,
    frames: u32,
}

impl World {
    fn event(&mut self, event: Event) {
        let now = self.test.now;
        for action in self.main.handle(event, now) {
            match action {
                Action::StartNetwork { run, .. } => self.network = Some(run),
                Action::StartAgent { run, .. } => {
                    self.agent = Some(run);
                    let pc = self.test.pc.clone();
                    self.test.video = Video::new(Fake(pc), now);
                    self.test.pc.borrow_mut().taken = None;
                    self.allowed = None;
                }
                Action::Kill { run } if self.agent == Some(run) => self.agent = None,
                Action::Kill { run } if self.network == Some(run) => self.network_gone(),
                Action::ToAgent(message) => {
                    match message {
                        MainToAgent::Begin { .. } => {
                            self.needs_keyframe = true;
                            self.allowed = None;
                        }
                        MainToAgent::End => self.allowed = None,
                        MainToAgent::SendNext { id } => {
                            assert!(self.sending.is_empty(), "two frames at once");
                            self.allowed = Some(id);
                        }
                        _ => {}
                    }
                    self.test.video.handle(message, now);
                }
                Action::ToNetwork(MainToNetwork::Frame(frame)) => {
                    assert!(self.connected);
                    self.sending.push_back(frame.id);
                    self.seen = Some(frame.data[0]);
                    self.frames += 1;
                }
                _ => {}
            }
        }
    }

    fn network_gone(&mut self) {
        self.network = None;
        self.connected = false;
        self.sending.clear();
        self.seen = None;
    }

    fn network(&mut self, message: NetworkToMain) {
        if let Some(run) = self.network {
            self.event(Event::Network { run, message });
        }
    }

    fn console(&mut self, session: Option<u32>) {
        self.event(Event::Console(session));
        // An agent of another session was told to stop, and does.
        if let Some(run) = self.agent {
            let why = "stopped".into();
            self.event(Event::Ended { run, why });
        }
    }

    fn agent_turn(&mut self) {
        let Some(run) = self.agent else { return };
        let mut said = Vec::new();
        let now = self.test.now;
        self.test.video.turn(now, &mut |message| said.push(message));
        for message in said {
            if let AgentToMain::Frame(frame) = &message {
                assert_eq!(self.allowed.take(), Some(frame.id), "without permission");
                assert!(frame.keyframe || !self.needs_keyframe);
                self.needs_keyframe = false;
            }
            let before = self.frames;
            let is_frame = matches!(message, AgentToMain::Frame(_));
            self.event(Event::Agent { run, message });
            // Main takes every one of them.
            assert_eq!(self.frames, before + u32::from(is_frame));
        }
    }

    fn random_step(&mut self, random: &mut Random) {
        match random.below(240) {
            0..60 => {
                let mut pc = self.test.pc.borrow_mut();
                pc.shows = pc.shows.wrapping_add(1);
            }
            60..80 => {
                let x = random.below(4_000) as i32 - 1_000;
                self.test.pc.borrow_mut().cursor = Some(place(x, 5));
            }
            80..180 => {
                if let Some(id) = self.sending.pop_front() {
                    self.network(NetworkToMain::FrameSent { id });
                }
            }
            180 if self.network.is_some() => {
                self.sending.clear();
                self.seen = None;
                self.connected = true;
                self.network(NetworkToMain::Connected);
            }
            181 if self.connected => {
                self.network(NetworkToMain::Disconnected);
                self.connected = false;
                self.sending.clear();
            }
            182..184 => self.network(NetworkToMain::KeyframeRequest),
            184 => self.network(NetworkToMain::Input(Input::ReleaseAll)),
            185 => {
                if let Some(run) = self.agent.filter(|_| random.below(4) == 0) {
                    let why = "killed".into();
                    self.event(Event::Ended { run, why });
                }
            }
            186 => {
                if let Some(run) = self.network.filter(|_| random.below(8) == 0) {
                    let why = "killed".into();
                    self.event(Event::Ended { run, why });
                }
            }
            187 => self.test.pc.borrow_mut().away = random.below(4) == 0,
            188 => self.test.pc.borrow_mut().encoder_fails = random.below(4) == 0,
            189 => {
                let session = [None, Some(1), Some(2)][random.below(3) as usize];
                self.console(session);
            }
            _ => self.test.now += MS * random.below(40) as u32,
        }
    }
}

#[test]
fn random_events_with_the_real_main() {
    let mut frames = 0;
    for seed in 1..=200 {
        let test = Test::new();
        let mut world = World {
            main: MainLoop::new(test.now),
            test,
            agent: None,
            network: None,
            connected: false,
            sending: VecDeque::new(),
            allowed: None,
            needs_keyframe: true,
            seen: None,
            frames: 0,
        };
        let mut random = Random(0x9E37_79B9_7F4A_7C15_u64.wrapping_mul(seed));
        world.event(Event::Address(Some(([100, 64, 0, 1], 1000).into())));
        world.event(Event::Console(Some(1)));
        for _ in 0..2_000 {
            world.random_step(&mut random);
            world.test.now += MS;
            world.agent_turn();
            if let Some(run) = world.network {
                let message = NetworkToMain::Alive;
                world.event(Event::Network { run, message });
            }
            world.event(Event::Tick);
        }
        // Once everything works again, a client that comes sees the screen as it is.
        world.test.pc.borrow_mut().away = false;
        world.test.pc.borrow_mut().encoder_fails = false;
        world.console(Some(1));
        for step in 0..3_000 {
            if step == 1_500 {
                world.sending.clear();
                world.connected = true;
                world.network(NetworkToMain::Connected);
            }
            world.test.now += 5 * MS;
            world.agent_turn();
            if let Some(run) = world.network {
                let message = NetworkToMain::Alive;
                world.event(Event::Network { run, message });
            }
            if let Some(id) = world.sending.pop_front() {
                world.network(NetworkToMain::FrameSent { id });
            }
            world.event(Event::Tick);
        }
        assert_eq!(world.seen, Some(world.test.pc.borrow().shows), "{seed}");
        frames += world.frames;
    }
    assert!(frames > 25_000, "{frames}");
}

#[test]
fn on_a_slow_network_only_a_moving_picture_is_smaller() {
    let mut test = Test::still();
    test.tell(MainToAgent::Bitrate { kbps: 1_000 });
    test.pc.borrow_mut().small_size = 5_000;
    // A letter.
    test.pc.borrow_mut().shows = 1;
    assert_eq!(test.turn_after(MS), ["frame 2: 1"]);
    assert_eq!(test.pc.borrow().smaller, None);
    // Another page is too much, so it is made again before anything is sent.
    test.pc.borrow_mut().frame_size = Some(200_000);
    for (id, name) in [(3, "frame 3: 2 key"), (4, "frame 4: 3")] {
        test.next(id);
        test.pc.borrow_mut().shows += 1;
        assert_eq!(test.turn_after(MS), [name]);
        assert_eq!(
            test.pc.borrow().smaller,
            Some(Smaller::new((1280, 720), true))
        );
    }
    // The network is busy for long with one of them, and much still changes.
    test.pc.borrow_mut().shows += 1;
    for _ in 0..300 {
        assert_eq!(test.turn_after(10 * MS), NOTHING);
    }
    test.next(5);
    assert_eq!(test.turn_after(MS), ["frame 5: 4"]);
    // Then one of the full size, which the extra frames sharpen.
    let (frames, keyframes) = test.watch(Duration::from_secs(5), |_, _| {});
    assert_eq!(keyframes, [1_000]);
    assert!(frames > EXTRA_FRAMES);
    assert_eq!(test.pc.borrow().smaller, None);
}
