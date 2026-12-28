//! What the shortcut starts, installed as `WR-Connect.exe`. It stays the same when the client's
//! version changes, so shortcuts and taskbar pins keep working. It also removes the client.

#![windows_subsystem = "windows"]

use std::process::ExitCode;
use wr_connect_setup::install::{Places, remove_starter_after_exit};
use wr_connect_setup::starter::start;
use wr_connect_setup::uninstall::{WORD, uninstall};
use wr_connect_setup::windows_parts::{
    ask, only_system_libraries, show_done, show_error, system32,
};
use wr_connect_update::Outcome;
use wr_connect_update::client::START_WITHIN;

fn main() -> ExitCode {
    let words: Vec<_> = std::env::args_os().skip(1).collect();
    let run = || {
        only_system_libraries()?;
        let places = Places::real()?;
        if words.first().is_some_and(|word| word == WORD) {
            remove(&places)
        } else {
            start(&places.layout, &words, START_WITHIN, show_done)
        }
    };
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            show_error(&why);
            ExitCode::FAILURE
        }
    }
}

fn remove(places: &Places) -> Outcome<()> {
    let question = "WR-Connect will be removed from this computer.\n\n\
                    Also delete your settings, the saved host key, files copied from the host and \
                    what an invite gave you?";
    let Some(with_data) = ask(question) else {
        return Ok(());
    };
    uninstall(places, with_data)?;
    show_done("WR-Connect was removed.");
    remove_starter_after_exit(&places.layout, &system32()?)
}
