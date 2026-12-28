//! What the window shows while there is no session: where to connect to, how that goes, and the
//! settings.
//!
//! The host and its key are saved only once the host has accepted the key, or once an invite has
//! worked: it works only once.
//!
//! After a lost connection the window stays as it is, with the last picture dimmed, until there is
//! a connection again or the user cancels.

use std::ffi::OsString;
use std::mem;
use std::net::{IpAddr, Ipv4Addr, SocketAddrV4};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Weak};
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
use zeroize::{Zeroize, Zeroizing};

use crate::args::{self, BadAddress, Begin, DEFAULT_PORT, NOT_AN_ADDRESS};
use crate::attempt::{Attempt, GIVE_UP, Newest, Trouble, Waiting, Way, too_old};
use crate::connect::{KEY_FILE, NOT_FOUND, find, read_key, save_key};
use crate::guest::{Guest, PROGRAM};
use crate::invite::{self, AuthKey, Invite, is_invite, is_tailscale};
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
const SECRET_BOX: &str = "secret";

/// Where the owner makes a key for a guest.
const KEYS_PAGE: &str = "https://login.tailscale.com/admin/settings/keys";
/// The longest that the window waits for the address of the host. Looking begins well before.
const LOOK_UP: Duration = Duration::from_secs(3);

const IS_THE_KEY: &str = "That is the host key. Here goes only the host's name or IP address.";
const NOT_SAVED: &str = "The host or its key could not be saved on this computer.";

const NOT_TAILSCALE: &str = "A guest needs the host's Tailscale address, which begins with 100. \
                             Enter that one under Change host first.";
const NOT_COPIED: &str = "Another program is using the clipboard. Try again.";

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
    /// `fix` is where to go if trying again may not be enough.
    Failed {
        why: String,
        fix: Option<Wish>,
    },
    /// With the name of who is connected.
    InUse(String),
    Settings,
    /// The box for an invite.
    Invite,
    /// Whether the invite may replace what is saved.
    Replace,
    /// For the owner, to make one.
    NewInvite,
    /// It is on the clipboard.
    Copied,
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
    /// To the box for an invite.
    Invite,
    /// To make one.
    NewInvite,
    OpenKeysPage,
    CopyInvite,
}

/// Where to connect to.
struct Target {
    /// As it is saved.
    host: String,
    address: (String, u16),
    key: Arc<HostKey>,
    /// The key was typed, and the host has not accepted it yet.
    new_key: bool,
    /// The host is one that a guest was invited to.
    invited: bool,
    /// From an invite that was not used yet.
    auth: Option<Arc<AuthKey>>,
}

/// The host's address for an invite, or why there is none.
type HostAddress = Result<(Ipv4Addr, u16), &'static str>;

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
    /// The box for an invite, or for what the owner makes one from. It is wiped on every other screen.
    pub secret: String,
    /// The program that takes a guest to the host.
    pub guest_program: PathBuf,
    /// The way to an invited host, from connecting until the user is done with it.
    guest: Option<Arc<Guest>>,
    /// The newest one, which may still be ending.
    last_guest: Weak<Guest>,
    host_address: Option<Receiver<HostAddress>>,
    /// For the clipboard.
    made: Option<Zeroizing<String>>,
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
    /// It did not even look, because the invite would have to be pasted again.
    not_looked: bool,
    /// The host has this newer version, and this client did not just look for an update.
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
            secret: String::new(),
            guest_program: std::env::current_exe()
                .map(|exe| exe.with_file_name(PROGRAM))
                .unwrap_or_default(),
            guest: None,
            last_guest: Weak::new(),
            host_address: None,
            made: None,
            note: None,
            target: None,
            attempt: None,
            waiting: None,
            host_failed: false,
            newest: None,
            not_updated: None,
            not_looked: false,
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
            invited: false,
            auth: None,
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
        if !self.secret.is_empty() && !matches!(screen, Screen::Replace) {
            self.secret.zeroize();
            self.forget = true;
        }
        self.screen = screen;
        self.note = None;
        self.entered = true;
    }

    fn go_home(&mut self) {
        self.keep_joined();
        // It ends once connecting has stopped too, so that the host still hears of that.
        self.guest = None;
        self.key_is_saved = self.file(KEY_FILE).is_some_and(|file| file.exists());
        self.go(match () {
            _ if self.changing => Screen::Host,
            _ if self.is_ready() => Screen::Ready,
            _ if self.is_new() => Screen::Invite,
            _ => Screen::Host,
        });
    }

    fn is_ready(&self) -> bool {
        self.settings.host.is_some() && self.key_is_saved
    }

    /// Nothing is saved yet. Most who are new are guests, so they begin with the invite.
    fn is_new(&self) -> bool {
        self.folder.is_some() && self.settings.host.is_none() && !self.key_is_saved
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
                self.key.zeroize();
                self.forget = true;
                self.go_home();
            }
            Wish::Settings => self.go(Screen::Settings),
            Wish::Invite => {
                // Then this is the first screen again, and connecting comes back to it.
                self.changing &= !self.is_new();
                self.go(Screen::Invite);
            }
            Wish::NewInvite => {
                self.look_up();
                self.go(Screen::NewInvite);
            }
            Wish::OpenKeysPage => {
                if let Err(why) = sdl3::url::open_url(KEYS_PAGE) {
                    self.note = Some(format!("Open {KEYS_PAGE} in your browser. {why}"));
                }
            }
            Wish::CopyInvite => match self.make_invite() {
                Ok(text) => self.made = Some(text),
                Err(why) => {
                    // The next try needs it again.
                    self.look_up();
                    self.note = Some(why);
                    self.entered = true;
                }
            },
            Wish::Back => {
                self.attempt = None;
                if matches!(self.screen, Screen::Host) {
                    self.changing = false;
                    self.key.zeroize();
                    self.forget = true;
                    self.address = self.settings.host.clone().unwrap_or_default();
                }
                self.go_home();
            }
        }
    }

    /// Takes what is saved or typed as the target. If it cannot be used, the screen says why.
    fn aim(&mut self) -> bool {
        // An invite in the box for the address is as good.
        if matches!(self.screen, Screen::Host) && is_invite(&self.address) {
            let text = mem::take(&mut self.address);
            self.address = self.settings.host.clone().unwrap_or_default();
            self.forget = true;
            self.go(Screen::Invite);
            self.secret = text;
        }
        let target = match self.screen {
            Screen::Invite | Screen::Replace => self.read_invite(),
            _ => self.typed().map(Some),
        };
        match target {
            Ok(Some(target)) => {
                // The one of the last target may lead somewhere else, or have a used key.
                self.guest = None;
                self.target = Some(target);
                true
            }
            Ok(None) => {
                self.go(Screen::Replace);
                false
            }
            Err(why) => {
                self.note = Some(why);
                self.entered = true;
                false
            }
        }
    }

    /// Where the pasted invite leads. `None` if the user has to be asked first, because it replaces
    /// what is saved.
    fn read_invite(&mut self) -> Result<Option<Target>, String> {
        let invite: Invite = self.secret.parse()?;
        let key_file = self.file(KEY_FILE).ok_or(NOT_SAVED)?;
        let (ip, port) = invite.address();
        let host = match port {
            DEFAULT_PORT => ip.to_string(),
            _ => SocketAddrV4::new(ip, port).to_string(),
        };
        // The owner's own way to the same host is not the guest's.
        let other_host = |saved: &String| *saved != host || !self.settings.invited;
        let same_key =
            || read_key(&key_file).is_ok_and(|key| key.to_text() == invite.key.to_text());
        let replaces =
            self.settings.host.as_ref().is_some_and(other_host) || key_file.exists() && !same_key();
        if replaces && !matches!(self.screen, Screen::Replace) {
            return Ok(None);
        }
        Ok(Some(Target {
            host,
            address: (ip.to_string(), port),
            key: Arc::new(invite.key),
            new_key: true,
            invited: true,
            auth: Some(Arc::new(invite.auth)),
        }))
    }

    /// Whether the target's invite was not used yet.
    fn has_invite(&self) -> bool {
        let target = self.target.as_ref();
        target.is_some_and(|target| target.auth.is_some())
    }

    /// An invite works once, so what was in it is saved as soon as it has worked.
    fn keep_joined(&mut self) {
        if self.has_invite()
            && self.guest.as_ref().is_some_and(|guest| guest.joined())
            && let Err(why) = self.remember()
        {
            eprintln!("{why}");
        }
    }

    /// Begins to look for the address of the saved host, for an invite.
    fn look_up(&mut self) {
        let host = self.settings.host.as_deref();
        let Some((host, port)) = host.and_then(|host| args::address(host).ok()) else {
            return;
        };
        let (tell, told) = mpsc::channel();
        self.host_address = Some(told);
        thread::spawn(move || {
            let found = find(&host, port);
            let ip = found.iter().find_map(|address| match address.ip() {
                IpAddr::V4(ip) if is_tailscale(ip) => Some(ip),
                _ => None,
            });
            let why = if found.is_empty() {
                NOT_FOUND
            } else {
                NOT_TAILSCALE
            };
            // An error means that nobody waits for it any more.
            let _ = tell.send(ip.map(|ip| (ip, port)).ok_or(why));
        });
    }

    fn make_invite(&mut self) -> Result<Zeroizing<String>, String> {
        let auth = self.secret.parse()?;
        let key = read_key(&self.file(KEY_FILE).ok_or(NOT_SAVED)?)?;
        let address = self.host_address.take();
        let address = address.and_then(|told| told.recv_timeout(LOOK_UP).ok());
        let (ip, port) = address.unwrap_or(Err(NOT_FOUND))?;
        let invite = Invite::new(ip, port, key, auth).ok_or(NOT_TAILSCALE)?;
        Ok(invite.to_text())
    }

    /// The invite that was just made. Say with [`Self::copied`] whether it is on the clipboard.
    pub fn made_invite(&mut self) -> Option<Zeroizing<String>> {
        self.made.take()
    }

    pub fn copied(&mut self, is_there: bool) {
        if is_there {
            self.go(Screen::Copied);
        } else {
            self.look_up();
            self.note = Some(NOT_COPIED.into());
            self.entered = true;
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
            Err(BadAddress::IsSecret) => {
                self.address.clear();
                self.forget = true;
                return Err(NOT_AN_ADDRESS.into());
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
            invited: self.settings.invited && self.settings.host.as_ref() == Some(&host),
            host,
            address,
            key: Arc::new(key),
            new_key,
            auth: None,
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
        let key = target.key.clone();
        let (host, port) = &target.address;
        let ip = host.parse().ok().filter(|ip| is_tailscale(*ip));
        let way = match (ip, &self.folder) {
            (Some(ip), Some(folder)) if target.invited => {
                let guest = self.guest.get_or_insert_with(|| {
                    let (program, auth) = (self.guest_program.clone(), target.auth.clone());
                    let host = SocketAddrV4::new(ip, *port);
                    Arc::new(Guest::new(program, folder, host, auth))
                });
                self.last_guest = Arc::downgrade(guest);
                Way::Guest(guest.clone())
            }
            _ => Way::Address(host.clone(), *port),
        };
        // Dropping the last one also cancels it, if it still runs.
        self.attempt = None;
        let before = self.thread.take();
        let newest = self.newest;
        let (attempt, thread) = Attempt::start(way, key, first, newest, lost, before, wake);
        self.attempt = Some(attempt);
        self.thread = Some(thread);
        self.waiting = None;
        self.host_failed = false;
        self.go(match lost {
            true => Screen::Reconnecting,
            false => Screen::Connecting,
        });
    }

    /// Before an update, which cannot replace the guest's program while that runs.
    fn end_guest(&mut self) {
        if let Some(guest) = self.last_guest.upgrade() {
            self.hang_up();
            guest.end();
        }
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
        self.keep_joined();
        self.guest = None;
    }

    /// The connection, once there is one. If there is none, the screen says why.
    pub fn connected(&mut self) -> Option<Connected> {
        self.keep_joined();
        let attempt = self.attempt.as_ref()?;
        let Some(result) = attempt.result(Duration::ZERO) else {
            let waiting = attempt.waiting();
            // Draws it.
            self.entered |= waiting != self.waiting;
            self.waiting = waiting;
            return None;
        };
        self.attempt = None;
        let (why, fix) = match result {
            Ok(connected) => return Some(connected),
            Err(Trouble::NotConnected(NotConnected::InUse(name))) => {
                self.go(Screen::InUse(name));
                return None;
            }
            // Only by the user, who is on another screen by now.
            Err(Trouble::Cancelled) => return None,
            Err(Trouble::HostUpdate { why, gave_up }) => {
                self.host_failed = gave_up;
                (why, None)
            }
            Err(Trouble::Guest(why)) => {
                let fix = why.needs_invite() || self.has_invite();
                (why.to_string(), fix.then_some(Wish::Invite))
            }
            Err(Trouble::NotConnected(NotConnected::OtherVersion { host, answer })) => {
                let not_looked = mem::take(&mut self.not_looked);
                let reconnecting = matches!(self.screen, Screen::Reconnecting);
                if answer.is_none() && (reconnecting || not_looked) {
                    self.newer = Some(host);
                }
                (too_old(host, self.not_updated.as_deref()), None)
            }
            Err(Trouble::NotConnected(why)) => {
                let invited = self.target.as_ref().is_some_and(|target| target.invited);
                let fix = match invited {
                    true => Wish::Invite,
                    false => Wish::ChangeHost,
                };
                let wrong_key = matches!(why, NotConnected::Refused(_));
                (why.to_string(), wrong_key.then_some(fix))
            }
        };
        self.go(Screen::Failed { why, fix });
        None
    }

    /// The host has accepted the key, or the invite has worked.
    fn remember(&mut self) -> Result<(), String> {
        self.key.zeroize();
        self.changing = false;
        let (Some(folder), Some(target)) = (&self.folder, &mut self.target) else {
            return Ok(());
        };
        self.address.clone_from(&target.host);
        target.auth = None;
        if target.new_key {
            save_key(&folder.join(KEY_FILE), &target.key)?;
            target.new_key = false;
        }
        if self.settings.host.as_ref() != Some(&target.host)
            || self.settings.invited != target.invited
        {
            self.settings.host = Some(target.host.clone());
            self.settings.invited = target.invited;
            self.settings.save(&folder.join(SETTINGS_FILE))?;
        }
        Ok(())
    }

    /// Draws the screen, and says what the user asked for.
    pub fn show(&mut self, ui: &mut egui::Ui) -> Option<Wish> {
        style(ui);
        if mem::take(&mut self.forget) {
            ui.data_mut(|data| {
                for id in [ADDRESS_BOX, KEY_BOX, SECRET_BOX] {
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
                    Screen::Failed { why, fix } => failed(ui, why, *fix, self.entered),
                    Screen::InUse(name) => in_use(ui, name),
                    Screen::Settings => self.change_settings(ui),
                    Screen::Invite => self.paste_invite(ui),
                    Screen::Replace => replace(ui),
                    Screen::NewInvite => self.new_invite(ui),
                    Screen::Copied => copied(ui, self.entered),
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
        let may_invite = !self.settings.invited;
        row(ui, if may_invite { 372.0 } else { 230.0 }, |ui| {
            if ui.button("Settings").clicked() {
                wish = Some(Wish::Settings);
            }
            if ui.button("Change host").clicked() {
                wish = Some(Wish::ChangeHost);
            }
            if may_invite && ui.button("Invite someone").clicked() {
                wish = Some(Wish::NewInvite);
            }
        });
        wish
    }

    fn paste_invite(&mut self, ui: &mut egui::Ui) -> Option<Wish> {
        // As the first screen it has nothing to go back to, only another way on.
        let new = self.is_new();
        let mut wish = None;
        let text = "Connect with an invite";
        if !new {
            heading(ui, text);
        } else if heading_beside(ui, text, "Enter an address") {
            wish = Some(Wish::ChangeHost);
        }
        let mut entered = false;
        let shown = hidden_box(ui, &mut self.secret, "Invite", SECRET_BOX, &mut entered);
        if self.entered {
            shown.request_focus();
        }
        let done = self.finish_boxes(ui, "Connect", Wish::Connect, entered, !new);
        wish.or(done)
    }

    fn new_invite(&mut self, ui: &mut egui::Ui) -> Option<Wish> {
        heading(ui, "Invite someone");
        let mut wish = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.label("1. Open");
            if ui.link("Tailscale's Keys page").clicked() {
                wish = Some(Wish::OpenKeysPage);
            }
            ui.label("and choose Generate auth key.");
        });
        ui.label(
            "2. Set Expiration to 1 day and add the tag tag:wr-guest. Leave Reusable and Ephemeral \
             off.",
        );
        let mut entered = false;
        let label = "3. Generate the key and paste it here:";
        let shown = hidden_box(ui, &mut self.secret, label, SECRET_BOX, &mut entered);
        if self.entered {
            shown.request_focus();
        }
        let done = self.finish_boxes(ui, "Copy invite", Wish::CopyInvite, entered, true);
        wish.or(done)
    }

    /// What is below the boxes of a screen.
    fn finish_boxes(
        &self,
        ui: &mut egui::Ui,
        text: &str,
        main: Wish,
        entered: bool,
        back: bool,
    ) -> Option<Wish> {
        let mut wish = None;
        ui.add_space(14.0);
        ui.vertical_centered(|ui| {
            if main_button(ui, text, false) || entered {
                wish = Some(main);
            }
            ui.add_space(6.0);
            problem(ui, self.note.as_deref());
            if back && (ui.button("Back").clicked() || escape(ui)) {
                wish = Some(Wish::Back);
            }
        });
        wish
    }

    fn boxes(&mut self, ui: &mut egui::Ui) -> Option<Wish> {
        // A hand-made key file is enough for the first start.
        let asks_key = self.changing || !self.key_is_saved;
        let mut wish = None;
        if heading_beside(ui, "Connect to a computer", "I have an invite") {
            wish = Some(Wish::Invite);
        }
        let mut entered = false;
        let address = TextEdit::singleline(&mut self.address).char_limit(MAX_ADDRESS);
        let mut first = text_box(ui, address, "Host address", ADDRESS_BOX, &mut entered);
        ui.add_space(8.0);
        if asks_key {
            let key = hidden_box(ui, &mut self.key, "Host key", KEY_BOX, &mut entered);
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
        let done = self.finish_boxes(ui, "Connect", Wish::Connect, entered, self.is_ready());
        wish.or(done)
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
            if self.guest.is_some() {
                ui.add_space(8.0);
                let text = "The first time can take up to two minutes.";
                ui.label(RichText::new(text).color(GREY));
            }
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

/// A box with its label above it. `entered` becomes true with Enter.
fn text_box(
    ui: &mut egui::Ui,
    text_box: TextEdit,
    label: &str,
    id: &str,
    entered: &mut bool,
) -> egui::Response {
    let label = ui.label(label);
    let text_box = text_box
        .id(Id::unique(id))
        .margin(Vec2::new(10.0, 8.0))
        .desired_width(f32::INFINITY);
    let shown = ui.add(text_box).labelled_by(label.id);
    *entered |= shown.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
    shown
}

/// One that shows only dots.
fn hidden_box(
    ui: &mut egui::Ui,
    text: &mut String,
    label: &str,
    id: &str,
    entered: &mut bool,
) -> egui::Response {
    // Nobody can see what is in it to select it, so pasting replaces all of it.
    let pasted = |input: &egui::InputState| {
        let mut events = input.events.iter();
        events.any(|event| matches!(event, egui::Event::Paste(_)))
    };
    if ui.memory(|memory| memory.has_focus(Id::unique(id))) && ui.input(pasted) {
        text.zeroize();
    }
    let max = if id == KEY_BOX {
        MAX_KEY
    } else {
        invite::MAX_TEXT
    };
    let hidden = TextEdit::singleline(text).password(true).char_limit(max);
    let shown = text_box(ui, hidden, label, id, entered);
    // No undo here. The state that egui keeps shares its history with this copy.
    if let Some(mut state) = TextEditState::load(ui.ctx(), shown.id) {
        state.clear_undoer();
    }
    shown
}

fn failed(ui: &mut egui::Ui, why: &str, fix: Option<Wish>, entered: bool) -> Option<Wish> {
    let mut wish = None;
    ui.vertical_centered(|ui| {
        ui.add_space(40.0);
        problem(ui, Some(why));
        ui.add_space(20.0);
        if main_button(ui, "Try again", entered) {
            wish = Some(Wish::Again);
        }
        ui.add_space(12.0);
        let text = match fix {
            Some(Wish::Invite) => "Paste an invite",
            Some(_) => "Change host",
            None => "Back",
        };
        if ui.button(text).clicked() {
            wish = fix.or(Some(Wish::Back));
        } else if escape(ui) {
            wish = Some(Wish::Back);
        }
    });
    wish
}

fn replace(ui: &mut egui::Ui) -> Option<Wish> {
    let text = "The invite replaces the host and the key that are saved on this computer.";
    decide(ui, text, "Replace", Wish::Connect)
}

fn copied(ui: &mut egui::Ui, entered: bool) -> Option<Wish> {
    let mut wish = None;
    ui.vertical_centered(|ui| {
        ui.add_space(50.0);
        name(ui, "Invite copied");
        ui.add_space(16.0);
        ui.label(
            "Send it privately. It works once. Until then, whoever has it can control the host.",
        );
        ui.add_space(24.0);
        if main_button(ui, "Done", entered) || escape(ui) {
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

fn in_use(ui: &mut egui::Ui, name: &str) -> Option<Wish> {
    let text = format!("{name} is connected, or was a few seconds ago.");
    decide(ui, &text, "Take over", Wish::TakeOver)
}

/// Nothing has the keyboard at first, so that no key that is still held decides.
fn decide(ui: &mut egui::Ui, text: &str, yes: &str, then: Wish) -> Option<Wish> {
    let mut wish = None;
    ui.vertical_centered(|ui| {
        ui.add_space(50.0);
        ui.label(text);
        ui.add_space(24.0);
        let size = Vec2::new(200.0, 44.0);
        if ui.add_sized(size, Button::new(yes)).clicked() {
            wish = Some(then);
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

/// With a small button at the right. True if that was clicked.
fn heading_beside(ui: &mut egui::Ui, text: &str, button: &str) -> bool {
    let shown = ui.horizontal(|ui| {
        heading(ui, text);
        let right = Layout::right_to_left(Align::Center);
        ui.with_layout(right, |ui| ui.button(button).clicked())
            .inner
    });
    shown.inner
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

/// Small buttons beside each other in the middle, which are about this wide together.
fn row(ui: &mut egui::Ui, width: f32, buttons: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.add_space((ui.available_width() - width).max(0.0) / 2.0);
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
    begin: Begin,
) -> Result<(), String> {
    let mut menu = Menu::new(folder.map(Path::to_owned));
    menu.newest = newest;
    run_menu(sdl, menu, updates, begin)
}

/// The same with a menu that was made before.
pub fn run_menu(
    sdl: &Sdl,
    mut menu: Menu,
    updates: Option<Arc<dyn Updates>>,
    mut begin: Begin,
) -> Result<(), String> {
    let mut window = Window::open(sdl, TITLE, (SIZE.0 as u32, SIZE.1 as u32))?;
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
            guest: menu.guest.clone(),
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
        menu.go(Screen::Failed { why, fix: None });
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
            // The host of a lost connection or of an invite is newer: this client follows it.
            if let Some(host) = menu.newer.take()
                && let Some(updates) = updates
            {
                let words = menu.words();
                menu.end_guest();
                match update::run(window, &mut ui, updates, &words)? {
                    Next::GoOn(trouble) => {
                        let trouble = trouble.map(|it| it.to_string());
                        menu.go(Screen::Failed {
                            why: too_old(host, trouble.as_deref()),
                            fix: None,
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
                // Nor may an invite be lost. If the host is newer, there is time for that later.
                menu.not_looked = menu.has_invite();
                let next = match mem::replace(&mut look, true) && !menu.not_looked {
                    true => {
                        menu.end_guest();
                        update::run(window, &mut ui, updates, &menu.words())?
                    }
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
            if let Some(invite) = menu.made_invite() {
                menu.copied(window.copy_secret(&invite));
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
