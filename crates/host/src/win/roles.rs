//! What the words for the running host start: `run`, `network`, `agent`,
//! `user-helper` and `console`.

use super::{FAILED, machine, system};
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::windows::io::AsHandle;
use std::path::Path;
use wr_connect_host::args::Console;
use wr_connect_host::roles::log::{self, Log};
use wr_connect_host::roles::running::{Programs, wait_for};
use wr_connect_host::roles::start::NO_INPUT;
use wr_connect_host::roles::watch::Home;
use wr_connect_host::roles::{agent, helper, network, no_input};
use wr_connect_host::run::{self, LOG_WITHIN, Setup};
use wr_connect_host::{config, key};
use wr_connect_update::{Outcome, title};

/// Main, started by the keeper. Only contract messages may reach standard output from here on.
pub fn main() -> u8 {
    system::keep_pipes_to_ourselves();
    let write: fn(&str) = |line| {
        // Asked for each line, because the keeper may move a folder that it does not trust.
        if let Ok(layout) = machine::layout() {
            log::add_line(&log::logs_folder(&layout), &log::local_time(), line);
        }
    };
    // Any other account is a person or a test, and then nothing on this PC may change.
    let real = system::is_system();
    run::end_on_panic(if real { write } else { |_| {} }, || {
        system::leave_at_once(FAILED)
    });
    let started = if real {
        Log::new(write)
    } else {
        Log::new(|_| {})
    };
    let Ok((log, writing)) = started else {
        return FAILED;
    };
    log.write(format!("{} started.", title("host")));
    let mut setup = None;
    if real {
        match programs() {
            Ok(programs) => {
                let home = Home::Installed(machine::layout);
                setup = Some(Setup { programs, home });
            }
            Err(why) => log.write(why),
        }
    }
    let result = run::run(setup, io::stdin(), io::stdout(), &log);
    log.write(match &result {
        Ok(()) => "The host stopped.".into(),
        Err(why) => format!("The host stopped, because the service is gone: {why}"),
    });
    drop(log);
    wait_for(vec![writing], LOG_WITHIN);
    result.map_or(FAILED, |()| 0)
}

fn programs() -> Outcome<Programs> {
    let exe = std::env::current_exe().map_err(|e| format!("Could not find this program: {e}"))?;
    Ok(Programs {
        network: exe.clone(),
        agent: exe.clone(),
        helper: exe,
    })
}

/// The network role. It must not load `user32.dll`, see `build.rs`.
pub fn network() -> u8 {
    // Without the buffer that `Stdout` has for text.
    let Ok(output) = io::stdout().as_handle().try_clone_to_owned() else {
        return FAILED;
    };
    match network::run(io::stdin(), File::from(output)) {
        Ok(()) => 0,
        Err(why) => {
            // The host gives it no place for this, so it is only for somebody in a terminal.
            let _ = writeln!(io::stderr(), "{why}");
            FAILED
        }
    }
}

/// The session agent.
pub fn agent(words: &[String]) -> ! {
    let result = match words.split_last() {
        Some((last, words)) if last == NO_INPUT => no_input::run(words),
        _ => agent::run(words),
    };
    leave(result)
}

/// The user helper.
pub fn helper(words: &[String]) -> ! {
    leave(helper::run(words))
}

fn leave(result: Outcome<()>) -> ! {
    if let Err(why) = &result {
        let _ = writeln!(io::stderr(), "{why}");
    }
    system::leave_at_once(if result.is_ok() { 0 } else { FAILED })
}

/// Main and all roles in a terminal, for clients on this PC, until Ctrl+C.
pub fn console(wanted: Console) -> Outcome<()> {
    let Console { folder, input } = wanted;
    fs::create_dir_all(&folder)
        .map_err(|e| format!("Could not create {}: {e}", folder.display()))?;
    let programs = programs()?;
    let stop = system::until_ctrl_c()?;
    explain_console(&folder, input);
    let write = |line: &str| {
        let _ = writeln!(io::stdout(), "{} {line}", log::local_time());
    };
    let (log, writing) = Log::new(write).map_err(|e| format!("Could not start a thread: {e}."))?;
    let setup = Setup {
        programs,
        home: Home::Console { folder, input },
    };
    let result = run::run(Some(setup), stop, io::sink(), &log);
    drop(log);
    wait_for(vec![writing], LOG_WITHIN);
    result.map_err(|e| format!("The host ended: {e}"))
}

fn explain_console(folder: &Path, input: bool) {
    let (config, _) = config::load(folder);
    println!(
        "{}\nIt listens on 127.0.0.1, port {}.\nThe host key is in {}.",
        title("host"),
        config.port,
        folder.join(key::KEY_FILE).display()
    );
    println!(
        "{}\nPress Ctrl+C to stop.\n",
        if input {
            "The client's keyboard and mouse control this PC."
        } else {
            "The client's keyboard and mouse do nothing. Add --input to let them."
        }
    );
}
