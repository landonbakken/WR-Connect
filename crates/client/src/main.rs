//! The client program. Without words it opens the window to connect from.

#![cfg_attr(windows, windows_subsystem = "windows")]

use std::ffi::OsString;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use sdl3::Sdl;
use sdl3::messagebox::{MessageBoxFlag, show_simple_message_box};
use wr_connect_client::args::{self, Begin, Command, HELP, Wanted};
use wr_connect_client::attempt::{Attempt, Trouble, too_old};
use wr_connect_client::connect::{default_key_file, explain, read_key, user_folder};
use wr_connect_client::menu::{self, TITLE};
use wr_connect_client::session::{self, End, Options, SESSION_SIZE};
use wr_connect_client::settings::{SETTINGS_FILE, Settings};
use wr_connect_client::stats::Report;
use wr_connect_client::ui::Ui;
use wr_connect_client::update::{self, NEVER_UPDATES, NEWEST, Next, Updates};
use wr_connect_client::window::Window;
use wr_connect_net::NotConnected;
use wr_connect_protocol::handshake::Request;
use wr_connect_update::client::UPDATED_WORD;

const STATS_EVERY: Duration = Duration::from_secs(5);

fn main() -> ExitCode {
    #[cfg(windows)]
    let heard = wr_connect_client::console::attach();
    #[cfg(not(windows))]
    let heard = true;
    let words: Vec<OsString> = std::env::args_os().skip(1).collect();
    let updates = update::installed();
    let wanted = match args::parse(words.clone()) {
        Ok(Command::Connect(wanted)) => wanted,
        Ok(Command::Help) => {
            println!("{}\n\n{HELP}", wr_connect_update::title("client"));
            return ExitCode::SUCCESS;
        }
        Ok(Command::Window(begin)) => {
            return match open_menu(updates.clone(), begin) {
                Ok(()) => ExitCode::SUCCESS,
                Err(why) => cannot_show(heard, updates.as_ref(), &why),
            };
        }
        Err(why) => {
            // That is not this version's fault.
            update::report(updates.as_ref());
            say(heard, &format!("{why}\n\n{HELP}"));
            finish(updates.as_ref());
            return ExitCode::from(2);
        }
    };
    let mut notice = None;
    let mut not_updated = updates.is_none().then(|| NEVER_UPDATES.to_owned());
    if let Some(updates) = &updates {
        match update_first(updates, &wanted, &words) {
            Ok(Next::GoOn(trouble)) => {
                not_updated = trouble.as_ref().map(ToString::to_string);
                notice = trouble.map(|trouble| trouble.what);
            }
            Ok(Next::End) => return ExitCode::SUCCESS,
            Err(why) => return cannot_show(heard, Some(updates), &why),
        }
    }
    update::report(updates.as_ref());
    let (text, code) = match run(wanted, notice, not_updated.as_deref()) {
        Ok(end) => (
            end.in_words(),
            match end {
                End::Closed => 0,
                End::Lost(_) => 3,
                End::TakenOver => 4,
                End::Undecodable(_) => 5,
            },
        ),
        Err(why) => (Some(why), 1),
    };
    if let Some(text) = text {
        say(heard, &text);
    }
    finish(updates.as_ref());
    ExitCode::from(code)
}

/// Before ending with an exit code of its own, which the starter takes for a failure while this
/// version is on trial.
fn finish(updates: Option<&Arc<dyn Updates>>) {
    if let Some(updates) = updates
        && updates.on_trial()
    {
        updates.prove();
    }
}

/// Prints it, or shows it if nobody would see that.
fn say(heard: bool, text: &str) {
    if heard {
        eprintln!("{text}");
    } else {
        // An error means that it cannot be shown either.
        let _ = show_simple_message_box(MessageBoxFlag::ERROR, TITLE, text, None);
    }
}

/// The starter starts a new version some times, and then goes back. A message each time would only
/// hold that up.
fn cannot_show(heard: bool, updates: Option<&Arc<dyn Updates>>, why: &str) -> ExitCode {
    if !updates.is_some_and(|updates| updates.on_trial()) {
        say(heard, why);
    }
    ExitCode::from(1)
}

fn open_menu(updates: Option<Arc<dyn Updates>>, begin: Begin) -> Result<(), String> {
    let folder = user_folder();
    menu::run(&start_sdl()?, folder.as_deref(), updates, NEWEST, begin)
}

/// Updates an installed client in a window of its own, before connecting from the command line. A
/// new version on trial shows that window too, because it has to show that it can.
fn update_first(
    updates: &Arc<dyn Updates>,
    wanted: &Wanted,
    words: &[OsString],
) -> Result<Next, String> {
    if wanted.updated && !updates.on_trial() {
        return Ok(Next::GoOn(None));
    }
    let sdl = start_sdl()?;
    let mut window = Window::open(&sdl, TITLE, (menu::SIZE.0 as u32, menu::SIZE.1 as u32))?;
    let mut ui = Ui::new(&window);
    if wanted.updated {
        ui.draw(&mut window, |ui| menu::updating(ui, None))?;
        return Ok(Next::GoOn(None));
    }
    let words: Vec<_> = [UPDATED_WORD.into()]
        .into_iter()
        .chain(words.iter().cloned())
        .collect();
    update::run(&mut window, &mut ui, updates, &words)
}

fn start_sdl() -> Result<Sdl, String> {
    sdl3::init().map_err(|e| format!("Could not start the display: {e}"))
}

/// `not_updated` is why this client is not the newest one, if that is known.
fn run(
    wanted: Wanted,
    notice: Option<&'static str>,
    not_updated: Option<&str>,
) -> Result<End, String> {
    let key = read_key(&match wanted.key_file {
        Some(file) => file,
        None => default_key_file()?,
    })?;
    eprintln!("Connecting...");
    let first = match wanted.take_over {
        true => Request::TakeOver,
        false => Request::Check,
    };
    let host = (wanted.host, wanted.port);
    let (attempt, _) = Attempt::start(host, key.into(), first, NEWEST, None, || true);
    let connected = match menu::wait_for(start_sdl, &attempt)? {
        Ok(connected) => connected,
        Err(Trouble::Cancelled) => return Ok(End::Closed),
        Err(Trouble::HostUpdate { why, .. }) => return Err(why),
        Err(Trouble::NotConnected(NotConnected::OtherVersion { host, .. })) => {
            return Err(too_old(host, not_updated));
        }
        Err(Trouble::NotConnected(why)) => return Err(explain(&why)),
    };
    eprintln!("Connected. Close the window to disconnect.");

    let sdl = start_sdl()?;
    let mut print = |report: Report| eprintln!("{report}");
    let file = user_folder().map(|folder| folder.join(SETTINGS_FILE));
    let settings = file.as_deref().map(Settings::load).unwrap_or_default();
    let mut remember = |on| {
        if let Some(file) = &file
            && let Err(why) = Settings::save_immersive(file, on)
        {
            eprintln!("{why}");
        }
    };
    let options = Options {
        view_only: wanted.view_only,
        settings,
        immersive_changed: &mut remember,
        stats: wanted.stats.then_some((STATS_EVERY, &mut print)),
        hardware_decoding: wanted.hardware_decoding,
        overlay: wanted.overlay,
        notice,
    };
    let mut window = Window::open(&sdl, TITLE, SESSION_SIZE)?;
    session::run(&sdl, &mut window, connected, options)
}
