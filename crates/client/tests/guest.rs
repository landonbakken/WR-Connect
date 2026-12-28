//! A guest from pasting an invite to a session and back, with a made-up `wr-connect-guest.exe`: a
//! copy of this test, which passes packets on to a host on this computer instead of a tailnet. Every
//! key is made up, and everything listens only on 127.0.0.1.
//!
//! It has no test harness, because the copy must not run tests.

use std::ffi::OsString;
use std::fs;
use std::io::{self, BufRead, Write};
use std::net::{SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::exit;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use sdl3::Sdl;
use sdl3::clipboard::ClipboardUtil;
use sdl3::event::{Event, EventSender};
use sdl3::keyboard::{Keycode, Mod, Scancode};
use serde_json::Value;
use wr_connect_client::args::{self, Begin, Command};
use wr_connect_client::connect::{KEY_FILE, read_key, save_key};
use wr_connect_client::guest::{Guest, PROGRAM, Why};
use wr_connect_client::menu::{Menu, Screen, Wish, run_menu};
use wr_connect_client::settings::{SETTINGS_FILE, Settings};
use wr_connect_client::tailscale::Route;
use wr_connect_client::update::{Found, Progress, Updates};
use wr_connect_net::{Host, HostEvent, HostEvents};
use wr_connect_protocol::handshake::HostKey;

mod common;
use common::{ANY, clip, frame, key};

const LIMIT: Duration = Duration::from_secs(40);
const PAUSE: Duration = Duration::from_millis(60);
const AUTH: &str = "tskey-auth-MadeUpForATest-0000";
/// The address of the host in the invites. Nothing is ever sent there.
const HOST: &str = "100.64.0.1";

fn main() {
    let exe = std::env::current_exe().unwrap();
    if exe.file_name().unwrap() == PROGRAM {
        return made_up_program();
    }
    if cfg!(not(windows)) {
        return println!("The guest's program is only for Windows yet.");
    }
    sdl3::hint::set("SDL_VIDEO_DRIVER", "dummy");
    sdl3::hint::set("SDL_AUDIO_DRIVER", "dummy");
    sdl3::hint::set("SDL_RENDER_DRIVER", "software");
    each_failure_has_plain_words();
    an_invite_replaces_only_when_asked();
    the_program_says_whether_it_is_relayed();
    let sdl = sdl3::init().unwrap();
    from_an_invite_to_a_session_and_back(&sdl);
    an_invite_survives_an_update(&sdl);
    println!("The guest's tests passed.");
}

/// What it does is in files beside its folder: "plan" is what it says in place of working, "die" ends
/// it, and it adds a line to "log" for each start.
fn made_up_program() {
    let mut lines = io::stdin().lock().lines();
    let start: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
    let folder = PathBuf::from(start["folder"].as_str().unwrap());
    let beside = |name: &str| folder.with_extension(name);
    let say = |line: &str| {
        println!("{line}");
        io::stdout().flush().unwrap();
    };
    let auth = start["auth_key"].as_str();
    assert!(auth.is_none_or(|auth| auth == AUTH) && start["host"] == HOST);
    let mut log = fs::File::options();
    let mut log = log.append(true).create(true).open(beside("log")).unwrap();
    let with = if auth.is_some() { "with" } else { "without" };
    writeln!(log, "{with}").unwrap();

    let state = folder.join("state");
    say(r#"{"state":"joining"}"#);
    let plan = fs::read_to_string(beside("plan")).unwrap_or_default();
    let joins = plan.is_empty() || plan.contains("\"host\"");
    if joins && auth.is_none() && !state.exists() {
        say(r#"{"state":"failed","why":"key"}"#);
        exit(1);
    }
    if joins {
        fs::create_dir_all(&folder).unwrap();
        fs::write(&state, "joined").unwrap();
    }
    if plan == "wait" {
        // Until the client hangs up.
        lines.count();
        exit(0);
    }
    if !plan.is_empty() {
        say(&plan);
        exit(1);
    }

    let local = UdpSocket::bind(ANY).unwrap();
    let far = UdpSocket::bind(ANY).unwrap();
    let host = SocketAddr::new(ANY.ip(), start["port"].as_u64().unwrap() as u16);
    let client = AtomicU16::new(0);
    let port = local.local_addr().unwrap().port();
    say(&format!(r#"{{"state":"ready","port":{port}}}"#));
    say(r#"{"route":"relayed"}"#);
    thread::scope(|scope| {
        // Errors are only that nobody listens there just now.
        scope.spawn(|| {
            let mut packet = [0; 2048];
            loop {
                if let Ok((length, from)) = local.recv_from(&mut packet)
                    && from.port() == client.load(Ordering::Relaxed)
                {
                    let _ = far.send_to(&packet[..length], host);
                }
            }
        });
        scope.spawn(|| {
            let mut packet = [0; 2048];
            loop {
                if let Ok((length, from)) = far.recv_from(&mut packet)
                    && from == host
                {
                    let to = SocketAddr::new(ANY.ip(), client.load(Ordering::Relaxed));
                    let _ = local.send_to(&packet[..length], to);
                }
            }
        });
        scope.spawn(|| {
            while fs::remove_file(beside("die")).is_err() {
                thread::sleep(PAUSE);
            }
            // The plan may be a reason by now.
            let why = fs::read_to_string(beside("plan")).unwrap_or_default();
            if !why.is_empty() {
                say(&why);
            }
            exit(1);
        });
        for line in lines {
            let line: Value = serde_json::from_str(&line.unwrap()).unwrap();
            client.store(line["client"].as_u64().unwrap() as u16, Ordering::Relaxed);
        }
        exit(0);
    });
}

/// A new user of this computer, whose files are in a folder of the test's own.
struct Place {
    folder: PathBuf,
    program: PathBuf,
}

impl Place {
    fn new(name: &str) -> Self {
        let above = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = fs::remove_dir_all(&above);
        let folder = above.join("user");
        fs::create_dir_all(&folder).unwrap();
        let program = above.join(PROGRAM);
        fs::copy(std::env::current_exe().unwrap(), &program).unwrap();
        Self { folder, program }
    }

    fn menu(&self) -> Menu {
        let mut menu = Menu::new(Some(self.folder.clone()));
        menu.guest_program = self.program.clone();
        menu
    }

    fn plan(&self, line: &str) {
        fs::write(self.folder.join("guest.plan"), line).unwrap();
    }

    /// A line for each start.
    fn log(&self) -> Vec<String> {
        let log = fs::read_to_string(self.folder.join("guest.log")).unwrap_or_default();
        log.lines().map(str::to_owned).collect()
    }

    fn settings(&self) -> Settings {
        Settings::load(&self.folder.join(SETTINGS_FILE))
    }

    fn assert_saved(&self, port: u16) {
        let settings = self.settings();
        assert!(settings.invited);
        assert_eq!(settings.host, Some(format!("{HOST}:{port}")));
        assert!(read_key(&self.folder.join(KEY_FILE)).unwrap().to_text() == key().to_text());
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(self.program.parent().unwrap());
    }
}

/// Made in the owner's menu.
fn invite(port: u16) -> String {
    let place = Place::new("guest-owner");
    save_key(&place.folder.join(KEY_FILE), &key()).unwrap();
    let mut settings = Settings {
        host: Some("192.0.2.1".into()),
        ..Settings::default()
    };
    settings.save(&place.folder.join(SETTINGS_FILE)).unwrap();
    let make = |auth: &str| {
        let mut menu = place.menu();
        menu.grant(Wish::NewInvite, || true);
        menu.secret = auth.into();
        menu.grant(Wish::CopyInvite, || true);
        let made = menu.made_invite();
        if made.is_some() {
            menu.copied(true);
            assert!(matches!(menu.screen, Screen::Copied) && menu.secret.is_empty());
        }
        let note = menu.note().unwrap_or_default().to_owned();
        made.map(|text| text.to_string()).ok_or(note)
    };
    let why = make(AUTH).unwrap_err();
    assert!(why.contains("begins with 100."), "{why}");
    settings.host = Some(format!("{HOST}:{port}"));
    settings.save(&place.folder.join(SETTINGS_FILE)).unwrap();
    let why = make("tskey-api-MadeUp").unwrap_err();
    assert!(!why.contains("MadeUp"), "{why}");
    make(AUTH).unwrap()
}

fn paste(menu: &mut Menu, invite: &str) {
    menu.grant(Wish::Invite, || true);
    menu.secret = invite.into();
    menu.grant(Wish::Connect, || true);
}

/// Waits for what comes of connecting. True if there is a connection.
fn connects(menu: &mut Menu) -> bool {
    let end = Instant::now() + LIMIT;
    while matches!(menu.screen, Screen::Connecting) {
        if menu.connected().is_some() {
            return true;
        }
        assert!(Instant::now() < end, "it still waits");
        thread::sleep(PAUSE);
    }
    false
}

fn each_failure_has_plain_words() {
    let (host, _events) = Host::listen(ANY, key()).unwrap();
    let port = host.address().port();
    let invite = invite(port);
    let codes = [
        ("key", "Ask for a new one"),
        ("removed", "Ask for a new invite"),
        ("approval", "must approve"),
        ("network", "no internet connection"),
        ("host", "does not answer"),
        ("time", "too long"),
        ("internal", "stopped working"),
        ("input", "stopped working"),
        ("anything else", "stopped working"),
    ];
    let codes = codes.map(|(code, wanted)| {
        let line = format!(r#"{{"state":"failed","why":"{code}"}}"#);
        (line, wanted)
    });
    // What makes no sense, and a line without an end.
    let bad = [r#"{"state":"ready","port":0}"#.into(), "x".repeat(5000)];
    let bad = bad.map(|line| (line, "stopped working"));
    for (line, wanted) in codes.into_iter().chain(bad) {
        let place = Place::new("guest-failures");
        place.plan(&line);
        let mut menu = place.menu();
        paste(&mut menu, &invite);
        assert!(!connects(&mut menu));
        let Screen::Failed { why, fix } = &menu.screen else {
            panic!("it did not fail");
        };
        assert!(why.contains(wanted), "{line}: {why}");
        assert!(!why.contains("127.0.0.1") && !why.contains("MadeUp"));
        // After these two the invite is used, and what it said is saved.
        let joined = line.contains("\"host\"") || line.contains("\"approval\"");
        assert_eq!(*fix == Some(Wish::Invite), !joined, "{line}");
        assert_eq!(place.settings().host.is_some(), joined, "{line}");
        if line.contains("\"host\"") {
            place.plan("");
            // Another start of the client.
            let mut menu = place.menu();
            menu.grant(Wish::Connect, || true);
            assert!(connects(&mut menu));
            assert_eq!(place.log(), ["with", "without"]);
            place.assert_saved(port);
        }
    }

    // A new invite in place of one that did not work, which was for another port.
    let place = Place::new("guest-second-invite");
    place.plan(r#"{"state":"failed","why":"key"}"#);
    let mut menu = place.menu();
    paste(&mut menu, &self::invite(9));
    assert!(!connects(&mut menu));
    place.plan("");
    paste(&mut menu, &invite);
    assert!(connects(&mut menu));
    place.assert_saved(port);

    // The user does not want to wait.
    let place = Place::new("guest-cancel");
    place.plan("wait");
    let mut menu = place.menu();
    paste(&mut menu, &invite);
    while place.log().is_empty() {
        assert!(menu.connected().is_none());
        thread::sleep(PAUSE);
    }
    menu.grant(Wish::Back, || true);
    assert!(matches!(menu.screen, Screen::Host));
    let end = Instant::now() + Duration::from_secs(3);
    while fs::remove_file(&place.program).is_err() {
        assert!(Instant::now() < end, "the program still runs");
        thread::sleep(PAUSE);
    }

    // It is removed only later.
    let place = Place::new("guest-removed");
    let auth = AUTH.parse().ok().map(Arc::new);
    let host = format!("{HOST}:9").parse().unwrap();
    let guest = Guest::new(place.program.clone(), &place.folder, host, auth);
    guest.ready(|| false).unwrap();
    place.plan(r#"{"state":"failed","why":"removed"}"#);
    fs::write(place.folder.join("guest.die"), "").unwrap();
    let end = Instant::now() + LIMIT;
    while guest.ready(|| false) != Err(Why::Removed) {
        assert!(Instant::now() < end, "it did not hear of that");
        thread::sleep(PAUSE);
    }
    assert!(place.folder.join("guest").exists());

    let place = Place::new("guest-missing");
    fs::remove_file(&place.program).unwrap();
    let mut menu = place.menu();
    paste(&mut menu, &invite);
    assert!(!connects(&mut menu));
    assert!(matches!(&menu.screen, Screen::Failed { why, .. } if why.contains("is missing")));
}

/// The box for the address takes an invite too.
fn an_invite_replaces_only_when_asked() {
    let (host, _events) = Host::listen(ANY, key()).unwrap();
    let port = host.address().port();
    let place = Place::new("guest-replace");
    let other = HostKey::from_random([9; 32]);
    save_key(&place.folder.join(KEY_FILE), &other).unwrap();
    let mut menu = place.menu();
    menu.address = invite(port);
    menu.grant(Wish::Connect, || true);
    assert!(matches!(menu.screen, Screen::Replace) && menu.address.is_empty());
    menu.grant(Wish::Back, || true);
    assert!(matches!(menu.screen, Screen::Host) && menu.secret.is_empty());
    assert!(read_key(&place.folder.join(KEY_FILE)).unwrap().to_text() == other.to_text());

    paste(&mut menu, &invite(port));
    assert!(matches!(menu.screen, Screen::Replace));
    menu.grant(Wish::Connect, || true);
    assert!(connects(&mut menu));
    place.assert_saved(port);
    drop(menu);

    // The same host and key, but the owner's own.
    let mut settings = place.settings();
    settings.invited = false;
    settings.save(&place.folder.join(SETTINGS_FILE)).unwrap();
    let mut menu = place.menu();
    paste(&mut menu, &invite(port));
    assert!(matches!(menu.screen, Screen::Replace));
    assert!(!place.settings().invited);
}

fn the_program_says_whether_it_is_relayed() {
    let place = Place::new("guest-route");
    let auth = AUTH.parse().ok().map(Arc::new);
    let host = format!("{HOST}:9").parse().unwrap();
    let make = |auth| Guest::new(place.program.clone(), &place.folder, host, auth);
    let guest = make(auth);
    guest.ready(|| false).unwrap();
    // Two would be the same computer to Tailscale.
    let second = make(None).ready(|| false).unwrap_err();
    assert!(second.to_string().contains("Another WR-Connect window"));
    let routes = guest.routes();
    let end = Instant::now() + LIMIT;
    while routes.recv_timeout(LIMIT).unwrap() != Some(Route::Relayed) {
        assert!(Instant::now() < end);
    }
    guest.end();
    assert_eq!(routes.recv_timeout(LIMIT), Ok(None));
    // It is gone.
    fs::remove_file(&place.program).unwrap();
}

/// Somebody at the keyboard. They close the window at the end, also when the test fails.
struct User(EventSender);

impl Drop for User {
    fn drop(&mut self) {
        let _ = self.0.push_event(Event::Quit { timestamp: 0 });
    }
}

impl User {
    fn press(&self, keycode: Keycode, keymod: Mod) {
        let event = Event::KeyDown {
            timestamp: 0,
            window_id: 0,
            keycode: Some(keycode),
            scancode: Some(Scancode::A),
            keymod,
            repeat: false,
            which: 0,
            raw: 0,
        };
        self.0.push_event(event).unwrap();
        thread::sleep(PAUSE);
    }

    /// From the first screen of a new user.
    fn paste_invite(&self) {
        self.press(Keycode::Tab, Mod::LSHIFTMOD);
        self.press(Keycode::Return, Mod::NOMOD);
        self.press(Keycode::V, Mod::LCTRLMOD);
        self.press(Keycode::Return, Mod::NOMOD);
    }
}

fn run_with(
    sdl: &Sdl,
    place: &Place,
    updates: Option<Arc<dyn Updates>>,
    script: impl FnOnce(User) + Send,
) {
    let user = User(sdl.event().unwrap().event_sender());
    thread::scope(|scope| {
        scope.spawn(move || {
            // Until the window is open.
            thread::sleep(Duration::from_millis(900));
            script(user);
        });
        run_menu(sdl, place.menu(), updates, Begin::Updated).unwrap();
    });
}

/// It stays there as long as what this returns.
#[must_use]
fn copy(sdl: &Sdl, text: &str) -> ClipboardUtil {
    // With the dummy driver this is SDL's own, not the computer's.
    assert_eq!(sdl.video().unwrap().current_video_driver(), "dummy");
    let clipboard = sdl.video().unwrap().clipboard();
    clipboard.set_clipboard_text(text).unwrap();
    clipboard
}

fn connected(host: &Host, events: &mut HostEvents) {
    let end = Instant::now() + LIMIT;
    while !matches!(events.wait().expect("the host ended"), HostEvent::Connected) {
        assert!(Instant::now() < end, "nobody connected");
    }
    host.send_frame(frame(0, true, 0, &clip()[0]));
    thread::sleep(Duration::from_millis(500));
}

/// The program dies during the session and comes back, and later no invite is needed.
fn from_an_invite_to_a_session_and_back(sdl: &Sdl) {
    let place = Place::new("guest-session");
    let (host, mut events) = Host::listen(ANY, key()).unwrap();
    let port = host.address().port();
    let invite = invite(port);
    let _clipboard = copy(sdl, &invite);
    run_with(sdl, &place, None, |user| {
        user.paste_invite();
        connected(&host, &mut events);
        place.assert_saved(port);
        fs::write(place.folder.join("guest.die"), "").unwrap();
        connected(&host, &mut events);
        drop(user);
    });
    assert_eq!(place.log(), ["with", "without"]);

    run_with(sdl, &place, None, |user| {
        user.press(Keycode::Return, Mod::NOMOD);
        connected(&host, &mut events);
        drop(user);
    });
    assert_eq!(place.log().len(), 3);
    no_file_has(&place.folder, &[AUTH, &AUTH[11..], &invite]);
}

fn no_file_has(folder: &Path, secrets: &[&str]) {
    let mut files = 0;
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            no_file_has(&path, secrets);
            continue;
        }
        let text = String::from_utf8_lossy(&fs::read(&path).unwrap()).into_owned();
        for secret in secrets {
            assert!(!text.contains(secret), "{}", path.display());
        }
        files += 1;
    }
    assert!(files > 0);
}

/// Installs at once, and remembers the words for the new client.
struct Fake {
    program: PathBuf,
    words: Mutex<Option<Vec<OsString>>>,
}

struct Shared(Arc<Fake>);

impl Updates for Shared {
    fn on_trial(&self) -> bool {
        false
    }

    fn prove(&self) {}

    fn look(&self, _: &dyn Fn(Progress)) -> Found {
        let fake = self.0.clone();
        Found::Ready(Box::new(move |words| {
            // Nothing can be installed while it runs.
            fs::remove_file(&fake.program).expect("the program still runs");
            *fake.words.lock().unwrap() = Some(words.to_vec());
            Ok(())
        }))
    }
}

/// The host is newer. The invite is used first, and the new client goes on without it.
fn an_invite_survives_an_update(sdl: &Sdl) {
    let place = Place::new("guest-update");
    let (host, _events) = Host::listen_as("99.0.0".parse().unwrap(), ANY, key()).unwrap();
    let port = host.address().port();
    let _clipboard = copy(sdl, &invite(port));
    let fake = Arc::new(Fake {
        program: place.program.clone(),
        words: Mutex::default(),
    });
    run_with(sdl, &place, Some(Arc::new(Shared(fake.clone()))), |user| {
        user.paste_invite();
        // It ends by itself.
        std::mem::forget(user);
    });
    let words = fake.words.lock().unwrap().take().unwrap();
    match args::parse(words) {
        Ok(Command::Window(Begin::Connect(to))) => assert_eq!(to, format!("{HOST}:{port}")),
        other => panic!("{other:?}"),
    }
    place.assert_saved(port);
}
