use std::process::ExitCode;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use wr_connect_proof::cli::{self, Command};
use wr_connect_proof::win::{agent, commands, service};

fn main() -> ExitCode {
    // Real pixels everywhere, so mouse positions match the captured image.
    // SAFETY: called before anything else. Failure means it is already set.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let command = match cli::parse(&args) {
        Ok(command) => command,
        Err(why) => {
            eprintln!("{why}\n\n{}", cli::help());
            return ExitCode::from(2);
        }
    };
    let result = match command {
        Command::Help => {
            println!("{}", cli::help());
            Ok(())
        }
        Command::Install => commands::install(),
        Command::Status => commands::status(),
        Command::Report => commands::report(),
        Command::Uninstall => commands::uninstall(),
        Command::SelfTest { folder } => commands::self_test(&folder),
        Command::Service => service::run(),
        Command::Agent {
            parent,
            fresh_boot,
            previous,
        } => agent::run(parent, fresh_boot, previous),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("{why}");
            ExitCode::FAILURE
        }
    }
}
