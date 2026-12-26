//! Immersive mode in a window and in whole sessions over 127.0.0.1, with SDL's dummy video driver.
//! Events go in SDL's own queue. The dummy window has no real keyboard or mouse to hold.

use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use sdl3::Sdl;
use sdl3::event::Event;
use sdl3::keyboard::{Keycode, Mod, Scancode};
use sdl3::pixels::PixelFormat;
use sdl3::video::FullscreenType;
use wr_connect_client::connect::connect;
use wr_connect_client::immersive::message;
use wr_connect_client::session::{End, Options, run};
use wr_connect_client::stats::Report;
use wr_connect_client::window::Window;
use wr_connect_net::{Host, HostEvent, HostEvents};
use wr_connect_protocol::messages::{Input, Key};

mod common;
use common::{ANY, clip, frame, key};

const HOTKEY: Mod = Mod::LCTRLMOD.union(Mod::RSHIFTMOD);

fn press(scancode: Scancode, keymod: Mod) -> Event {
    Event::KeyDown {
        timestamp: 0,
        window_id: 0,
        // SDL cannot queue an event without one.
        keycode: Some(Keycode::A),
        scancode: Some(scancode),
        keymod,
        repeat: false,
        which: 0,
        raw: 0,
    }
}

fn down(usage: u8) -> Input {
    Input::Key {
        key: Key::Board(usage),
        down: true,
    }
}

/// The next input that is not a heartbeat, or `None` at the end.
fn input(events: &mut HostEvents) -> Option<Input> {
    loop {
        match events.wait().expect("the host ended") {
            HostEvent::Input(Input::Heartbeat { .. }) => {}
            HostEvent::Input(input) => return Some(input),
            HostEvent::Disconnected { .. } => return None,
            _ => {}
        }
    }
}

/// Runs a session that gets these events, after one picture if `picture`. Returns what the host
/// got and what was to be remembered.
fn session(
    sdl: &Sdl,
    (view_only, immersive, picture): (bool, bool, bool),
    typed: Vec<Event>,
) -> (Vec<Input>, Vec<bool>) {
    let (host, mut events) = Host::listen(ANY, key()).unwrap();
    let address = host.address();
    let window = sdl.event().unwrap().event_sender();
    let (tell, shown) = mpsc::channel();
    let script = thread::spawn(move || {
        while !matches!(events.wait(), Some(HostEvent::Connected)) {}
        if picture {
            host.send_frame(frame(0, true, 0, &clip()[0]));
        }
        while shown.recv_timeout(Duration::from_secs(5)).unwrap() != u64::from(picture) {}
        for event in typed {
            window.push_event(event).unwrap();
        }
        window.push_event(Event::Quit { timestamp: 0 }).unwrap();
        std::iter::from_fn(|| input(&mut events)).collect()
    });
    let connected = connect(&[address], &key(), false).unwrap();
    let mut total = 0;
    let mut report = |report: Report| {
        total += report.shown;
        let _ = tell.send(total);
    };
    let mut remembered = Vec::new();
    let options = Options {
        view_only,
        immersive,
        immersive_changed: &mut |on| remembered.push(on),
        stats: Some((Duration::from_millis(20), &mut report)),
    };
    assert_eq!(run(sdl, connected, options).unwrap(), End::Closed);
    (script.join().unwrap(), remembered)
}

fn the_hotkey_changes_what_is_sent(sdl: &Sdl) {
    let alt_f4 = || press(Scancode::F4, Mod::LALTMOD);
    let typed = vec![
        alt_f4(),
        press(Scancode::I, HOTKEY),
        alt_f4(),
        press(Scancode::B, Mod::NOMOD),
        press(Scancode::I, HOTKEY),
        alt_f4(),
    ];
    let (sent, remembered) = session(sdl, (false, true, true), typed);
    let release = || Input::ReleaseAll;
    // Turned on, turned off, turned on again, and closed.
    assert!(
        sent == [
            release(),
            down(0x3D),
            release(),
            down(5),
            release(),
            down(0x3D),
            release(),
        ]
    );
    assert_eq!(remembered, [false, true]);
}

fn the_hotkey_works_before_the_first_picture(sdl: &Sdl) {
    let typed = vec![press(Scancode::B, Mod::NOMOD), press(Scancode::I, HOTKEY)];
    let (sent, remembered) = session(sdl, (false, true, false), typed);
    assert!(sent.iter().all(|input| *input == Input::ReleaseAll));
    assert_eq!(remembered, [false]);
}

fn view_only_never_uses_it(sdl: &Sdl) {
    let typed = vec![press(Scancode::I, HOTKEY), press(Scancode::B, Mod::NOMOD)];
    let (sent, remembered) = session(sdl, (true, true, true), typed);
    assert!(sent.is_empty() && remembered.is_empty());
}

fn grabs(window: &mut Window) -> [bool; 3] {
    let window = window.sdl_window();
    let fullscreen = window.fullscreen_state() != FullscreenType::Off;
    [fullscreen, window.keyboard_grab(), window.mouse_grab()]
}

fn the_window_is_held_and_let_go(sdl: &Sdl) {
    let (mut window, _pictures) = Window::open(sdl, "test", 640, 360).unwrap();
    assert_eq!(grabs(&mut window), [false; 3]);
    window.set_immersive(true);
    assert_eq!(grabs(&mut window), [true; 3]);
    let hint = || sdl3::hint::get("SDL_WINDOWS_CLOSE_ON_ALT_F4");
    assert_eq!(hint().as_deref(), Some("0"));
    window.set_immersive(false);
    assert_eq!(grabs(&mut window), [false; 3]);
    assert_eq!(hint().as_deref(), Some("1"));
    window.set_immersive(true);
    window.let_go();
    assert_eq!(grabs(&mut window)[1..], [false; 2]);
}

/// How many pixels of the window are nearly white.
fn white(window: &mut Window) -> usize {
    let surface = window.read_back().unwrap();
    let surface = surface.convert_format(PixelFormat::RGB24).unwrap();
    surface.with_lock(|bytes| {
        let pixels = bytes.as_chunks::<3>().0.iter();
        pixels.filter(|rgb| rgb.iter().all(|c| *c > 250)).count()
    })
}

fn the_message_shows_without_a_picture_and_ends_on_time(sdl: &Sdl) {
    let (mut window, _pictures) = Window::open(sdl, "test", 1280, 720).unwrap();
    assert_eq!(white(&mut window), 0);
    let start = Instant::now();
    let end = start + Duration::from_secs(2);
    for on in [true, false] {
        window.show_message(message(on), end).unwrap();
        assert!(message(on).is_ascii());
        assert!(white(&mut window) > 1000);
        assert_eq!(window.message_end(), Some(end));
        let nearly = end - Duration::from_millis(1);
        window.expire_message(nearly).unwrap();
        assert!(white(&mut window) > 1000);
        window.expire_message(end).unwrap();
        assert_eq!(white(&mut window), 0);
        assert_eq!(window.message_end(), None);
    }
    // It still fits in a narrow window.
    window.sdl_window().set_size(200, 100).unwrap();
    window.show_message(message(true), end).unwrap();
    assert!(white(&mut window) > 100);
}

// One test, because SDL must stay on the thread that started it.
#[test]
fn immersive_mode() {
    sdl3::hint::set("SDL_VIDEO_DRIVER", "dummy");
    sdl3::hint::set("SDL_AUDIO_DRIVER", "dummy");
    sdl3::hint::set("SDL_RENDER_DRIVER", "software");
    let sdl = sdl3::init().unwrap();
    the_window_is_held_and_let_go(&sdl);
    the_message_shows_without_a_picture_and_ends_on_time(&sdl);
    the_hotkey_changes_what_is_sent(&sdl);
    the_hotkey_works_before_the_first_picture(&sdl);
    view_only_never_uses_it(&sdl);
}
