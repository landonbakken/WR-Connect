//! The client program. It is started from a command line until it has a window of its own to
//! connect from.

use std::process::ExitCode;
use std::time::Duration;

use wr_connect_client::args::{self, Command, HELP, Wanted};
use wr_connect_client::connect::{connect, default_key_file, explain, find, read_key, user_folder};
use wr_connect_client::session::{self, End, Options};
use wr_connect_client::settings::{SETTINGS_FILE, Settings};
use wr_connect_client::stats::Report;

const STATS_EVERY: Duration = Duration::from_secs(5);

fn main() -> ExitCode {
    let wanted = match args::parse(std::env::args_os().skip(1)) {
        Ok(Command::Connect(wanted)) => wanted,
        Ok(Command::Help) => {
            println!("{}\n\n{HELP}", wr_connect_update::title("client"));
            return ExitCode::SUCCESS;
        }
        Ok(Command::Window) => {
            eprintln!("Which host? Give its IP address or name.\n\n{HELP}");
            return ExitCode::from(2);
        }
        Err(why) => {
            eprintln!("{why}\n\n{HELP}");
            return ExitCode::from(2);
        }
    };
    let (text, code) = match run(wanted) {
        Ok(End::Closed) => return ExitCode::SUCCESS,
        Ok(End::Lost(why)) => (format!("The connection to the host ended. {why}"), 3),
        Ok(End::TakenOver) => (
            "Another computer took over the host, so this one was disconnected.".into(),
            4,
        ),
        Ok(End::Undecodable(why)) => (
            format!(
                "The host's screen cannot be shown, because its video cannot be decoded. {why}"
            ),
            5,
        ),
        Err(why) => (why, 1),
    };
    eprintln!("{text}");
    ExitCode::from(code)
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

    let sdl = sdl3::init().map_err(|e| format!("Could not start the display: {e}"))?;
    let mut print = |report: Report| eprintln!("{report}");
    let file = user_folder().map(|folder| folder.join(SETTINGS_FILE));
    let mut settings = file.as_deref().map(Settings::load).unwrap_or_default();
    let immersive = settings.immersive;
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
        immersive,
        immersive_changed: &mut remember,
        stats: wanted.stats.then_some((STATS_EVERY, &mut print)),
        hardware_decoding: wanted.hardware_decoding,
        overlay: wanted.overlay,
    };
    session::run(&sdl, connected, options)
}
