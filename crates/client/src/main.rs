//! The client program. Without words it opens the window to connect from.

#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;
use std::time::Duration;

use sdl3::Sdl;
use sdl3::messagebox::{MessageBoxFlag, show_simple_message_box};
use wr_connect_client::args::{self, Command, HELP, Wanted};
use wr_connect_client::connect::{connect, default_key_file, explain, find, read_key, user_folder};
use wr_connect_client::menu::{self, TITLE};
use wr_connect_client::session::{self, End, Options, SESSION_SIZE};
use wr_connect_client::settings::{SETTINGS_FILE, Settings};
use wr_connect_client::stats::Report;
use wr_connect_client::window::Window;

const STATS_EVERY: Duration = Duration::from_secs(5);

fn main() -> ExitCode {
    #[cfg(windows)]
    wr_connect_client::console::attach();
    let wanted = match args::parse(std::env::args_os().skip(1)) {
        Ok(Command::Connect(wanted)) => wanted,
        Ok(Command::Help) => {
            println!("{}\n\n{HELP}", wr_connect_update::title("client"));
            return ExitCode::SUCCESS;
        }
        Ok(Command::Window) => {
            return match open_menu() {
                Ok(()) => ExitCode::SUCCESS,
                Err(why) => {
                    eprintln!("{why}");
                    // Nobody may see what is printed. An error means that this cannot be shown either.
                    let _ = show_simple_message_box(MessageBoxFlag::ERROR, TITLE, &why, None);
                    ExitCode::from(1)
                }
            };
        }
        Err(why) => {
            eprintln!("{why}\n\n{HELP}");
            return ExitCode::from(2);
        }
    };
    let (text, code) = match run(wanted) {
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
        eprintln!("{text}");
    }
    ExitCode::from(code)
}

fn open_menu() -> Result<(), String> {
    menu::run(&start_sdl()?, user_folder().as_deref())
}

fn start_sdl() -> Result<Sdl, String> {
    sdl3::init().map_err(|e| format!("Could not start the display: {e}"))
}

fn run(wanted: Wanted) -> Result<End, String> {
    let key = read_key(&match wanted.key_file {
        Some(file) => file,
        None => default_key_file()?,
    })?;
    eprintln!("Connecting...");
    let addresses = find(&wanted.host, wanted.port);
    let connected = connect(&addresses, &key, wanted.take_over).map_err(|why| explain(&why))?;
    eprintln!("Connected. Close the window to disconnect.");

    let sdl = start_sdl()?;
    let mut print = |report: Report| eprintln!("{report}");
    let file = user_folder().map(|folder| folder.join(SETTINGS_FILE));
    let mut settings = file.as_deref().map(Settings::load).unwrap_or_default();
    let used = settings.clone();
    let mut remember = |on| {
        if let Some(file) = &file {
            settings.immersive = on;
            if let Err(why) = settings.save(file) {
                eprintln!("{why}");
            }
        }
    };
    let options = Options {
        view_only: wanted.view_only,
        settings: used,
        immersive_changed: &mut remember,
        stats: wanted.stats.then_some((STATS_EVERY, &mut print)),
        hardware_decoding: wanted.hardware_decoding,
        overlay: wanted.overlay,
        notice: None,
    };
    let mut window = Window::open(&sdl, TITLE, SESSION_SIZE)?;
    session::run(&sdl, &mut window, connected, options)
}
