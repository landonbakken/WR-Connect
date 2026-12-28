//! Whole sessions over 127.0.0.1, with a real host connection, video of generated pictures, and
//! SDL's dummy video driver. Events go in SDL's own queue, so no real input is made or read.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use sdl3::Sdl;
use sdl3::event::{Event, EventSender, WindowEvent};
use sdl3::keyboard::{Keycode, Mod, Scancode};
use sdl3::mouse::{MouseButton, MouseState};
use sdl3::pixels::PixelFormat;
use sdl3::sys::keyboard::SDL_GetKeyboardFocus;
use sdl3::sys::mouse::{SDL_CursorVisible, SDL_GetWindowRelativeMouseMode};
use wr_connect_client::connect::connect;
use wr_connect_client::menu::{self, Menu};
use wr_connect_client::picture::Picture;
use wr_connect_client::session::{End, Options, SESSION_SIZE, run};
use wr_connect_client::settings::Settings;
use wr_connect_client::stats::Report;
use wr_connect_client::window::Window;
use wr_connect_net::{Host, HostEvent, HostEvents};
use wr_connect_protocol::handshake::Request;
use wr_connect_protocol::messages::{Button, Cursor, CursorShape, Input, Key, Place};

mod common;
use common::{ANY, clip, frame, key};

/// A host that a test tells what to do.
struct Player {
    host: Host,
    events: HostEvents,
    window: EventSender,
    /// How many pictures the client has shown.
    shown: Receiver<u64>,
    clip: Vec<Vec<u8>>,
    next: u32,
    /// Makes the client's loop stop for a while with these events waiting, as dragging the
    /// window does on Windows.
    stall: Sender<Vec<Event>>,
    /// Whether the mouse is locked in the window.
    locked: Arc<AtomicBool>,
}

impl Player {
    /// The first result of `pick`. Panics after about 10 seconds without one.
    fn wait<T>(&mut self, mut pick: impl FnMut(HostEvent) -> Option<T>) -> T {
        let mut seconds = 0;
        loop {
            let event = self.events.wait().expect("the host ended");
            seconds += u32::from(matches!(event, HostEvent::Alive));
            assert!(seconds < 10, "it did not happen");
            if let Some(found) = pick(event) {
                return found;
            }
        }
    }

    fn send(&mut self, keyframe: bool, data: &[u8]) {
        self.host.send_frame(frame(self.next, keyframe, 0, data));
        self.next += 1;
        self.wait(|event| matches!(event, HostEvent::FrameSent { .. }).then_some(()));
    }

    /// Sends these frames of the clip, slowly enough for each to be shown.
    fn play(&mut self, frames: std::ops::Range<usize>) {
        for index in frames {
            let data = self.clip[index].clone();
            self.send(index % 6 == 0, &data);
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn wait_shown(&self, count: u64) {
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            let left = end.saturating_duration_since(Instant::now());
            let shown = self.shown.recv_timeout(left).expect("not all were shown");
            assert!(shown <= count, "{shown} were shown, not {count}");
            if shown == count {
                return;
            }
        }
    }

    fn wait_locked(&self, wanted: bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while self.locked.load(Ordering::Relaxed) != wanted {
            assert!(Instant::now() < end, "the mouse was not locked or freed");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn push(&self, event: Event) {
        self.window.push_event(event).unwrap();
    }

    /// The next input that is not a heartbeat.
    fn input(&mut self) -> Input {
        self.wait(|event| match event {
            HostEvent::Input(Input::Heartbeat { .. }) => None,
            HostEvent::Input(input) => Some(input),
            _ => None,
        })
    }

    fn expect(&mut self, wanted: Input) {
        let input = self.input();
        assert!(input == wanted, "another input came first");
    }

    fn wait_lock_request(&mut self) {
        self.wait(|event| matches!(event, HostEvent::LockHost).then_some(()));
    }

    fn wait_keyframe_request(&mut self) {
        self.wait(|event| matches!(event, HostEvent::KeyframeRequest).then_some(()));
    }

    /// Sends this many keyframes that cannot be decoded.
    fn send_damaged_keyframes(&mut self, count: u32) {
        for _ in 0..count {
            let half = self.clip[0].len() / 2;
            let damaged = self.clip[0][..half].to_vec();
            self.send(true, &damaged);
            thread::sleep(Duration::from_millis(50));
        }
    }

    fn wait_disconnected(&mut self) {
        self.wait(|event| matches!(event, HostEvent::Disconnected { .. }).then_some(()));
    }
}

struct Outcome {
    end: End,
    last: Report,
    /// Whether SDL's cursor was ever hidden, which only the host asks for.
    hidden: bool,
    /// What the user turned on.
    overlay: bool,
    muted: bool,
    game_mouse: bool,
}

/// The window is the same for all sessions, as in the program.
struct On {
    sdl: Sdl,
    window: Window,
}

/// Runs a client against `script`.
fn session(on: &mut On, view_only: bool, script: impl FnOnce(Player) + Send + 'static) -> Outcome {
    let On { sdl, window } = on;
    window.show("Test", SESSION_SIZE);
    // That it got the keyboard again, which the window to connect from would hear.
    while window.has_events() {
        window.wait(Duration::ZERO).unwrap();
    }
    let (host, events) = Host::listen(ANY, key()).unwrap();
    let address = host.address();
    let (tell, shown) = mpsc::channel();
    let (stall, stalls) = mpsc::channel::<Vec<Event>>();
    let queue = sdl.event().unwrap().event_sender();
    let locked = Arc::new(AtomicBool::new(false));
    let player = Player {
        host,
        events,
        window: sdl.event().unwrap().event_sender(),
        shown,
        clip: clip(),
        next: 0,
        stall,
        locked: locked.clone(),
    };
    let script = thread::spawn(move || {
        let mut player = player;
        player.wait(|event| matches!(event, HostEvent::Connected).then_some(()));
        script(player);
    });

    let connected = connect(&[address], &key(), Request::Check).unwrap();
    let mut last = None;
    let mut total = 0;
    let mut hidden = false;
    let mut report = |report: Report| {
        total += report.shown;
        // SAFETY: it only reads SDL's state, on its thread.
        hidden |= !unsafe { SDL_CursorVisible() };
        // SAFETY: the same, and without a window it is false.
        let now = unsafe { SDL_GetWindowRelativeMouseMode(SDL_GetKeyboardFocus()) };
        locked.store(now, Ordering::Relaxed);
        // The script may be done already.
        let _ = tell.send(total);
        last = Some(report);
        if let Ok(events) = stalls.try_recv() {
            for event in events {
                queue.push_event(event).unwrap();
            }
            thread::sleep(Duration::from_millis(400));
        }
    };
    let mut options = Options {
        view_only,
        settings: Settings {
            immersive: false,
            ..Settings::default()
        },
        immersive_changed: &mut |_| {},
        stats: Some((Duration::from_millis(20), &mut report)),
        hardware_decoding: false,
        overlay: false,
        muted: false,
        game_mouse: false,
        guest: None,
        notice: None,
    };
    let end = run(sdl, window, connected, &mut options).unwrap();
    // Nothing of the host takes input, and only a lost picture stays.
    // SAFETY: it only reads SDL's state, on its thread.
    assert!(unsafe { SDL_CursorVisible() } && window.letterbox().is_none());
    script.join().unwrap();
    Outcome {
        end,
        overlay: options.overlay,
        muted: options.muted,
        game_mouse: options.game_mouse,
        last: last.unwrap(),
        hidden,
    }
}

/// Only the scancode counts, but SDL cannot queue an event without a keycode.
fn key_event(scancode: Scancode, keymod: Mod, down: bool) -> Event {
    let (timestamp, window_id, keycode, scancode) = (0, 0, Some(Keycode::A), Some(scancode));
    let (repeat, which, raw) = (false, 0, 0);
    match down {
        true => Event::KeyDown {
            timestamp,
            window_id,
            keycode,
            scancode,
            keymod,
            repeat,
            which,
            raw,
        },
        false => Event::KeyUp {
            timestamp,
            window_id,
            keycode,
            scancode,
            keymod,
            repeat,
            which,
            raw,
        },
    }
}

fn press(scancode: Scancode) -> Event {
    key_event(scancode, Mod::NOMOD, true)
}

fn mouse_move(x: f32, y: f32) -> Event {
    Event::MouseMotion {
        timestamp: 0,
        window_id: 0,
        which: 0,
        mousestate: MouseState::from_sdl_state(0),
        x,
        y,
        xrel: 0.0,
        yrel: 0.0,
    }
}

/// As from a locked mouse, whose place says nothing.
fn motion(xrel: f32, yrel: f32) -> Event {
    let mut event = mouse_move(0.0, 0.0);
    if let Event::MouseMotion {
        xrel: x, yrel: y, ..
    } = &mut event
    {
        (*x, *y) = (xrel, yrel);
    }
    event
}

fn shortcut(scancode: Scancode) -> Event {
    key_event(scancode, Mod::LCTRLMOD | Mod::LSHIFTMOD, true)
}

/// Chooses the entry of the open menu that is so far below the first one.
fn choose(player: &Player, downs: u32) {
    // Until it is drawn.
    let pause = || thread::sleep(Duration::from_millis(300));
    for keycode in (0..downs).map(|_| Keycode::Down).chain([Keycode::Return]) {
        pause();
        let mut event = press(Scancode::Return);
        if let Event::KeyDown { keycode: code, .. } = &mut event {
            *code = Some(keycode);
        }
        player.push(event);
    }
    pause();
}

fn click(x: f32, y: f32) -> Event {
    Event::MouseButtonDown {
        timestamp: 0,
        window_id: 0,
        which: 0,
        mouse_btn: MouseButton::Left,
        clicks: 1,
        x,
        y,
    }
}

fn focus(win_event: WindowEvent) -> Event {
    Event::Window {
        timestamp: 0,
        window_id: 0,
        win_event,
    }
}

const QUIT: Event = Event::Quit { timestamp: 0 };
const A: Key = Key::Board(4);
const B: Key = Key::Board(5);

fn down(key: Key) -> Input {
    Input::Key { key, down: true }
}

fn pictures_and_input(on: &mut On) {
    let outcome = session(on, false, |mut player| {
        player.play(0..12);
        player.wait_shown(12);

        player.push(press(Scancode::A));
        player.push(click(0.0, 0.0));
        player.push(mouse_move(1280.0, 720.0));
        player.push(key_event(Scancode::A, Mod::NOMOD, false));
        player.push(press(Scancode::B));
        player.expect(down(A));
        player.expect(Input::MouseMove { x: 0, y: 0 });
        player.expect(Input::Button {
            button: Button::Left,
            down: true,
        });
        player.expect(Input::MouseMove { x: 65535, y: 65535 });
        player.expect(Input::Key {
            key: A,
            down: false,
        });
        player.expect(down(B));
        // Heartbeats name what is held.
        player.wait(|event| match event {
            HostEvent::Input(Input::Heartbeat { keys, buttons }) => {
                (keys == [B] && buttons == [Button::Left]).then_some(())
            }
            _ => None,
        });

        player.push(focus(WindowEvent::FocusLost));
        player.expect(Input::ReleaseAll);
        player.push(press(Scancode::A));
        player.push(focus(WindowEvent::FocusGained));
        // Alt+F4 only closes this window.
        player.push(key_event(Scancode::F4, Mod::LALTMOD, true));
        player.push(press(Scancode::B));
        player.expect(down(B));

        // Closing with a key held.
        player.push(QUIT);
        player.expect(Input::ReleaseAll);
        player.wait_disconnected();
    });
    assert_eq!(outcome.end, End::Closed);
    assert_eq!(outcome.last.skipped, 0);
}

/// Opened with keys and with the title bar, in a window and in immersive mode.
fn the_menu(on: &mut On) {
    let title_bar = on.window.menu_asker();
    let outcome = session(on, false, move |mut player| {
        player.play(0..1);
        player.wait_shown(1);

        // What is held is released, and nothing goes to the host until it closes.
        player.push(press(Scancode::A));
        player.push(click(640.0, 360.0));
        player.expect(down(A));
        assert!(matches!(player.input(), Input::MouseMove { .. }));
        assert!(matches!(player.input(), Input::Button { .. }));
        player.push(shortcut(Scancode::M));
        player.expect(Input::ReleaseAll);
        player.push(press(Scancode::B));
        player.push(mouse_move(600.0, 300.0));
        player.push(key_event(Scancode::A, Mod::NOMOD, false));
        // Statistics.
        choose(&player, 2);
        player.push(key_event(Scancode::Return, Mod::NOMOD, false));
        player.push(press(Scancode::B));
        player.expect(down(B));

        // Mute.
        assert!(title_bar());
        player.expect(Input::ReleaseAll);
        choose(&player, 3);

        // Lock host, and the session goes on.
        player.push(shortcut(Scancode::M));
        player.expect(Input::ReleaseAll);
        choose(&player, 0);
        player.wait_lock_request();

        player.push(shortcut(Scancode::I));
        player.expect(Input::ReleaseAll);
        player.push(shortcut(Scancode::M));
        player.expect(Input::ReleaseAll);
        thread::sleep(Duration::from_millis(300));
        // The click beside it only closes it.
        player.push(click(640.0, 360.0));
        player.push(press(Scancode::B));
        player.expect(down(B));

        player.push(shortcut(Scancode::M));
        player.expect(Input::ReleaseAll);
        // Disconnect.
        choose(&player, 4);
        player.expect(Input::ReleaseAll);
        player.wait_disconnected();
    });
    assert_eq!(outcome.end, End::Disconnected);
    assert!(outcome.overlay && outcome.muted);
}

fn game_mouse(on: &mut On) {
    let outcome = session(on, false, |mut player| {
        player.play(0..1);
        player.wait_shown(1);
        player.push(shortcut(Scancode::M));
        player.expect(Input::ReleaseAll);
        assert!(!player.locked.load(Ordering::Relaxed));
        choose(&player, 1);
        player.expect(Input::ReleaseAll);
        player.wait_locked(true);
        // Clicks act wherever the mouse seems to be.
        player.push(motion(5.0, -3.0));
        player.push(click(-9.0, 0.0));
        player.expect(Input::MouseMotion { dx: 5, dy: -3 });
        player.expect(Input::Button {
            button: Button::Left,
            down: true,
        });

        // The menu frees the mouse, and closing it locks it again.
        player.push(shortcut(Scancode::M));
        player.expect(Input::ReleaseAll);
        player.wait_locked(false);
        player.push(motion(50.0, 50.0));
        player.push(shortcut(Scancode::M));
        player.wait_locked(true);
        player.push(motion(1.0, 1.0));
        player.expect(Input::MouseMotion { dx: 1, dy: 1 });

        player.push(shortcut(Scancode::M));
        player.expect(Input::ReleaseAll);
        choose(&player, 1);
        player.expect(Input::ReleaseAll);
        player.wait_locked(false);
        player.push(mouse_move(0.0, 0.0));
        player.expect(Input::MouseMove { x: 0, y: 0 });
        // It ends with it on.
        player.push(shortcut(Scancode::M));
        player.expect(Input::ReleaseAll);
        choose(&player, 1);
        player.push(QUIT);
        player.wait_disconnected();
    });
    // For a reconnect, but the window is free.
    assert!(outcome.game_mouse);
    assert!(!on.sdl.mouse().relative_mouse_mode(on.window.sdl_window()));

    // The first two entries are grey, so the first choice is the third one.
    let outcome = session(on, true, |mut player| {
        player.play(0..1);
        player.wait_shown(1);
        player.push(shortcut(Scancode::M));
        choose(&player, 0);
        player.push(QUIT);
        player.wait_disconnected();
    });
    assert!(!outcome.game_mouse && outcome.overlay);
}

/// Where the host has it, and only in game mouse mode and while the host shows it.
fn the_hosts_cursor_is_drawn(on: &mut On) {
    let window = &mut on.window;
    window.show("Test", (400, 200));
    let mut pictures = window.clear().unwrap();
    pictures.send(&Picture {
        width: 200,
        height: 100,
        y: &[16; 200 * 100],
        u: &[128; 100 * 50],
        v: &[128; 100 * 50],
        y_stride: 200,
        uv_stride: 100,
    });
    while window.shown() == 0 {
        window.wait(Duration::from_secs(1)).unwrap();
    }
    // The left and top edge of what is red.
    let red = |window: &mut Window| {
        let picture = window.read_back().unwrap();
        let picture = picture.convert_format(PixelFormat::RGBA32).unwrap();
        let (width, pitch) = (picture.width() as usize, picture.pitch() as usize);
        assert_eq!((width, picture.height()), (400, 200));
        picture.with_lock(|bytes| {
            let is_red = |at: &usize| bytes[at / width * pitch + at % width * 4] > 200;
            let first = (0..width * 200).find(is_red);
            first.map(|at| (at % width, at / width))
        })
    };
    let shape = CursorShape {
        width: 4,
        height: 4,
        hot_x: 0,
        hot_y: 0,
        picture: (200, 100),
        rgba: [255, 0, 0, 255].repeat(16),
    };
    window.set_cursor(&Cursor::Shape(shape)).unwrap();
    let place = Some(Place { x: 50, y: 20 });
    window.set_cursor(&Cursor::Place(place)).unwrap();
    assert_eq!(red(window), None);
    assert!(window.set_game_mouse(true).unwrap());
    assert_eq!(red(window), Some((100, 40)));
    window.set_cursor(&Cursor::Place(None)).unwrap();
    assert_eq!(red(window), None);
    window.let_go();
}

fn a_damaged_frame(on: &mut On) {
    let outcome = session(on, false, |mut player| {
        player.play(0..2);
        player.wait_shown(2);
        // Past the time in which the host ignores requests, so the first one gets through.
        thread::sleep(Duration::from_millis(220));
        let half = player.clip[2].len() / 2;
        let damaged = player.clip[2][..half].to_vec();
        player.send(false, &damaged);
        player.wait_keyframe_request();
        // And again, because no keyframe has come.
        player.wait_keyframe_request();
        // Useless without the damaged one.
        player.play(3..6);
        player.play(6..12);
        player.wait_shown(8);

        // Once the keyframe has come, it asks no more.
        let mut quiet = 0;
        player.wait(|event| {
            assert!(
                !matches!(event, HostEvent::KeyframeRequest),
                "it asked again"
            );
            quiet += u32::from(matches!(event, HostEvent::Alive));
            (quiet == 2).then_some(())
        });
        player.push(QUIT);
        player.wait_disconnected();
    });
    assert_eq!(outcome.last.skipped, 4);
}

fn no_typing_before_the_first_picture(on: &mut On) {
    session(on, false, |mut player| {
        let heartbeat = |event| match event {
            HostEvent::Input(Input::Heartbeat { keys, .. }) => {
                assert!(keys.is_empty());
                Some(())
            }
            HostEvent::Input(_) => panic!("input before the first picture"),
            _ => None,
        };
        // The window is open once the first one has come.
        player.wait(heartbeat);
        player.push(press(Scancode::A));
        // Heartbeats go all the same.
        player.wait(heartbeat);
        player.wait(heartbeat);
        player.play(0..1);
        player.wait_shown(1);
        // Still held, so it repeats.
        let mut repeat = press(Scancode::A);
        if let Event::KeyDown { repeat, .. } = &mut repeat {
            *repeat = true;
        }
        player.push(repeat);
        player.push(press(Scancode::B));
        player.expect(down(B));
        player.push(QUIT);
        player.wait_disconnected();
    });
}

fn a_stalled_loop(on: &mut On) {
    session(on, false, |mut player| {
        player.play(0..1);
        player.wait_shown(1);
        player.push(press(Scancode::A));
        player.expect(down(A));
        let release = key_event(Scancode::A, Mod::NOMOD, false);
        let waiting = vec![mouse_move(640.0, 360.0), release];
        player.stall.send(waiting).unwrap();
        let moved = player.input();
        assert!(matches!(moved, Input::MouseMove { .. }));
        // No overdue heartbeat in between, which would still name the key.
        let next = player.wait(|event| match event {
            HostEvent::Input(input) => Some(input),
            _ => None,
        });
        assert!(
            next == Input::Key {
                key: A,
                down: false
            },
            "the release did not come next"
        );
        player.push(QUIT);
        player.wait_disconnected();
    });
}

fn video_that_cannot_be_decoded(on: &mut On) {
    let outcome = session(on, false, |mut player| {
        player.send_damaged_keyframes(3);
        player.wait_disconnected();
    });
    let End::Undecodable(why) = outcome.end else {
        panic!("it ended in another way");
    };
    assert_eq!(why, "A video frame was damaged.");

    // With a picture to keep showing, it carries on.
    let outcome = session(on, false, |mut player| {
        player.play(0..1);
        player.wait_shown(1);
        player.send_damaged_keyframes(4);
        player.play(0..2);
        player.wait_shown(3);
        player.push(QUIT);
        player.wait_disconnected();
    });
    assert_eq!(outcome.end, End::Closed);
}

fn view_only(on: &mut On) {
    let outcome = session(on, true, |mut player| {
        player.play(0..1);
        player.wait_shown(1);
        for event in [
            press(Scancode::A),
            click(640.0, 360.0),
            mouse_move(600.0, 300.0),
            focus(WindowEvent::FocusLost),
            focus(WindowEvent::FocusGained),
        ] {
            player.push(event);
        }
        // Longer than two heartbeats.
        thread::sleep(Duration::from_millis(600));
        player.push(press(Scancode::B));
        player.push(QUIT);
        player.wait(|event| {
            assert!(!matches!(event, HostEvent::Input(_)), "it sent input");
            matches!(event, HostEvent::Disconnected { .. }).then_some(())
        });
    });
    assert_eq!(outcome.end, End::Closed);
}

fn taken_over(on: &mut On) {
    let outcome = session(on, false, |mut player| {
        player.play(0..1);
        let second = connect(&[player.host.address()], &key(), Request::TakeOver).unwrap();
        // The first one is gone, and does not come back.
        player.wait_disconnected();
        player.wait(|event| matches!(event, HostEvent::Connected).then_some(()));
        thread::sleep(Duration::from_millis(300));
        drop(second);
        player.wait_disconnected();
    });
    // Not compared as a whole: it names the user of this computer.
    assert!(matches!(outcome.end, End::TakenOver(_)));
}

fn the_host_stops(on: &mut On) {
    let outcome = session(on, false, |mut player| {
        player.play(0..3);
        player.wait_shown(3);
        // The cursor and the host's times arrive too.
        player.push(mouse_move(640.0, 360.0));
        player.host.send_cursor(Cursor::Place(None));
        player.host.send_stats(4_000);
        thread::sleep(Duration::from_millis(300));
    });
    let End::Lost(why) = outcome.end else {
        panic!("it ended in another way");
    };
    assert_eq!(why, "The other computer ended the connection.");
    assert_eq!(outcome.last.encoding, Some(Duration::from_millis(4)));
    assert!(outcome.hidden);
}

/// Lost in immersive and game mouse mode with a key and a button held, then back, then lost and cancelled. The
/// window is the one of a connection from the command line.
fn a_lost_connection(on: &mut On) {
    let On { sdl, window } = on;
    window.show("Test", SESSION_SIZE);
    while window.has_events() {
        window.wait(Duration::ZERO).unwrap();
    }
    let (host, events) = Host::listen(ANY, key()).unwrap();
    let address = host.address();
    let (tell, shown) = mpsc::channel();
    let user = sdl.event().unwrap().event_sender();
    let player = Player {
        host,
        events,
        window: sdl.event().unwrap().event_sender(),
        shown,
        clip: clip(),
        next: 0,
        stall: mpsc::channel().0,
        locked: Arc::default(),
    };
    let (cancelled, at_cancel) = mpsc::channel();
    let (dimmed, at_dimmed) = mpsc::channel();
    let script = thread::spawn(move || {
        let mut player = player;
        player.wait(|event| matches!(event, HostEvent::Connected).then_some(()));
        player.play(0..1);
        player.wait_shown(1);
        player.push(key_event(Scancode::I, Mod::LCTRLMOD | Mod::LSHIFTMOD, true));
        // For game mouse mode and for this.
        player.expect(Input::ReleaseAll);
        player.expect(Input::ReleaseAll);
        player.push(press(Scancode::A));
        player.push(click(640.0, 360.0));
        player.expect(down(A));

        // The host goes away, and somebody types and clicks at the dimmed picture.
        let (spare, events) = Host::listen(ANY, key()).unwrap();
        drop(std::mem::replace(&mut player.host, spare));
        player.events = events;
        at_dimmed.recv().unwrap();
        for scancode in [Scancode::B, Scancode::Escape, Scancode::Return] {
            player.push(press(scancode));
        }
        player.push(click(0.0, 0.0));
        thread::sleep(Duration::from_millis(500));
        (player.host, player.events) = Host::listen(address, key()).unwrap();
        player.wait(|event| matches!(event, HostEvent::Connected).then_some(()));
        (player.next, player.clip) = (0, clip());
        player.play(0..1);
        // Still held, so it repeats. Heartbeats name nothing.
        player.wait_shown(2);
        let mut held = press(Scancode::A);
        if let Event::KeyDown { repeat, .. } = &mut held {
            *repeat = true;
        }
        player.push(held);
        player.wait(|event| match event {
            HostEvent::Input(Input::Heartbeat { keys, buttons }) => {
                assert!(keys.is_empty() && buttons.is_empty());
                Some(())
            }
            HostEvent::Input(input) => {
                assert!(input == Input::ReleaseAll, "old input arrived");
                None
            }
            _ => None,
        });
        player.push(press(Scancode::B));
        let next = player.wait(|event| match event {
            HostEvent::Input(Input::Heartbeat { .. } | Input::ReleaseAll) => None,
            HostEvent::Input(input) => Some(input),
            _ => None,
        });
        assert!(next == down(B), "old input arrived");

        // Gone for good. Cancel is in the middle of the window.
        drop(player);
        let (width, height): (u32, u32) = at_dimmed.recv().unwrap();
        thread::sleep(Duration::from_millis(1000));
        for y in (height / 2 - 30..height / 2 + 70).step_by(10) {
            let at = (width as f32 / 2.0, y as f32);
            let release = Event::MouseButtonUp {
                timestamp: 0,
                window_id: 0,
                which: 0,
                mouse_btn: MouseButton::Left,
                clicks: 1,
                x: at.0,
                y: at.1,
            };
            for event in [mouse_move(at.0, at.1), click(at.0, at.1), release] {
                user.push_event(event).unwrap();
                thread::sleep(Duration::from_millis(30));
            }
        }
        // Ends the test if Cancel did not.
        if at_cancel.recv_timeout(Duration::from_secs(5)).is_err() {
            user.push_event(QUIT).unwrap();
            panic!("Cancel did nothing");
        }
    });

    let mut connected = connect(&[address], &key(), Request::Check).unwrap();
    let mut menu = Menu::for_command_line(
        ("127.0.0.1".into(), address.port()),
        Arc::new(key()),
        &[],
        None,
        None,
    );
    let mut total = 0;
    let mut report = |report: Report| {
        total += report.shown;
        // The script may be done already.
        let _ = tell.send(total);
    };
    let mut immersive = false;
    let mut options = Options {
        view_only: false,
        settings: Settings {
            immersive: false,
            ..Settings::default()
        },
        immersive_changed: &mut |on| immersive = on,
        stats: Some((Duration::from_millis(20), &mut report)),
        hardware_decoding: false,
        overlay: false,
        muted: false,
        game_mouse: true,
        guest: None,
        notice: None,
    };
    for round in 0..2 {
        let end = run(sdl, window, connected, &mut options).unwrap();
        assert!(matches!(end, End::Lost(_)));
        assert!(options.settings.immersive && options.game_mouse);
        // The last picture stays in the window, which keeps nothing of this computer's.
        assert!(!window.sdl_window().keyboard_grab() && !window.sdl_window().mouse_grab());
        assert!(!sdl.mouse().relative_mouse_mode(window.sdl_window()));
        assert!(window.letterbox().is_none());
        let picture = window.read_back().unwrap();
        let picture = picture.convert_format(PixelFormat::RGBA32).unwrap();
        assert!(picture.with_lock(|bytes| bytes.chunks(4).any(|pixel| pixel[..3] != [0; 3])));
        if round == 0 {
            // Still as large as in immersive mode.
            let size = window.sdl_window().size();
            dimmed.send(size).unwrap();
            connected = menu::reconnect(window, &mut menu, None)
                .unwrap()
                .expect("it gave up");
            assert_eq!(window.sdl_window().size(), size);
        } else {
            dimmed.send(window.sdl_window().size()).unwrap();
            break;
        }
    }
    assert!(menu::reconnect(window, &mut menu, None).unwrap().is_none());
    cancelled.send(()).unwrap();
    script.join().unwrap();
    assert!(immersive);
    window.clear().unwrap();
}

// One test, because SDL must stay on the thread that started it.
#[test]
fn sessions() {
    sdl3::hint::set("SDL_VIDEO_DRIVER", "dummy");
    sdl3::hint::set("SDL_AUDIO_DRIVER", "dummy");
    sdl3::hint::set("SDL_RENDER_DRIVER", "software");
    let sdl = sdl3::init().unwrap();
    let window = Window::open(&sdl, "Test", (480, 420)).unwrap();
    let on = &mut On { sdl, window };
    pictures_and_input(on);
    the_menu(on);
    game_mouse(on);
    the_hosts_cursor_is_drawn(on);
    no_typing_before_the_first_picture(on);
    a_stalled_loop(on);
    video_that_cannot_be_decoded(on);
    a_damaged_frame(on);
    view_only(on);
    taken_over(on);
    the_host_stops(on);
    a_lost_connection(on);
}
