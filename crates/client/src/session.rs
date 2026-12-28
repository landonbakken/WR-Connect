//! One connection from start to end, and the threads that feed the window.
//!
//! | Thread | Does |
//! |---|---|
//! | the caller's, which must be the main one | shows pictures, sends keyboard and mouse input |
//! | video | waits for frames and decodes them |
//! | sound | waits for sound, which a thread of SDL takes and plays |
//! | events | waits for the cursor, the host's statistics, what is copied and the end |
//! | clipboard | shares what is copied, and ends soon after the connection |
//! | Tailscale | for statistics only and not for a guest, asks now and then whether the connection is relayed |

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use sdl3::Sdl;
use sdl3::event::{Event, WindowEvent};
use wr_connect_net::{Client, ClientEvent, ClientEvents, Connected, Ended, Video};
use wr_connect_protocol::messages::InputQueue;

use crate::clipboard::{self, Copies};
use crate::cursor::CursorSender;
use crate::decode::{Decoder, Fallback};
use crate::guest::Guest;
use crate::immersive::{MESSAGE_TIME, is_menu, is_toggle, message};
use crate::input::Controls;
use crate::session_menu::{Entry, Look, SessionMenu};
use crate::settings::Settings;
use crate::sound;
use crate::stats::{Report, Stats};
use crate::tailscale::{self, Route};
#[cfg(windows)]
use crate::title_bar::TitleBar;
use crate::window::{PictureSender, Window};

/// How long the decoder may be busy without once catching up.
const BUSY: Duration = Duration::from_millis(300);
/// A frame that took this long to come was not waiting for the decoder.
const WAITED: Duration = Duration::from_millis(1);
/// The longest that closing waits for the last input to be sent.
const LAST_INPUT: Duration = Duration::from_millis(300);
/// The longest that closing waits for the clipboard, which another program can hold up.
const CLIPBOARD_ENDS: Duration = Duration::from_secs(1);
/// The most events taken before the heartbeat gets its turn again.
const MOST_EVENTS: u32 = 1000;
/// This many keyframes that fail in a row say that the next one will not work either.
const KEYFRAMES_TRIED: u32 = 3;
/// How often the statistics over the picture change.
const OVERLAY_EVERY: Duration = Duration::from_secs(1);
/// How large the window is when a session starts.
pub const SESSION_SIZE: (u32, u32) = (1280, 720);
const GAME_MOUSE: &str = "Game mouse on. To turn it off: Ctrl+Shift+M";
const RELAYED: &str = "Tailscale is relaying, so it is slower";

pub struct Options<'a> {
    /// Send no input at all, leave the clipboard alone, and never use immersive mode.
    pub view_only: bool,
    /// The host in them does not matter.
    pub settings: Settings,
    /// Called when the user turns immersive mode on or off.
    pub immersive_changed: &'a mut dyn FnMut(bool),
    /// How often to report statistics, and to whom. There is a last report at the end.
    pub stats: Option<(Duration, &'a mut dyn FnMut(Report))>,
    /// Decode on the graphics hardware if it can. Not the default, because software was 2 to 3 ms
    /// faster for a mostly still desktop, and starts and changes resolution sooner.
    pub hardware_decoding: bool,
    /// Whether to show statistics over the picture. The user can change it.
    pub overlay: bool,
    /// Whether the host's sound is silent on this computer. The user can change it.
    pub muted: bool,
    /// Whether the mouse is locked in the window and only its motion is sent. The user can change
    /// it. Never with `view_only`.
    pub game_mouse: bool,
    /// The way of a guest to the host, which knows whether it is relayed.
    pub guest: Option<Arc<Guest>>,
    /// Something to tell the user when it starts.
    pub notice: Option<&'static str>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum End {
    /// The user closed the window.
    Closed,
    /// The user chose it in the menu.
    Disconnected,
    /// Do not connect again unless the user asks for it.
    /// With the name of who took over.
    TakenOver(String),
    /// Why, in plain English.
    Lost(String),
    /// No picture was ever shown, because the video cannot be decoded. Why, in plain English.
    Undecodable(String),
}

impl End {
    /// `None` if the user ended it, who knows that.
    pub fn in_words(&self) -> Option<String> {
        Some(match self {
            Self::Closed | Self::Disconnected => return None,
            Self::Lost(why) => format!("The connection to the host ended. {why}"),
            Self::TakenOver(name) => format!("{name} took over, so you were disconnected."),
            Self::Undecodable(why) => format!(
                "The host's screen cannot be shown, because its video cannot be decoded. {why}"
            ),
        })
    }
}

/// Shows the host in the window until either side ends it. Then the window is hidden, or if the
/// connection was lost it stays, with the last picture dimmed and the mouse and keyboard let go.
/// `options` keep what the user chose, and lose the notice, for the next session.
/// Must be called on the main thread.
pub fn run(
    sdl: &Sdl,
    window: &mut Window,
    connected: Connected,
    options: &mut Options,
) -> Result<End, String> {
    let Connected {
        client,
        video,
        sound,
        events,
    } = connected;
    let mut menu = window.take_menu()?;
    let decoder = Fallback::open(options.hardware_decoding)?;
    let pictures = window.begin()?;
    // Only the title would be wrong.
    let _ = window.sdl_window().set_title(&title(options, true));
    client.set_bitrate(options.settings.quality.kbps());
    let cursors = window.cursor_sender();
    let audio = sound::start(sdl);
    let volume = options.settings.volume;
    let leave_clipboard = options.view_only || !options.settings.clipboard;
    let (copies, messages) = clipboard::start(window, leave_clipboard, client.clips());
    let stats = &Stats::new(Instant::now());
    let muted = &AtomicBool::new(options.muted);
    let (tell, ended) = mpsc::channel();
    let end = thread::scope(|scope| {
        let failed = tell.clone();
        scope.spawn(move || {
            if let Err(why) = decode_frames(video, decoder, pictures, stats) {
                // An error means that the window is closing anyway.
                let _ = failed.send(End::Undecodable(why));
            }
        });
        if audio.is_some() {
            scope.spawn(move || sound::play(sound, volume, muted));
        }
        scope.spawn(move || read_events(events, &cursors, &copies, stats, &tell));
        let news = (&ended, &messages);
        let end = show(window, &mut menu, &client, news, stats, muted, options);
        // What follows may take a while, and nothing handles keys then.
        // The count begins again with a dimmed window.
        let shown = window.shown();
        let lost = matches!(end, Ok(End::Lost(_)));
        let dimmed = match lost {
            true => window.dim(),
            false => {
                window.let_go();
                Ok(())
            }
        };
        if let Some((_, report)) = &mut options.stats {
            report(stats.report(Instant::now(), shown));
        }
        // Says goodbye, which also ends the threads.
        drop(client);
        dimmed.and(end)
    });
    window.keep_menu(menu);
    // The program may end after this, and a paste that is running must hear why it failed.
    let limit = Instant::now() + CLIPBOARD_ENDS;
    while messages
        .recv_timeout(limit.saturating_duration_since(Instant::now()))
        .is_ok()
    {}
    // The menu must not show the last picture, or hide the mouse because the host did.
    if !matches!(end, Ok(End::Lost(_))) {
        window.clear()?;
    }
    end
}

/// Decodes until the connection is over. After a frame that cannot be decoded, or when the
/// decoder cannot keep up, it skips to the next keyframe, and the last picture stays.
///
/// Fails if keyframe after keyframe cannot be decoded and there never was a picture.
pub fn decode_frames(
    mut video: Video,
    mut decoder: impl Decoder,
    mut pictures: PictureSender,
    stats: &Stats,
) -> Result<(), String> {
    let mut backlog = Backlog::new(Instant::now());
    let mut skipping = false;
    let mut problem = String::new();
    let mut any_decoded = false;
    let mut failed_keyframes = 0;
    let mut told = false;
    loop {
        let asked = Instant::now();
        let Some(frame) = video.wait() else {
            return Ok(());
        };
        let arrived = Instant::now();
        stats.arrived(&frame);
        if frame.info.keyframe {
            skipping = false;
            backlog = Backlog::new(arrived);
        } else if !skipping && backlog.too_long(asked, arrived) {
            skipping = true;
            video.request_keyframe();
        }
        if skipping {
            continue;
        }
        match decoder.decode(&frame.data) {
            Ok(picture) => {
                any_decoded = true;
                failed_keyframes = 0;
                let decoded = Instant::now();
                pictures.send(&picture);
                stats.size(picture.width, picture.height);
                stats.decoder(decoder.name());
                stats.decoded(frame.info.captured_us, arrived, decoded, Instant::now());
            }
            Err(why) => {
                skipping = true;
                video.request_keyframe();
                // Once, because an unsuitable video fails again at every keyframe.
                if why != problem {
                    eprintln!("{why}");
                    problem.clone_from(&why);
                }
                failed_keyframes += u32::from(frame.info.keyframe);
                if failed_keyframes == KEYFRAMES_TRIED {
                    if !any_decoded {
                        return Err(why);
                    }
                    if !told {
                        told = true;
                        eprintln!(
                            "The video still cannot be decoded. The last picture stays while the \
                             host is asked for a new one."
                        );
                    }
                }
            }
        }
    }
}

/// Notices when frames keep waiting for the decoder. Decoding every one of them would show each
/// picture later than the one before, so it is better to skip some.
pub struct Backlog {
    since: Instant,
}

impl Backlog {
    pub fn new(now: Instant) -> Self {
        Self { since: now }
    }

    /// The decoder asked for a frame and got it at these times.
    pub fn too_long(&mut self, asked: Instant, got: Instant) -> bool {
        if got - asked >= WAITED {
            self.since = got;
        }
        got - self.since > BUSY
    }
}

fn read_events(
    mut events: ClientEvents,
    cursors: &CursorSender,
    copies: &Copies,
    stats: &Stats,
    tell: &Sender<End>,
) {
    while let Some(event) = events.wait() {
        match event {
            ClientEvent::Cursor(cursor) => cursors.send(&cursor),
            ClientEvent::Stats {
                encode_us,
                sent,
                lost,
            } => {
                if let Some(us) = encode_us {
                    stats.encoding(Duration::from_micros(us.into()));
                }
                stats.packets(sent, lost);
            }
            ClientEvent::Target { kbps } => {
                stats.target(kbps);
                copies.carries(kbps);
            }
            ClientEvent::Clip(clip) => copies.heard(clip),
            ClientEvent::ClipSent => copies.sent(),
            ClientEvent::Heartbeat { .. } => {}
            ClientEvent::Ended(ended) => {
                // An error means that the window is closing anyway.
                let _ = tell.send(match ended {
                    Ended::TakenOver(name) => End::TakenOver(name),
                    Ended::Lost(why) => End::Lost(why),
                });
            }
        }
    }
}

/// What the other threads tell the one that shows the window.
type News<'a> = (&'a Receiver<End>, &'a Receiver<&'static str>);

/// `waiting` is before the first picture.
fn title(options: &Options, waiting: bool) -> String {
    let states = [
        (options.view_only, "view only"),
        (options.game_mouse, "game mouse"),
        (options.muted, "muted"),
    ];
    let states: Vec<_> = states.iter().filter(|(on, _)| *on).map(|it| it.1).collect();
    let state = match states.is_empty() {
        true => String::new(),
        false => format!(" ({})", states.join(", ")),
    };
    let rest = match waiting {
        true => "waiting for the first picture",
        false => "Menu: right-click here or Ctrl+Shift+M",
    };
    format!("WR-Connect{state} - {rest}")
}

fn show(
    window: &mut Window,
    menu: &mut SessionMenu,
    client: &Client,
    (ended, messages): News,
    stats: &Stats,
    muted: &AtomicBool,
    options: &mut Options,
) -> Result<End, String> {
    let view_only = options.view_only;
    // The only way that input leaves this computer.
    let send = |queue: &mut InputQueue| {
        while let Some(input) = queue.pop() {
            if !view_only {
                client.input(input);
            }
        }
    };
    let guest = options.guest.clone();
    let watch = || match &guest {
        Some(guest) => guest.routes(),
        None => tailscale::watch(client.address().ip()),
    };
    let mut routes = (options.stats.is_some() || options.overlay).then(watch);
    #[cfg(windows)]
    let _title_bar = TitleBar::watch(window);
    let mut now = Instant::now();
    let mut controls = Controls::new(now);
    let mut queue = InputQueue::default();
    // The window may open behind another one.
    if !window.sdl_window().has_input_focus() {
        controls.focus(false, &mut queue);
    }
    if options.settings.immersive && !view_only {
        set_immersive(true, window, &mut controls, &mut queue)?;
    }
    let mut waiting = true;
    let mut reported = now;
    // `None` to show them at once.
    let mut overlaid = Some(now);
    // Said when no other message is up. That it is relayed is said once each time it becomes so.
    let mut notice = options.notice.take();
    let mut relayed = false;
    if options.game_mouse {
        // After a lost connection.
        set_game_mouse(true, window, &mut controls, &mut queue, options)?;
        notice = notice.or(options.game_mouse.then_some(GAME_MOUSE));
    }
    let end = 'session: loop {
        match ended.try_recv() {
            // Nobody is left to send a release to, or nothing was ever pressed.
            Ok(end) => return Ok(end),
            Err(TryRecvError::Disconnected) => {
                return Ok(End::Lost("The connection stopped working.".into()));
            }
            Err(TryRecvError::Empty) => {}
        }
        if now >= controls.next_heartbeat() {
            controls.tick(now, &mut queue);
            stats.round_trip(client.round_trip());
        }
        send(&mut queue);
        if let Some((every, report)) = &mut options.stats
            && now - reported >= *every
        {
            reported = now;
            report(stats.report(now, window.shown()));
        }
        if options.overlay && overlaid.is_none_or(|last| now - last >= OVERLAY_EVERY) {
            overlaid = Some(now);
            window.show_overlay(stats.overlay_report(now, window.shown()).parts())?;
        }
        if let Some(route) = routes.as_ref().and_then(|routes| routes.try_recv().ok()) {
            stats.route(route);
            let now_relayed = route == Some(Route::Relayed);
            if now_relayed && !relayed {
                notice = Some(RELAYED);
            } else if !now_relayed && notice == Some(RELAYED) {
                notice = None;
            }
            relayed = now_relayed;
        }
        if window.message_end().is_none()
            && let Some(text) = notice.take()
        {
            window.show_message(text, now + 2 * MESSAGE_TIME)?;
        }

        if let Ok(text) = messages.try_recv() {
            window.show_message(text, now + 2 * MESSAGE_TIME)?;
        }
        window.expire_message(now)?;
        let look = |entry| Look {
            ticked: match entry {
                Entry::GameMouse => options.game_mouse,
                Entry::Statistics => options.overlay,
                Entry::Mute => options.muted,
                Entry::LockHost | Entry::Disconnect => false,
            },
            enabled: !matches!(entry, Entry::LockHost | Entry::GameMouse) || !view_only,
        };
        match menu.draw(window, look)? {
            Some(Entry::LockHost) => client.lock_host(),
            Some(Entry::GameMouse) => {
                let on = !options.game_mouse;
                set_game_mouse(on, window, &mut controls, &mut queue, options)?;
                send(&mut queue);
                if on {
                    let text = match options.game_mouse {
                        true => GAME_MOUSE,
                        false => "The mouse could not be locked in the window.",
                    };
                    window.show_message(text, now + 2 * MESSAGE_TIME)?;
                }
                let _ = window.sdl_window().set_title(&title(options, waiting));
            }
            Some(Entry::Statistics) => {
                options.overlay = !options.overlay;
                overlaid = None;
                if options.stats.is_none() {
                    routes = options.overlay.then(watch);
                }
                if !options.overlay {
                    window.show_overlay(Vec::new())?;
                }
                // Shows them.
                continue;
            }
            Some(Entry::Mute) => {
                options.muted = !options.muted;
                muted.store(options.muted, Ordering::Relaxed);
                let _ = window.sdl_window().set_title(&title(options, waiting));
            }
            Some(Entry::Disconnect) => break Ok(End::Disconnected),
            None => {}
        }
        let mut timeout = controls.next_heartbeat().saturating_duration_since(now);
        if let Some(end) = window.message_end() {
            timeout = timeout.min(end.saturating_duration_since(now));
        }
        if let Some(rest) = menu.rest() {
            timeout = timeout.min(rest);
        }
        // Everything that is waiting goes first, so that a heartbeat never names a key whose
        // release is still queued, as after the system has held up this loop.
        for _ in 0..MOST_EVENTS {
            match window.wait(timeout) {
                Ok(None) => {}
                Ok(Some(event)) if closes(&event) => break 'session Ok(End::Closed),
                Ok(Some(event)) if is_menu(&event) || window.asks_for_menu(&event) => {
                    if !menu.is_open() {
                        // Its Ctrl and Shift too.
                        controls.release_all(&mut queue);
                        send(&mut queue);
                        menu.open(window);
                    } else if let Err(why) = menu.close(window) {
                        break 'session Err(why);
                    }
                }
                Ok(Some(event)) if !view_only && is_toggle(&event) => {
                    if menu.is_open()
                        && let Err(why) = menu.close(window)
                    {
                        break 'session Err(why);
                    }
                    let on = !controls.immersive();
                    if let Err(why) = set_immersive(on, window, &mut controls, &mut queue) {
                        break 'session Err(why);
                    }
                    send(&mut queue);
                    options.settings.immersive = on;
                    (options.immersive_changed)(on);
                }
                Ok(Some(event)) if menu.is_open() => {
                    // Of these, the host's side needs only whether the window has the keyboard.
                    if matches!(event, Event::Window { .. }) {
                        controls.event(&event, None, &mut queue);
                        send(&mut queue);
                    }
                    if let Err(why) = menu.event(&event, window) {
                        break 'session Err(why);
                    }
                }
                // Nobody should type into a screen that they cannot see.
                Ok(Some(Event::KeyDown { .. })) if window.shown() == 0 => {}
                Ok(Some(event)) => {
                    controls.event(&event, window.letterbox(), &mut queue);
                    send(&mut queue);
                }
                Err(why) => break 'session Err(why),
            }
            if !window.has_events() {
                break;
            }
            timeout = Duration::ZERO;
        }
        now = Instant::now();
        if waiting && window.shown() > 0 {
            waiting = false;
            let _ = window.sdl_window().set_title(&title(options, false));
        }
    };
    controls.release_all(&mut queue);
    send(&mut queue);
    if !view_only {
        window.let_go();
        // Closing the connection throws away whatever has not arrived yet.
        let time = client.round_trip() * 2 + Duration::from_millis(50);
        thread::sleep(time.min(LAST_INPUT));
    }
    end
}

/// The I of the hotkey is never sent. Its Ctrl and Shift were, and are released with the rest.
fn set_immersive(
    on: bool,
    window: &mut Window,
    controls: &mut Controls,
    queue: &mut InputQueue,
) -> Result<(), String> {
    controls.set_immersive(on, queue);
    window.set_immersive(on);
    window.show_message(message(on), Instant::now() + MESSAGE_TIME)
}

/// Stays off if the mouse cannot be locked.
fn set_game_mouse(
    on: bool,
    window: &mut Window,
    controls: &mut Controls,
    queue: &mut InputQueue,
    options: &mut Options,
) -> Result<(), String> {
    options.game_mouse = window.set_game_mouse(on)?;
    controls.set_game(options.game_mouse, queue);
    Ok(())
}

/// Whether the user closes the window.
pub fn closes(event: &Event) -> bool {
    matches!(
        event,
        Event::Quit { .. }
            | Event::Window {
                win_event: WindowEvent::CloseRequested,
                ..
            }
    )
}
