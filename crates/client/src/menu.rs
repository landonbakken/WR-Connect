//! What the window shows while there is no session: where to connect to, how that goes, and the
//! settings.
//!
//! The host and its key are saved only once the host has accepted the key.
//!
//! After a lost connection the window stays as it is, with the last picture dimmed, until there is
//! a connection again or the user cancels.

use std::ffi::OsString;
use std::mem;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use egui::text_edit::TextEditState;
use egui::{
    Align, Button, Color32, CornerRadius, FontId, Id, Key, Layout, RichText, TextEdit, Vec2,
};
use sdl3::Sdl;
use sdl3::event::Event;
use wr_connect_net::{Connected, NotConnected};
use wr_connect_protocol::handshake::{HostKey, Request};
use wr_connect_update::Version;
use wr_connect_update::client::{ASK_KEY_WORD, CONNECT_WORD, UPDATED_WORD};

use crate::args::{self, BadAddress, Begin, NOT_AN_ADDRESS};
use crate::attempt::{Attempt, GIVE_UP, Newest, Trouble, Waiting, too_old};
use crate::connect::{KEY_FILE, read_key, save_key};
use crate::session::{self, End, Options, SESSION_SIZE, closes};
use crate::settings::{Quality, SETTINGS_FILE, Settings};
use crate::ui::Ui;
use crate::update::{self, NEVER_UPDATES, Next, Updates};
use crate::window::Window;

pub const TITLE: &str = "WR-Connect";
/// In points.
pub const SIZE: (f32, f32) = (480.0, 420.0);
/// The longest name there can be, with a port.
const MAX_ADDRESS: usize = 260;
/// Enough for a key with any spacing.
const MAX_KEY: usize = 200;

/// The longest that closing the window waits for connecting to stop.
const HANG_UP: Duration = Duration::from_secs(1);
/// How often to look for news while waiting for an attempt.
const LOOK: Duration = Duration::from_millis(50);
/// What egui knows the boxes by.
const ADDRESS_BOX: &str = "address";
const KEY_BOX: &str = "key";

const IS_THE_KEY: &str = "That is the host key. Here goes only the host's name or IP address.";
const NOT_SAVED: &str = "The host or its key could not be saved on this computer.";

const TYPE_AGAIN: &str = "WR-Connect started again. Type the host key once more.";

const BLUE: Color32 = Color32::from_rgb(37, 99, 235);
const RED: Color32 = Color32::from_rgb(255, 120, 120);
const GREY: Color32 = Color32::from_rgb(170, 175, 185);

pub enum Screen {
    /// The saved host, ready to connect.
    Ready,
    /// The boxes for the host and its key.
    Host,
    Connecting,
    /// Over the last picture of a lost connection.
    Reconnecting,
    /// `wrong_key` if another key could help.
    Failed {
        why: String,
        wrong_key: bool,
    },
    InUse,
    Settings,
}

/// What the user asked for on a screen.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Wish {
    /// With what is saved or typed.
    Connect,
    /// The same host again.
    Again,
    TakeOver,
    /// Away from this screen.
    Back,
    ChangeHost,
    Settings,
}

/// Where to connect to.
struct Target {
    /// As it is saved.
    host: String,
    address: (String, u16),
    key: Arc<HostKey>,
    /// The key was typed, and the host has not accepted it yet.
    new_key: bool,
}

pub struct Menu {
    /// `None` if this user has none. Then nothing is remembered.
    folder: Option<PathBuf>,
    settings: Settings,
    key_is_saved: bool,
    pub screen: Screen,
    /// The user asked for the boxes, though there is a saved host or key.
    changing: bool,
    /// The two boxes. The key's is emptied once the host has accepted it.
    pub address: String,
    pub key: String,
    /// What is wrong on this screen.
    note: Option<String>,
    target: Option<Target>,
    attempt: Option<Attempt>,
    /// What the attempt waits for, as it was drawn last.
    pub waiting: Option<Waiting>,
    /// The host gave up on a version, so *Try again* asks for that one too.
    host_failed: bool,
    /// How to find out what the newest release is.
    pub newest: Option<Newest>,
    /// Why this client was not updated just before connecting, for when the host is newer.
    not_updated: Option<String>,
    /// The host of a lost connection is back with this newer version.
    newer: Option<Version>,
    /// The words that start this client again, if it was started to connect. Then the menu only
    /// shows what concerns that connection.
    command_line: Option<Vec<OsString>>,
    /// The attempt before may still be connected for a moment, so the next one waits for it.
    thread: Option<JoinHandle<()>>,
    /// A box was emptied, and egui must not bring back what was in it.
    forget: bool,
    /// The screen was not drawn yet, so nothing has the keyboard.
    entered: bool,
}

impl Menu {
    /// `folder` is where the settings and the key are.
    pub fn new(folder: Option<PathBuf>) -> Self {
        let file = folder.as_ref().map(|folder| folder.join(SETTINGS_FILE));
        let settings = file.as_deref().map(Settings::load).unwrap_or_default();
        let mut menu = Self {
            address: settings.host.clone().unwrap_or_default(),
            folder,
            settings,
            key_is_saved: false,
            screen: Screen::Host,
            changing: false,
            key: String::new(),
            note: None,
            target: None,
            attempt: None,
            waiting: None,
            host_failed: false,
            newest: None,
            not_updated: None,
            newer: None,
            command_line: None,
            thread: None,
            forget: false,
            entered: true,
        };
        menu.go_home();
        menu
    }

    /// For a connection from the command line, which saves nothing. `words` are what started it.
    pub fn for_command_line(
        (host, port): (String, u16),
        key: Arc<HostKey>,
        words: &[OsString],
        newest: Option<Newest>,
        not_updated: Option<&str>,
    ) -> Self {
        let mut menu = Self::new(None);
        menu.newest = newest;
        menu.not_updated = not_updated.map(str::to_owned);
        // A host that somebody else uses by now is not taken over without asking. The other word may
        // be there from the last update, and goes only once.
        let kept = words
            .iter()
            .filter(|word| *word != "--take-over" && *word != UPDATED_WORD);
        let words = std::iter::once(UPDATED_WORD.into()).chain(kept.cloned());
        menu.command_line = Some(words.collect());
        menu.target = Some(Target {
            host: host.clone(),
            address: (host, port),
            key,
            new_key: false,
        });
        menu
    }

    /// What is wrong on this screen, if anything.
    pub fn note(&self) -> Option<&str> {
        self.note.as_deref()
    }

    fn file(&self, name: &str) -> Option<PathBuf> {
        self.folder.as_ref().map(|folder| folder.join(name))
    }

    fn go(&mut self, screen: Screen) {
        self.screen = screen;
        self.note = None;
        self.entered = true;
    }

    fn go_home(&mut self) {
        self.key_is_saved = self.file(KEY_FILE).is_some_and(|file| file.exists());
        self.go(match self.is_ready() && !self.changing {
            true => Screen::Ready,
            false => Screen::Host,
        });
    }

    fn is_ready(&self) -> bool {
        self.settings.host.is_some() && self.key_is_saved
    }

    /// Does what the user asked for. `wake` is called when the result of connecting is there.
    pub fn grant(&mut self, wish: Wish, wake: impl Fn() -> bool + Send + 'static) {
        match wish {
            Wish::Connect => {
                if self.aim() {
                    self.connect(Request::Check, false, wake);
                }
            }
            Wish::Again => {
                let request = match self.host_failed {
                    true => Request::Retry,
                    false => Request::Check,
                };
                self.connect(request, false, wake);
            }
            Wish::TakeOver => self.connect(Request::TakeOver, false, wake),
            Wish::ChangeHost => {
                self.changing = true;
                self.key.clear();
                self.forget = true;
                self.go_home();
            }
            Wish::Settings => self.go(Screen::Settings),
            Wish::Back => {
                self.attempt = None;
                if matches!(self.screen, Screen::Host) {
                    self.changing = false;
                    self.key.clear();
                    self.forget = true;
                    self.address = self.settings.host.clone().unwrap_or_default();
                }
                self.go_home();
            }
        }
    }

    /// Takes what is saved or typed as the target. If it cannot be used, the screen says why.
    fn aim(&mut self) -> bool {
        match self.typed() {
            Ok(target) => {
                self.target = Some(target);
                true
            }
            Err(why) => {
                self.note = Some(why);
                self.entered = true;
                false
            }
        }
    }

    /// Goes back to this host after an update. The key was typed if it is asked for again.
    pub fn resume(&mut self, host: String, ask_key: bool) {
        self.changing = ask_key || self.settings.host.as_ref() != Some(&host);
        self.address = host;
        self.go_home();
        if ask_key {
            self.note = Some(TYPE_AGAIN.into());
        }
    }

    /// The words that make a new client go on to the target. Never the key: other programs can see
    /// them.
    pub fn words(&self) -> Vec<OsString> {
        if let Some(words) = &self.command_line {
            return words.clone();
        }
        let mut words = vec![UPDATED_WORD.into()];
        if let Some(target) = &self.target {
            let word = match target.new_key {
                true => ASK_KEY_WORD,
                false => CONNECT_WORD,
            };
            words.extend([word.into(), target.host.clone().into()]);
        }
        words
    }

    /// Where the screen says to connect to. No error repeats what was typed.
    fn typed(&mut self) -> Result<Target, String> {
        let ready = matches!(self.screen, Screen::Ready);
        let host = match &self.settings.host {
            Some(host) if ready => host.clone(),
            _ => self.address.trim().to_owned(),
        };
        let address = match args::address(&host) {
            Ok(address) => address,
            Err(BadAddress::IsKey) => {
                // This box shows what is in it.
                self.address.clear();
                self.forget = true;
                return Err(IS_THE_KEY.into());
            }
            Err(BadAddress::Wrong) => return Err(NOT_AN_ADDRESS.into()),
        };
        let new_key = !ready && !self.key.trim().is_empty();
        let key = match self.file(KEY_FILE) {
            Some(file) if !new_key && self.key_is_saved => read_key(&file).inspect_err(|_| {
                // Ask for another one.
                self.changing = true;
                self.address.clone_from(&host);
                self.screen = Screen::Host;
            })?,
            _ => self.key.parse()?,
        };
        Ok(Target {
            host,
            address,
            key: Arc::new(key),
            new_key,
        })
    }

    /// The connection to the target was lost.
    pub fn reconnect(&mut self, wake: impl Fn() -> bool + Send + 'static) {
        self.connect(Request::Check, true, wake);
    }

    /// `first` is what to ask of a host that is older, and `lost` is as in [`Attempt::start`].
    fn connect(&mut self, first: Request, lost: bool, wake: impl Fn() -> bool + Send + 'static) {
        let Some(target) = &self.target else {
            return self.go_home();
        };
        let (address, key) = (target.address.clone(), target.key.clone());
        // Dropping the last one also cancels it, if it still runs.
        self.attempt = None;
        let before = self.thread.take();
        let newest = self.newest;
        let (attempt, thread) = Attempt::start(address, key, first, newest, lost, before, wake);
        self.attempt = Some(attempt);
        self.thread = Some(thread);
        self.waiting = None;
        self.host_failed = false;
        self.go(match lost {
            true => Screen::Reconnecting,
            false => Screen::Connecting,
        });
    }

    /// The program ends. A connection that is just being made is closed, or the host would think for a
    /// while that somebody is there.
    fn hang_up(&mut self) {
        self.attempt = None;
        let limit = Instant::now() + HANG_UP;
        while self
            .thread
            .as_ref()
            .is_some_and(|thread| !thread.is_finished())
            && Instant::now() < limit
        {
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// The connection, once there is one. If there is none, the screen says why.
    pub fn connected(&mut self) -> Option<Connected> {
        let attempt = self.attempt.as_ref()?;
        let Some(result) = attempt.result(Duration::ZERO) else {
            let waiting = attempt.waiting();
            // Draws it.
            self.entered |= waiting != self.waiting;
            self.waiting = waiting;
            return None;
        };
        self.attempt = None;
        let (why, wrong_key) = match result {
            Ok(connected) => return Some(connected),
            Err(Trouble::NotConnected(NotConnected::InUse)) => {
                self.go(Screen::InUse);
                return None;
            }
            // Only by the user, who is on another screen by now.
            Err(Trouble::Cancelled) => return None,
            Err(Trouble::HostUpdate { why, gave_up }) => {
                self.host_failed = gave_up;
                (why, false)
            }
            Err(Trouble::NotConnected(NotConnected::OtherVersion { host, answer })) => {
                if answer.is_none() && matches!(self.screen, Screen::Reconnecting) {
                    self.newer = Some(host);
                }
                (too_old(host, self.not_updated.as_deref()), false)
            }
            Err(Trouble::NotConnected(why)) => {
                let wrong_key = matches!(why, NotConnected::Refused(_));
                (why.to_string(), wrong_key)
            }
        };
        self.go(Screen::Failed { why, wrong_key });
        None
    }

    /// The host has accepted the key.
    fn remember(&mut self) -> Result<(), String> {
        self.key.clear();
        self.changing = false;
        let (Some(folder), Some(target)) = (&self.folder, &mut self.target) else {
            return Ok(());
        };
        self.address.clone_from(&target.host);
        if target.new_key {
            save_key(&folder.join(KEY_FILE), &target.key)?;
            target.new_key = false;
        }
        if self.settings.host.as_ref() != Some(&target.host) {
            self.settings.host = Some(target.host.clone());
            self.settings.save(&folder.join(SETTINGS_FILE))?;
        }
        Ok(())
    }

    /// Draws the screen, and says what the user asked for.
    pub fn show(&mut self, ui: &mut egui::Ui) -> Option<Wish> {
        style(ui);
        if mem::take(&mut self.forget) {
            ui.data_mut(|data| {
                for id in [ADDRESS_BOX, KEY_BOX] {
                    data.remove::<TextEditState>(Id::unique(id));
                }
            });
        }
        if matches!(self.screen, Screen::Reconnecting) {
            return reconnecting(ui, self.waiting.as_ref()).then_some(Wish::Back);
        }
        let mut wish = None;
        let margin = egui::Frame::central_panel(ui.style()).inner_margin(28);
        egui::CentralPanel::default().frame(margin).show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                wish = match &self.screen {
                    Screen::Ready => self.ready(ui),
                    Screen::Host => self.boxes(ui),
                    Screen::Connecting => self.connecting(ui),
                    // Drawn above.
                    Screen::Reconnecting => None,
                    Screen::Failed { why, wrong_key } => failed(ui, why, *wrong_key, self.entered),
                    Screen::InUse => in_use(ui),
                    Screen::Settings => self.change_settings(ui),
                };
            });
        });
        self.entered = false;
        wish
    }

    fn ready(&self, ui: &mut egui::Ui) -> Option<Wish> {
        let mut wish = None;
        ui.vertical_centered(|ui| {
            ui.add_space(50.0);
            name(ui, self.settings.host.as_deref().unwrap_or_default());
            ui.add_space(22.0);
            if main_button(ui, "Connect", self.entered) {
                wish = Some(Wish::Connect);
            }
            ui.add_space(8.0);
            problem(ui, self.note.as_deref());
        });
        ui.add_space(30.0);
        pair(ui, |ui| {
            if ui.button("Settings").clicked() {
                wish = Some(Wish::Settings);
            }
            if ui.button("Change host").clicked() {
                wish = Some(Wish::ChangeHost);
            }
        });
        wish
    }

    fn boxes(&mut self, ui: &mut egui::Ui) -> Option<Wish> {
        // A hand-made key file is enough for the first start.
        let asks_key = self.changing || !self.key_is_saved;
        heading(ui, "Connect to a computer");
        // Nobody can see what is in the key's box to select it, so pasting replaces all of it.
        let pasted = |input: &egui::InputState| {
            let mut events = input.events.iter();
            events.any(|event| matches!(event, egui::Event::Paste(_)))
        };
        if ui.memory(|memory| memory.has_focus(Id::unique(KEY_BOX))) && ui.input(pasted) {
            self.key.clear();
        }
        let mut entered = false;
        let mut text_box = |ui: &mut egui::Ui, text: &mut String, label: &str, key: bool| {
            let label = ui.label(label);
            let max = if key { MAX_KEY } else { MAX_ADDRESS };
            let text_box = TextEdit::singleline(text)
                .id(Id::unique(if key { KEY_BOX } else { ADDRESS_BOX }))
                .password(key)
                .char_limit(max)
                .margin(Vec2::new(10.0, 8.0))
                .desired_width(f32::INFINITY);
            let shown = ui.add(text_box).labelled_by(label.id);
            entered |= shown.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
            shown
        };
        let mut first = text_box(ui, &mut self.address, "Host address", false);
        ui.add_space(8.0);
        if asks_key {
            let key = text_box(ui, &mut self.key, "Host key", true);
            // No undo here. The state that egui keeps shares its history with this copy.
            if let Some(mut state) = TextEditState::load(ui.ctx(), key.id) {
                state.clear_undoer();
            }
            if self.note.is_some() && args::address(self.address.trim()).is_ok() {
                first = key;
            }
        }
        if self.key_is_saved {
            let text = match asks_key {
                true => "Leave the key empty to use the one saved on this computer.",
                false => "The key saved on this computer will be used.",
            };
            ui.label(RichText::new(text).color(GREY));
        }
        if self.entered {
            first.request_focus();
        }
        ui.add_space(14.0);
        let mut wish = None;
        ui.vertical_centered(|ui| {
            if main_button(ui, "Connect", false) || entered {
                wish = Some(Wish::Connect);
            }
            ui.add_space(6.0);
            problem(ui, self.note.as_deref());
            if self.is_ready() && (ui.button("Back").clicked() || escape(ui)) {
                wish = Some(Wish::Back);
            }
        });
        wish
    }

    fn connecting(&self, ui: &mut egui::Ui) -> Option<Wish> {
        if let Some(waiting) = &self.waiting {
            return updating_host(ui, waiting).then_some(Wish::Back);
        }
        let mut wish = None;
        ui.vertical_centered(|ui| {
            ui.add_space(70.0);
            let host = self.target.as_ref().map_or("", |target| &target.host);
            name(ui, &format!("Connecting to {host}..."));
            ui.add_space(30.0);
            if ui.button("Cancel").clicked() || escape(ui) {
                wish = Some(Wish::Back);
            }
        });
        wish
    }

    fn change_settings(&mut self, ui: &mut egui::Ui) -> Option<Wish> {
        heading(ui, "Settings");
        let before = self.settings.clone();
        ui.label("Quality");
        ui.columns(Quality::ALL.len(), |columns| {
            for (ui, quality) in columns.iter_mut().zip(Quality::ALL) {
                let chosen = self.settings.quality == quality;
                let text = RichText::new(quality.name());
                let mut button = Button::new(if chosen {
                    text.color(Color32::WHITE)
                } else {
                    text
                });
                if chosen {
                    button = button.fill(BLUE);
                }
                let size = Vec2::new(ui.available_width(), 34.0);
                if ui.add_sized(size, button).clicked() {
                    self.settings.quality = quality;
                }
            }
        });
        ui.add_space(8.0);
        let label = ui.label("Volume");
        let volume = ui.scope(|ui| {
            // Leaves room for the number, which would be higher than the slider.
            ui.spacing_mut().slider_width = ui.available_width() - 70.0;
            ui.spacing_mut().button_padding.y = 0.0;
            let volume = egui::Slider::new(&mut self.settings.volume, 0..=100);
            ui.add(volume).labelled_by(label.id)
        });
        let volume = volume.inner;
        ui.add_space(8.0);
        ui.checkbox(&mut self.settings.clipboard, "Share the clipboard");
        ui.checkbox(&mut self.settings.immersive, "Start in immersive mode");
        ui.add_space(6.0);
        let text = "Changes are used from the next connection.";
        ui.label(RichText::new(text).color(GREY));

        // Not at every step of a drag.
        let changed = self.settings != before && !volume.dragged();
        if (changed || volume.drag_stopped())
            && let Some(file) = self.file(SETTINGS_FILE)
        {
            self.note = self.settings.save(&file).err();
        }
        problem(ui, self.note.as_deref());
        ui.add_space(8.0);
        let mut wish = None;
        ui.horizontal(|ui| {
            if ui.button("Back").clicked() || escape(ui) {
                wish = Some(Wish::Back);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let version = concat!("Version ", env!("CARGO_PKG_VERSION"));
                ui.label(RichText::new(version).color(GREY));
            });
        });
        wish
    }
}

fn failed(ui: &mut egui::Ui, why: &str, wrong_key: bool, entered: bool) -> Option<Wish> {
    let mut wish = None;
    ui.vertical_centered(|ui| {
        ui.add_space(40.0);
        problem(ui, Some(why));
        ui.add_space(20.0);
        if main_button(ui, "Try again", entered) {
            wish = Some(Wish::Again);
        }
        ui.add_space(12.0);
        if wrong_key && ui.button("Change host").clicked() {
            wish = Some(Wish::ChangeHost);
        }
        if !wrong_key && ui.button("Back").clicked() || escape(ui) {
            wish = Some(Wish::Back);
        }
    });
    wish
}

/// While the client is updated, see [`update::run`].
pub fn updating(ui: &mut egui::Ui, progress: Option<(Version, u8)>) {
    style(ui);
    let margin = egui::Frame::central_panel(ui.style()).inner_margin(28);
    egui::CentralPanel::default().frame(margin).show(ui, |ui| {
        ui.vertical_centered(|ui| {
            ui.add_space(70.0);
            let Some((version, percent)) = progress else {
                return name(ui, "Looking for an update...");
            };
            name(ui, &format!("Updating to version {version}..."));
            ui.add_space(20.0);
            ui.add(egui::ProgressBar::new(f32::from(percent) / 100.0).show_percentage());
            ui.add_space(20.0);
            let text = "WR-Connect starts again and goes on by itself.";
            ui.label(RichText::new(text).color(GREY));
        });
    });
}

/// While an older host updates itself. True if the user cancels.
fn updating_host(ui: &mut egui::Ui, waiting: &Waiting) -> bool {
    let mut cancel = false;
    ui.vertical_centered(|ui| {
        ui.add_space(50.0);
        name(ui, "Updating the host...");
        ui.add_space(16.0);
        ui.label(waiting.in_words());
        ui.add_space(8.0);
        let minutes = GIVE_UP.as_secs() / 60;
        let text = format!("It connects by itself then. This can take up to {minutes} minutes.");
        ui.label(RichText::new(text).color(GREY));
        ui.add_space(24.0);
        cancel = ui.button("Cancel").clicked() || escape(ui);
    });
    cancel
}

/// A box in the middle of the dimmed picture. True if the user cancels, which only the mouse can do:
/// keys that were meant for the host must not.
fn reconnecting(ui: &mut egui::Ui, waiting: Option<&Waiting>) -> bool {
    let mut cancel = false;
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE)
        .show(ui, |ui| {
            ui.add_space((ui.available_height() / 2.0 - 70.0).max(0.0));
            let width = (ui.available_width() - 60.0).min(400.0);
            ui.horizontal(|ui| {
                // The margins of the box are 20 wide.
                ui.add_space((ui.available_width() - width - 40.0).max(0.0) / 2.0);
                egui::Frame::popup(ui.style())
                    .inner_margin(20)
                    .show(ui, |ui| {
                        ui.set_width(width);
                        ui.vertical_centered(|ui| match waiting {
                            Some(waiting) if *waiting != Waiting::Reconnecting => {
                                cancel = updating_host(ui, waiting);
                            }
                            _ => {
                                ui.label(Waiting::Reconnecting.in_words());
                                ui.add_space(14.0);
                                cancel = ui.button("Cancel").clicked();
                            }
                        });
                    });
            });
        });
    cancel
}

/// Waits for an attempt that was not begun in the menu, and shows the window only if the host has to
/// update itself first.
pub fn wait_for(
    sdl: impl FnOnce() -> Result<Sdl, String>,
    attempt: &Attempt,
) -> Result<Result<Connected, Trouble>, String> {
    let waiting = loop {
        if let Some(result) = attempt.result(LOOK) {
            return Ok(result);
        }
        if let Some(waiting) = attempt.waiting() {
            break waiting;
        }
    };
    let sdl = sdl()?;
    let mut window = Window::open(&sdl, TITLE, (SIZE.0 as u32, SIZE.1 as u32))?;
    let mut ui = Ui::new(&window);
    let mut shown = waiting;
    loop {
        if let Some(result) = attempt.result(Duration::ZERO) {
            return Ok(result);
        }
        let now = attempt.waiting().unwrap_or_else(|| shown.clone());
        if now != shown {
            shown = now;
            ui.redraw();
        }
        if ui.rest().is_zero() {
            let mut cancel = false;
            ui.draw(&mut window, |ui| {
                style(ui);
                let margin = egui::Frame::central_panel(ui.style()).inner_margin(28);
                egui::CentralPanel::default().frame(margin).show(ui, |ui| {
                    cancel |= updating_host(ui, &shown);
                });
            })?;
            if cancel {
                return Ok(Err(Trouble::Cancelled));
            }
        }
        // Also after drawing, as in `choose`.
        if let Some(event) = window.wait(ui.rest().min(LOOK))? {
            if closes(&event) {
                return Ok(Err(Trouble::Cancelled));
            }
            ui.event(&event, &window);
        }
    }
}

/// Nothing has the keyboard at first, so that no key that is still held takes over.
fn in_use(ui: &mut egui::Ui) -> Option<Wish> {
    let mut wish = None;
    ui.vertical_centered(|ui| {
        ui.add_space(50.0);
        ui.label("Another computer is connected to the host, or was a few seconds ago.");
        ui.add_space(24.0);
        let size = Vec2::new(200.0, 44.0);
        if ui.add_sized(size, Button::new("Take over")).clicked() {
            wish = Some(Wish::TakeOver);
        }
        ui.add_space(12.0);
        if ui.button("Cancel").clicked() || escape(ui) {
            wish = Some(Wish::Back);
        }
    });
    wish
}

pub(crate) fn style(ui: &mut egui::Ui) {
    let style = ui.style_mut();
    for font in style.text_styles.values_mut() {
        *font = FontId::proportional(16.0);
    }
    style.spacing.item_spacing = Vec2::new(10.0, 8.0);
    style.spacing.button_padding = Vec2::new(16.0, 7.0);
    style.spacing.icon_width = 20.0;
    style.interaction.selectable_labels = false;
    style.visuals.override_text_color = Some(Color32::from_gray(235));
    style.visuals.selection.bg_fill = BLUE;
    let widgets = &mut style.visuals.widgets;
    for widget in [
        &mut widgets.noninteractive,
        &mut widgets.inactive,
        &mut widgets.hovered,
        &mut widgets.active,
    ] {
        widget.corner_radius = CornerRadius::same(6);
    }
}

fn heading(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(22.0));
    ui.add_space(10.0);
}

/// Large, and cut off rather than wider than the window.
fn name(ui: &mut egui::Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).size(22.0)).truncate());
}

fn problem(ui: &mut egui::Ui, why: Option<&str>) {
    if let Some(why) = why {
        ui.label(RichText::new(why).color(RED));
    }
}

/// The one that most people want. Enter presses it, unless something else has the keyboard.
fn main_button(ui: &mut egui::Ui, text: &str, focus: bool) -> bool {
    let text = RichText::new(text).size(20.0).color(Color32::WHITE);
    let button = ui.add_sized(Vec2::new(240.0, 52.0), Button::new(text).fill(BLUE));
    if focus {
        button.request_focus();
    }
    let nothing = ui.memory(|memory| memory.focused().is_none());
    button.clicked() || nothing && ui.input(|input| input.key_pressed(Key::Enter))
}

/// Two small buttons beside each other in the middle.
fn pair(ui: &mut egui::Ui, buttons: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.add_space((ui.available_width() - 230.0).max(0.0) / 2.0);
        buttons(ui);
    });
}

pub(crate) fn escape(ui: &egui::Ui) -> bool {
    ui.input(|input| input.key_pressed(Key::Escape))
}

/// Shows the menu and the sessions that it starts, until the user closes the window. `folder` is
/// where this user's settings and key are. If it updates itself, this returns and the program must
/// end. `newest` finds out what the newest release is.
pub fn run(
    sdl: &Sdl,
    folder: Option<&Path>,
    updates: Option<Arc<dyn Updates>>,
    newest: Option<Newest>,
    mut begin: Begin,
) -> Result<(), String> {
    let mut window = Window::open(sdl, TITLE, (SIZE.0 as u32, SIZE.1 as u32))?;
    let mut menu = Menu::new(folder.map(Path::to_owned));
    menu.newest = newest;
    if updates.is_none() {
        menu.not_updated = Some(NEVER_UPDATES.into());
    }
    // They last for a session, and also when it is lost and comes back.
    let (mut overlay, mut muted, mut game_mouse) = (false, false, false);
    loop {
        let begin = mem::replace(&mut begin, Begin::Updated);
        let mut updated = Ok(());
        let chosen = choose(
            &mut window,
            &mut menu,
            updates.as_ref(),
            begin,
            &mut updated,
        )?;
        let Some((connected, same_window)) = chosen else {
            return Ok(());
        };
        if !same_window {
            (overlay, muted, game_mouse) = (false, false, false);
        }
        // In case that was faster than drawing.
        update::report(updates.as_ref());
        let saved = menu.remember().inspect_err(|why| eprintln!("{why}"));
        let file = menu.file(SETTINGS_FILE);
        let mut options = Options {
            view_only: false,
            settings: menu.settings.clone(),
            immersive_changed: &mut |on| {
                if let Some(file) = &file
                    && let Err(why) = Settings::save_immersive(file, on)
                {
                    eprintln!("{why}");
                }
            },
            stats: None,
            hardware_decoding: false,
            overlay,
            muted,
            game_mouse,
            notice: saved.map_err(|_| NOT_SAVED).and(updated).err(),
        };
        if !same_window {
            window.show(TITLE, SESSION_SIZE);
        }
        let end = session::run(sdl, &mut window, connected, &mut options);
        menu.settings.immersive = options.settings.immersive;
        (overlay, muted) = (options.overlay, options.muted);
        game_mouse = options.game_mouse;
        let why = match end {
            Ok(End::Closed) => return Ok(()),
            Ok(End::Disconnected) => {
                menu.go_home();
                continue;
            }
            Ok(End::Lost(why)) => {
                eprintln!("The connection to the host ended. {why}");
                menu.reconnect(window.waker());
                continue;
            }
            Ok(end) => end.in_words().unwrap_or_default(),
            Err(why) => why,
        };
        menu.go(Screen::Failed {
            why,
            wrong_key: false,
        });
    }
}

/// After a lost connection from the command line, see [`Menu::for_command_line`]. `None` if the user
/// cancelled or closed the window, or the client is being updated. An error is why there will be no
/// connection.
pub fn reconnect(
    window: &mut Window,
    menu: &mut Menu,
    updates: Option<&Arc<dyn Updates>>,
) -> Result<Option<Connected>, String> {
    menu.reconnect(window.waker());
    let chosen = choose(window, menu, updates, Begin::Updated, &mut Ok(()))?;
    Ok(chosen.map(|(connected, same_window)| {
        if !same_window {
            window.show(TITLE, SESSION_SIZE);
        }
        connected
    }))
}

/// Makes the window as large as the menu, and visible.
fn show_menu(window: &mut Window) {
    let units = window.units_per_point();
    let size = ((SIZE.0 * units) as u32, (SIZE.1 * units) as u32);
    window.show(TITLE, size);
}

/// Shows the menu until there is a connection, or `None` if the user closed the window. Everything
/// that egui remembers of what was typed goes with it. `updated` becomes an error if the client could
/// not be updated before connecting. With the connection comes whether the window is still as the
/// lost session left it.
fn choose(
    window: &mut Window,
    menu: &mut Menu,
    updates: Option<&Arc<dyn Updates>>,
    begin: Begin,
    updated: &mut Result<(), &'static str>,
) -> Result<Option<(Connected, bool)>, String> {
    let mut dimmed = matches!(menu.screen, Screen::Reconnecting);
    if dimmed {
        // Only the title would be wrong.
        let _ = window.sdl_window().set_title("WR-Connect - reconnecting");
    } else {
        show_menu(window);
    }
    let mut ui = Ui::new(window);
    // A key that is typed again must not be lost once more to an update that keeps failing.
    let mut look = !matches!(begin, Begin::AskKey(_));
    match begin {
        Begin::Fresh => {
            if let Some(updates) = updates {
                let words = [UPDATED_WORD.into()];
                match update::run(window, &mut ui, updates, &words)? {
                    Next::GoOn(trouble) => {
                        menu.note = trouble.map(|it| it.to_string());
                    }
                    Next::End => return Ok(None),
                }
            }
        }
        Begin::Updated => {}
        Begin::Connect(host) => {
            menu.resume(host, false);
            if menu.aim() {
                menu.connect(Request::Check, false, window.waker());
            }
        }
        Begin::AskKey(host) => menu.resume(host, true),
    }
    let mut drawn = false;
    loop {
        // What the user did before goes first, so that cancelling and closing always win.
        if !window.has_events() && !ui.has_events() {
            if let Some(connected) = menu.connected() {
                return Ok(Some((connected, dimmed)));
            }
            // The host of a lost connection came back newer: this client follows it.
            if let Some(host) = menu.newer.take()
                && let Some(updates) = updates
            {
                let words = menu.words();
                match update::run(window, &mut ui, updates, &words)? {
                    Next::GoOn(trouble) => {
                        let trouble = trouble.map(|it| it.to_string());
                        menu.go(Screen::Failed {
                            why: too_old(host, trouble.as_deref()),
                            wrong_key: false,
                        });
                    }
                    Next::End => {
                        window.let_go();
                        return Ok(None);
                    }
                }
            }
        }
        if menu.command_line.is_some() {
            match &menu.screen {
                Screen::Failed { why, .. } => return Err(why.clone()),
                // Cancelled.
                Screen::Ready | Screen::Host => {
                    window.let_go();
                    menu.hang_up();
                    return Ok(None);
                }
                _ => {}
            }
        }
        if dimmed && !matches!(menu.screen, Screen::Reconnecting) {
            dimmed = false;
            window.clear()?;
            show_menu(window);
            // The window dropped what it drew for the old one, such as the letters.
            ui = Ui::new(window);
        }
        if menu.entered {
            ui.redraw();
        }
        if ui.rest().is_zero() {
            let mut wish = None;
            ui.draw(window, |ui| wish = menu.show(ui).or(wish))?;
            if !mem::replace(&mut drawn, true) {
                update::report(updates);
            }
            // Before connecting, but not while the user only decides about the same connection.
            if let Some(updates) = updates
                && let Some(wish @ (Wish::Connect | Wish::Again)) = wish
            {
                if wish == Wish::Connect && !menu.aim() {
                    continue;
                }
                let next = match mem::replace(&mut look, true) {
                    true => update::run(window, &mut ui, updates, &menu.words())?,
                    false => Next::GoOn(None),
                };
                match next {
                    Next::GoOn(trouble) => {
                        menu.not_updated = trouble.as_ref().map(ToString::to_string);
                        *updated = trouble.map_or(Ok(()), |it| Err(it.what));
                    }
                    Next::End => {
                        window.let_go();
                        menu.hang_up();
                        return Ok(None);
                    }
                }
                menu.grant(wish, window.waker());
            } else if let Some(wish) = wish {
                menu.grant(wish, window.waker());
            }
        }
        // Also after drawing: a large window can take longer to draw than the pause between two
        // pictures, and events must not wait for that to end.
        if let Some(event) = window.wait(ui.rest())? {
            if closes(&event) {
                window.let_go();
                menu.hang_up();
                return Ok(None);
            }
            // What is typed at the dimmed picture was meant for the host.
            let typed = matches!(
                event,
                Event::KeyDown { .. } | Event::KeyUp { .. } | Event::TextInput { .. }
            );
            if !(dimmed && typed) {
                ui.event(&event, window);
            }
        }
    }
}
