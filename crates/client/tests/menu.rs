//! The menu in memory, with SDL's dummy drivers, which also have a clipboard of their own. Events go
//! in SDL's own queue, and the settings and the key are in a folder of the test's own.

use std::ffi::{CString, OsString};
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use sdl3::Sdl;
use sdl3::event::{Event, EventSender};
use sdl3::keyboard::{Keycode, Mod, Scancode};
use sdl3::pixels::PixelFormat;
use sdl3::sys::events::{
    SDL_EVENT_RENDER_DEVICE_RESET, SDL_EVENT_TEXT_INPUT, SDL_Event, SDL_PushEvent,
    SDL_TextInputEvent,
};
use wr_connect_client::args::{self, Begin, Command};
use wr_connect_client::attempt::{Attempt, Newest, Trouble, Waiting};
use wr_connect_client::connect::{KEY_FILE, connect, read_key, save_key};
use wr_connect_client::menu::{Menu, Screen, TITLE, Wish, run, wait_for};
use wr_connect_client::settings::{SETTINGS_FILE, Settings};
use wr_connect_client::ui::Ui;
use wr_connect_client::update::{self, Found, Next, Progress, Updates};
use wr_connect_client::window::Window;
use wr_connect_net::{Host, HostEvent, HostEvents};
use wr_connect_protocol::handshake::{HostKey, Request};
use wr_connect_update::state::Failure;
use wr_connect_update::status::UpdateStatus;

mod common;
use common::{ANY, clip, frame, key};

const LIMIT: Duration = Duration::from_secs(10);
const PAUSE: Duration = Duration::from_millis(60);

fn folder(name: &str) -> PathBuf {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&folder);
    folder
}

/// Somebody at the keyboard, with a little time after each thing for the menu to draw.
struct User(EventSender);

/// They close the window at the end, also when the test fails.
impl Drop for User {
    fn drop(&mut self) {
        let _ = self.0.push_event(Event::Quit { timestamp: 0 });
    }
}

impl User {
    fn push(&self, event: Event) {
        self.0.push_event(event).unwrap();
        thread::sleep(PAUSE);
    }

    fn press(&self, keycode: Keycode, keymod: Mod) {
        self.push(key_down(keycode, keymod));
    }

    fn write(&self, text: &str) {
        // The crate cannot queue these. SDL does not copy the text, so it is never freed.
        let mut event = SDL_Event {
            text: SDL_TextInputEvent {
                r#type: SDL_EVENT_TEXT_INPUT,
                text: CString::new(text).unwrap().into_raw(),
                ..Default::default()
            },
        };
        // SAFETY: the event is complete, and SDL copies it.
        assert!(unsafe { SDL_PushEvent(&mut event) });
        thread::sleep(PAUSE);
    }
}

fn key_down(keycode: Keycode, keymod: Mod) -> Event {
    Event::KeyDown {
        timestamp: 0,
        window_id: 0,
        keycode: Some(keycode),
        // The menu does not look at it, but SDL needs one.
        scancode: Some(Scancode::A),
        keymod,
        repeat: false,
        which: 0,
        raw: 0,
    }
}

/// Waits until a client is connected.
fn connected(events: &mut HostEvents) {
    let end = Instant::now() + LIMIT;
    while !matches!(events.wait().expect("the host ended"), HostEvent::Connected) {
        assert!(Instant::now() < end, "nobody connected");
    }
}

/// egui's triangles arrive in the window with the right colours.
fn the_painter_draws(sdl: &Sdl) {
    let mut window = Window::open(sdl, TITLE, (300, 200)).unwrap();
    let mut ui = Ui::new(&window);
    let show = |ui: &mut egui::Ui| {
        let square = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(100.0, 100.0));
        let painter = ui.painter();
        painter.rect_filled(square, 0, egui::Color32::from_rgb(200, 100, 50));
        // Lets through half of what is below: black. Not a rectangle, because SDL's software renderer
        // draws those darker.
        let half = egui::Color32::from_white_alpha(128);
        painter.circle_filled(egui::pos2(150.0, 50.0), 40.0, half);
        let font = egui::FontId::proportional(80.0);
        let (at, white) = (egui::pos2(200.0, 0.0), egui::Color32::WHITE);
        painter.text(at, egui::Align2::LEFT_TOP, "M", font, white);
    };
    ui.draw(&mut window, show).unwrap();
    // The second time is after the graphics driver restarted.
    for _ in 0..2 {
        let pixels = window.read_back().unwrap();
        let pixels = pixels.convert_format(PixelFormat::RGBA32).unwrap();
        let pitch = pixels.pitch() as usize;
        let near = |(x, y): (u32, u32), wanted: [u8; 3]| {
            let start = y as usize * pitch + x as usize * 4;
            let [r, g, b] = pixels.with_lock(|bytes| [0, 1, 2].map(|part| bytes[start + part]));
            let off = |(is, wanted): (u8, u8)| is.abs_diff(wanted) <= 2;
            [r, g, b].into_iter().zip(wanted).all(off)
        };
        assert!(near((50, 50), [200, 100, 50]));
        assert!(near((150, 50), [128; 3]));
        assert!(near((50, 150), [0; 3]));
        let mut letter = (200..300).flat_map(|x| (0..100).map(move |y| (x, y)));
        assert!(letter.any(|at| near(at, [255; 3])));
        let mut reset = SDL_Event {
            r#type: SDL_EVENT_RENDER_DEVICE_RESET.into(),
        };
        // SAFETY: SDL copies the event, which has nothing but its type.
        assert!(unsafe { SDL_PushEvent(&mut reset) });
        while window.has_events() {
            window.wait(Duration::ZERO).unwrap();
        }
    }
}

/// The invite for a new user, the address beside a key file, and a saved host as before.
fn the_first_screen_fits_what_is_saved() {
    let folder = folder("menu-first");
    let opens = || Menu::new(Some(folder.clone())).screen;
    assert!(matches!(opens(), Screen::Invite));
    save_key(&folder.join(KEY_FILE), &key()).unwrap();
    assert!(matches!(opens(), Screen::Host));
    fs::write(folder.join(SETTINGS_FILE), "host=my-pc").unwrap();
    assert!(matches!(opens(), Screen::Ready));
}

/// The key in the wrong box, and with a mistake in the right one.
fn no_error_repeats_a_key() {
    let folder = folder("menu-errors");
    let mut menu = Menu::new(Some(folder.clone()));
    menu.grant(Wish::ChangeHost, || true);
    let typed = key().to_text();
    let mistake = typed.replacen("07", "08", 1);
    for (address, key) in [
        (typed.as_str(), typed.as_str()),
        ("my-pc", &mistake),
        ("my-pc", &typed[..40]),
        (&format!("my-pc {typed}"), &typed),
    ] {
        (menu.address, menu.key) = (address.into(), key.into());
        menu.grant(Wish::Connect, || true);
        assert!(matches!(menu.screen, Screen::Host), "it connected");
        let why = menu.note().expect("it said nothing");
        assert!(!why.contains("0707") && !why.contains("0807"), "{why}");
    }
    assert!(!folder.exists());
}

/// Ctrl+Z does not show a key that was typed in the wrong box, and does nothing in the key's box.
fn a_key_does_not_come_back(sdl: &Sdl) {
    let window = &mut Window::open(sdl, TITLE, (480, 420)).unwrap();
    let mut ui = Ui::new(window);
    let mut menu = Menu::new(None);
    let mut handle = |menu: &mut Menu, events: Vec<Event>| {
        events.iter().for_each(|event| ui.event(event, window));
        // egui makes a point to go back to once nothing has changed for a second.
        for pause in [0, 1100, 0] {
            thread::sleep(Duration::from_millis(pause));
            let show = |ui: &mut egui::Ui| {
                menu.show(ui);
            };
            ui.draw(window, show).unwrap();
        }
    };
    let write = |text: &str| Event::TextInput {
        timestamp: 0,
        window_id: 0,
        text: text.into(),
    };
    let undo = || key_down(Keycode::Z, Mod::LCTRLMOD);

    handle(&mut menu, vec![]);
    handle(&mut menu, vec![write(&key().to_text())]);
    assert!(menu.address == key().to_text());
    menu.grant(Wish::Connect, || true);
    handle(&mut menu, vec![]);
    handle(&mut menu, vec![undo()]);
    assert!(menu.address.is_empty(), "the key came back");

    handle(&mut menu, vec![key_down(Keycode::Tab, Mod::NOMOD)]);
    handle(&mut menu, vec![write("12")]);
    handle(&mut menu, vec![write("34")]);
    handle(&mut menu, vec![undo()]);
    assert_eq!(menu.key, "1234");
}

/// The host refuses the saved key and a typed one, and then the right one is pasted over some digits.
/// The session is lost, comes back by itself, is ended in its menu, and the next one is taken over.
fn from_the_menu_to_a_session_and_back(sdl: &Sdl) {
    let folder = folder("menu");
    save_key(&folder.join(KEY_FILE), &old_key()).unwrap();
    let user = User(sdl.event().unwrap().event_sender());
    let script: JoinHandle<()> = thread::spawn({
        let folder = folder.clone();
        move || play_user(user, &folder)
    });
    // With the dummy driver this is SDL's own, not the computer's.
    let clipboard = sdl.video().unwrap().clipboard();
    assert_eq!(sdl.video().unwrap().current_video_driver(), "dummy");
    clipboard.set_clipboard_text(&key().to_text()).unwrap();
    run(sdl, Some(&folder), None, None, Begin::Fresh).unwrap();
    script.join().unwrap();
}

/// Good for another host.
fn old_key() -> HostKey {
    HostKey::from_random([9; 32])
}

/// Once the host has refused the key. The address is still there, so on to the key.
fn change_host(user: &User) {
    thread::sleep(Duration::from_millis(700));
    user.press(Keycode::Tab, Mod::NOMOD);
    user.press(Keycode::Return, Mod::NOMOD);
    user.press(Keycode::Tab, Mod::NOMOD);
}

fn play_user(user: User, folder: &Path) {
    let (host, mut events) = Host::listen(ANY, key()).unwrap();
    let address: SocketAddr = host.address();
    let (none, ctrl) = (Mod::NOMOD, Mod::LCTRLMOD);
    let key_file = folder.join(KEY_FILE);
    let settings_file = folder.join(SETTINGS_FILE);
    // Until the window is open.
    thread::sleep(Duration::from_millis(700));

    // The saved key is wrong, and so is the first one that is typed.
    user.write(&address.to_string());
    user.press(Keycode::Return, none);
    change_host(&user);
    user.write(&HostKey::from_random([8; 32]).to_text());
    user.press(Keycode::Return, none);
    change_host(&user);
    assert!(read_key(&key_file).unwrap().to_text() == old_key().to_text());
    assert!(!settings_file.exists());

    user.write("1234");
    user.press(Keycode::V, ctrl);
    user.press(Keycode::Return, none);
    connected(&mut events);
    host.send_frame(frame(0, true, 0, &clip()[0]));
    thread::sleep(Duration::from_millis(500));
    assert!(read_key(&key_file).unwrap().to_text() == key().to_text());
    let saved = Settings::load(&settings_file);
    assert_eq!(saved.host, Some(address.to_string()));

    // The host stops, and starts again.
    drop(host);
    drop(events);
    thread::sleep(Duration::from_millis(1500));
    let (host, mut events) = Host::listen(address, key()).unwrap();
    connected(&mut events);
    host.send_frame(frame(0, true, 0, &clip()[0]));
    thread::sleep(Duration::from_millis(500));

    // The user disconnects, which it does not undo by itself.
    let mut shortcut = key_down(Keycode::M, Mod::LCTRLMOD | Mod::LSHIFTMOD);
    if let Event::KeyDown { scancode, .. } = &mut shortcut {
        *scancode = Some(Scancode::M);
    }
    user.push(shortcut);
    thread::sleep(Duration::from_millis(300));
    // To the last entry.
    for _ in 0..4 {
        user.press(Keycode::Down, none);
    }
    user.press(Keycode::Return, none);
    stays_away(&mut events, 3);
    user.press(Keycode::Return, none);
    connected(&mut events);

    // Somebody takes over, and leaves. That was meant, so it does not come back.
    let second = connect(&[address], &key(), Request::TakeOver).unwrap();
    connected(&mut events);
    drop(second);
    stays_away(&mut events, 4);
}

/// The client disconnects, or has, and does not come back.
fn stays_away(events: &mut HostEvents, most: u32) {
    let mut seconds = 0;
    while seconds < most {
        match events.wait().unwrap() {
            HostEvent::Alive => seconds += 1,
            HostEvent::Connected => panic!("it connected again"),
            _ => {}
        }
    }
}

/// Finds an update at the given look, the first being 1, and remembers the words for the new client.
#[derive(Default)]
struct Fake {
    at: u32,
    no_answer: bool,
    looks: AtomicU32,
    proofs: AtomicU32,
    words: Arc<Mutex<Vec<OsString>>>,
}

impl Updates for Fake {
    fn on_trial(&self) -> bool {
        false
    }

    fn prove(&self) {
        self.proofs.fetch_add(1, Ordering::Relaxed);
    }

    fn look(&self, show: &dyn Fn(Progress)) -> Found {
        show(Some(("9.0.0".parse().unwrap(), 50)));
        thread::sleep(PAUSE);
        if self.looks.fetch_add(1, Ordering::Relaxed) + 1 != self.at {
            return match self.no_answer {
                true => Found::NoAnswer("GitHub did not answer in time.".into()),
                false => Found::Nothing,
            };
        }
        let words = self.words.clone();
        Found::Ready(Box::new(move |given| {
            *words.lock().unwrap() = given.to_vec();
            Ok(())
        }))
    }
}

/// The user is told why there is no update, and no answer sounds different from a bad one.
fn trouble_has_plain_words(sdl: &Sdl) {
    struct Bad;
    impl Updates for Bad {
        fn on_trial(&self) -> bool {
            false
        }
        fn prove(&self) {}
        fn look(&self, _: &dyn Fn(Progress)) -> Found {
            Found::Failed("The release is not signed.".into())
        }
    }
    let silent = Fake {
        no_answer: true,
        ..Default::default()
    };
    let cases: [(Arc<dyn Updates>, &str, &str); 2] = [
        (Arc::new(silent), "could not look", "did not answer"),
        (Arc::new(Bad), "could not be updated", "not signed"),
    ];
    let mut window = Window::open(sdl, TITLE, (480, 420)).unwrap();
    for (updates, what, why) in cases {
        let mut ui = Ui::new(&window);
        match update::run(&mut window, &mut ui, &updates, &[]).unwrap() {
            Next::GoOn(Some(trouble)) => {
                assert!(trouble.what.contains(what) && trouble.why.contains(why));
            }
            _ => panic!("no trouble"),
        }
    }
}

/// Also while drawing takes longer than the pause between two pictures and egui wants the next one
/// at once.
fn events_do_not_wait_for_slow_drawing(sdl: &Sdl) {
    let mut window = Window::open(sdl, TITLE, (480, 420)).unwrap();
    let mut ui = Ui::new(&window);
    let drawn = AtomicU32::new(0);
    ui.context().on_end_pass(
        "slow",
        Arc::new(move |ui| {
            assert!(
                drawn.fetch_add(1, Ordering::Relaxed) < 100,
                "events have to wait"
            );
            thread::sleep(Duration::from_millis(20));
            ui.ctx().request_repaint();
        }),
    );
    let close = Event::Quit { timestamp: 0 };
    sdl.event()
        .unwrap()
        .event_sender()
        .push_event(close)
        .unwrap();
    let updates: Arc<dyn Updates> = Arc::new(Fake::default());
    let next = update::run(&mut window, &mut ui, &updates, &[]).unwrap();
    assert!(matches!(next, Next::End));
}

/// Runs the client until it is updated while somebody does `script`. Returns how the new one begins.
fn updated(sdl: &Sdl, folder: &Path, at: u32, script: impl FnOnce(&User) + Send) -> Begin {
    let fake = Arc::new(Fake {
        at,
        no_answer: true,
        ..Default::default()
    });
    let user = User(sdl.event().unwrap().event_sender());
    thread::scope(|scope| {
        let script = scope.spawn(move || {
            thread::sleep(Duration::from_millis(900));
            script(&user);
            // It ends by itself. Closing the window would be the user's doing.
            std::mem::forget(user);
        });
        run(sdl, Some(folder), Some(fake.clone()), None, Begin::Fresh).unwrap();
        script.join().unwrap();
    });
    assert_eq!(fake.looks.load(Ordering::Relaxed), at);
    // At launch, looking is the proof.
    assert!(at == 1 || fake.proofs.load(Ordering::Relaxed) > 0);
    let words = fake.words.lock().unwrap().clone();
    assert!(!format!("{words:?}").contains(&key().to_text()[..8]));
    match args::parse(words) {
        Ok(Command::Window(begin)) => begin,
        other => panic!("{other:?}"),
    }
}

/// At launch, and on Connect with a saved and with a typed key.
fn an_update_goes_on_by_itself(sdl: &Sdl) {
    let folder = folder("menu-update");
    assert_eq!(updated(sdl, &folder, 1, |_| {}), Begin::Updated);

    let (host, mut events) = Host::listen(ANY, key()).unwrap();
    let address = host.address().to_string();
    // The key is typed and not saved, so it has to be typed again.
    let begin = updated(sdl, &folder, 2, |user| {
        // Enter an address.
        user.press(Keycode::Tab, Mod::LSHIFTMOD);
        user.press(Keycode::Return, Mod::NOMOD);
        user.write(&address);
        user.press(Keycode::Tab, Mod::NOMOD);
        user.write(&key().to_text());
        user.press(Keycode::Return, Mod::NOMOD);
    });
    assert_eq!(begin, Begin::AskKey(address.clone()));
    let mut menu = Menu::new(Some(folder.clone()));
    menu.resume(address.clone(), true);
    assert!(menu.address == address && menu.note().unwrap().contains("once more"));

    // It then connects without looking, which could fail again and ask for the key for ever. Only
    // the next time it looks.
    let user = User(sdl.event().unwrap().event_sender());
    let fake = Arc::new(Fake {
        at: 1,
        ..Default::default()
    });
    let script = thread::spawn(move || {
        thread::sleep(Duration::from_millis(900));
        user.write(&HostKey::from_random([8; 32]).to_text());
        user.press(Keycode::Return, Mod::NOMOD);
        // The host refuses that key. The button then is to try again.
        thread::sleep(Duration::from_millis(1200));
        user.press(Keycode::Return, Mod::NOMOD);
        std::mem::forget(user);
    });
    run(sdl, Some(&folder), Some(fake.clone()), None, begin).unwrap();
    script.join().unwrap();
    assert_eq!(fake.looks.load(Ordering::Relaxed), 1);
    let words = format!("{:?}", fake.words.lock().unwrap());
    assert!(words.contains("--menu-ask-key"), "{words}");

    save_key(&folder.join(KEY_FILE), &key()).unwrap();
    let begin = updated(sdl, &folder, 2, |user| {
        user.write(&address);
        user.press(Keycode::Return, Mod::NOMOD);
    });
    assert_eq!(begin, Begin::Connect(address.clone()));

    // The new client connects without looking for an update, and without the user.
    let user = User(sdl.event().unwrap().event_sender());
    let script = thread::spawn(move || {
        connected(&mut events);
        host.send_frame(frame(0, true, 0, &clip()[0]));
        thread::sleep(Duration::from_millis(300));
        drop(user);
    });
    let fake = Arc::new(Fake::default());
    run(sdl, Some(&folder), Some(fake.clone()), None, begin).unwrap();
    script.join().unwrap();
    assert_eq!(fake.looks.load(Ordering::Relaxed), 0);
    assert!(fake.proofs.load(Ordering::Relaxed) > 0);
    let saved = Settings::load(&folder.join(SETTINGS_FILE));
    assert_eq!(saved.host, Some(address));
}

/// The other version of a host in these tests.
fn play(version: &str, at: SocketAddr) -> (Host, HostEvents) {
    Host::listen_as(version.parse().unwrap(), at, key()).unwrap()
}

/// Runs the client with this host until the user closes the window.
fn with_host(
    sdl: &Sdl,
    address: SocketAddr,
    newest: Option<Newest>,
    script: impl FnOnce(&User) + Send,
) {
    let folder = folder("menu-versions");
    save_key(&folder.join(KEY_FILE), &key()).unwrap();
    let user = User(sdl.event().unwrap().event_sender());
    thread::scope(|scope| {
        scope.spawn(move || script(&user));
        let begin = Begin::Connect(address.to_string());
        run(sdl, Some(&folder), None, newest, begin).unwrap();
    });
}

/// The older host is asked once, goes away, and comes back with the same version. Then there is a
/// session without the user.
fn an_older_host_is_updated(sdl: &Sdl) {
    let (host, mut events) = play("0.0.1", ANY);
    let address = host.address();
    with_host(sdl, address, None, move |_user| {
        let mut checks = 0;
        let end = Instant::now() + Duration::from_secs(4);
        while Instant::now() < end {
            match events.wait().unwrap() {
                HostEvent::Check => checks += 1,
                HostEvent::Alive => {}
                _ => panic!("something else came from a client of another version"),
            }
        }
        assert_eq!(checks, 1);
        drop(host);
        drop(events);
        let (host, mut events) = Host::listen(address, key()).unwrap();
        connected(&mut events);
        host.send_frame(frame(0, true, 0, &clip()[0]));
        thread::sleep(Duration::from_millis(300));
    });
}

/// *Try again* asks for the version that failed.
fn try_again_reaches_the_host(sdl: &Sdl) {
    let (host, mut events) = play("0.0.1", ANY);
    host.set_update_status(UpdateStatus {
        rolled_back: Some(Failure {
            version: "9.0.0".parse().unwrap(),
            reason: "It did not start.".into(),
        }),
        ..Default::default()
    });
    with_host(sdl, host.address(), None, move |user| {
        let mut wait = |retry: bool| {
            let end = Instant::now() + LIMIT;
            loop {
                match events.wait().unwrap() {
                    HostEvent::Check if !retry => break,
                    HostEvent::Retry if retry => break,
                    _ => assert!(Instant::now() < end, "it did not ask"),
                }
            }
        };
        wait(false);
        thread::sleep(Duration::from_millis(500));
        user.press(Keycode::Return, Mod::NOMOD);
        wait(true);
        // Escape cancels the waiting, or closing the window would take longer.
        thread::sleep(Duration::from_millis(500));
        user.press(Keycode::Escape, Mod::NOMOD);
    });
}

/// From the command line there is no window before the host has to update.
fn waiting_without_the_menu_can_be_closed(sdl: &Sdl) {
    let (host, _events) = play("0.0.1", ANY);
    let address = ("127.0.0.1".into(), host.address().port());
    let key = Arc::new(key());
    let (attempt, thread) =
        Attempt::start(address, key, Request::Check, None, false, None, || true);
    let user = User(sdl.event().unwrap().event_sender());
    let script = thread::spawn(move || {
        thread::sleep(Duration::from_millis(1500));
        drop(user);
    });
    let result = wait_for(|| Ok(sdl.clone()), &attempt).unwrap();
    assert!(matches!(result, Err(Trouble::Cancelled)));
    let looking = "The host is looking for an update.";
    assert_eq!(attempt.waiting(), Some(Waiting::Updating(looking.into())));
    script.join().unwrap();
    // It hears of that, and does not go on for minutes.
    drop(attempt);
    let start = Instant::now();
    thread.join().unwrap();
    assert!(start.elapsed() < Duration::from_secs(2));
}

/// Draws the screen that the menu is on after connecting, and returns why it failed.
fn why_it_failed(menu: &mut Menu) -> String {
    let end = Instant::now() + LIMIT;
    while matches!(menu.screen, Screen::Connecting) {
        assert!(menu.connected().is_none());
        assert!(Instant::now() < end, "it still waits");
        thread::sleep(PAUSE);
    }
    match &menu.screen {
        Screen::Failed { why, .. } => why.clone(),
        _ => panic!("it did not fail"),
    }
}

fn a_newer_host_and_a_test_build_have_plain_words() {
    let fail = |host: &Host, newest: Option<Newest>| {
        let mut menu = Menu::new(None);
        menu.newest = newest;
        menu.address = host.address().to_string();
        menu.key = key().to_text();
        menu.grant(Wish::Connect, || true);
        why_it_failed(&mut menu)
    };
    let (host, _events) = play("99.0.0", ANY);
    let why = fail(&host, None);
    assert!(
        why.contains("newer version 99.0.0") && why.contains("Setup.exe"),
        "{why}"
    );

    let (host, _events) = play("0.0.1", ANY);
    let why = fail(&host, Some(|| "0.0.2".parse().ok()));
    assert!(why.contains("newest release is 0.0.2"), "{why}");
}

// One test, because SDL must stay on the thread that started it.
#[test]
fn the_menu() {
    sdl3::hint::set("SDL_VIDEO_DRIVER", "dummy");
    sdl3::hint::set("SDL_AUDIO_DRIVER", "dummy");
    sdl3::hint::set("SDL_RENDER_DRIVER", "software");
    the_first_screen_fits_what_is_saved();
    no_error_repeats_a_key();
    a_newer_host_and_a_test_build_have_plain_words();
    let sdl = sdl3::init().unwrap();
    the_painter_draws(&sdl);
    a_key_does_not_come_back(&sdl);
    from_the_menu_to_a_session_and_back(&sdl);
    trouble_has_plain_words(&sdl);
    events_do_not_wait_for_slow_drawing(&sdl);
    an_update_goes_on_by_itself(&sdl);
    an_older_host_is_updated(&sdl);
    try_again_reaches_the_host(&sdl);
    waiting_without_the_menu_can_be_closed(&sdl);
}
