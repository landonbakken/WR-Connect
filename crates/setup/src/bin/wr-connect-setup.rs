//! What a new person downloads. A double-click installs the client for this user, or updates it, and
//! starts it. There are no questions.

#![windows_subsystem = "windows"]

use std::process::ExitCode;
use wr_connect_setup::install::{Places, install, start};
use wr_connect_setup::package::{File, unpack};
use wr_connect_setup::windows_parts::{only_system_libraries, show_error};
use wr_connect_update::{Outcome, RELEASE_BUILD, VERSION, title};

// Defines PACKAGE, an `Option<&[u8]>`.
include!(concat!(env!("OUT_DIR"), "/embedded.rs"));
const _: () = assert!(
    PACKAGE.is_some() || !RELEASE_BUILD,
    "a released setup program must contain the client"
);

fn main() -> ExitCode {
    let words: Vec<_> = std::env::args_os().skip(1).collect();
    let result = only_system_libraries().and_then(|()| files());
    // For the release command: changes nothing, and shows no window.
    if !words.is_empty() {
        return match result {
            Ok(_) if words == ["--check"] => {
                println!("{}", title("setup"));
                ExitCode::SUCCESS
            }
            Ok(_) => ExitCode::from(2),
            Err(why) => {
                eprintln!("{why}");
                ExitCode::FAILURE
            }
        };
    }
    let installed = result.and_then(|files| {
        let places = Places::real()?;
        install(&places, VERSION, &files)?;
        start(&places.layout, std::iter::empty())
    });
    match installed {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            show_error(&why);
            ExitCode::FAILURE
        }
    }
}

fn files() -> Outcome<Vec<File>> {
    unpack(PACKAGE.ok_or("This is a development build without the client.")?)
}
