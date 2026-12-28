//! The menu and the commands, on Windows.

mod machine;
mod processes;
mod proof;
mod roles;
mod service;
mod system;

use std::io::{BufRead, IsTerminal, Write};
use std::process::ExitCode;
use std::time::SystemTime;
use windows::Win32::UI::Shell::FOLDERID_ProgramFiles;
use wr_connect_host::args::{self, After, Command, Request};
use wr_connect_host::roles::start;
use wr_connect_host::tailscale::{self, Found};
use wr_connect_host::{firewall, key, security, smart_app_control};
use wr_connect_update::layout::SERVICE_NAME;
use wr_connect_update::{Outcome, PRODUCT};

const FAILED: u8 = 1;
const BAD_WORDS: u8 = 2;
const NOT_ADMINISTRATOR: u8 = 3;

pub fn main() -> ExitCode {
    let words: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|word| word.to_string_lossy().into_owned())
        .collect();
    let bad_words = |why| {
        eprintln!("{why}\n\n{}", args::HELP);
        ExitCode::from(BAD_WORDS)
    };
    // Only this program itself starts the first three.
    match words.split_first() {
        Some((word, _)) if word == start::NETWORK => return ExitCode::from(roles::network()),
        Some((word, rest)) if word == start::AGENT => roles::agent(rest),
        Some((word, rest)) if word == start::HELPER => roles::helper(rest),
        Some((word, rest)) if word == args::CONSOLE => {
            return match args::Console::parse(rest) {
                Ok(wanted) => ExitCode::from(report(roles::console(wanted))),
                Err(why) => bad_words(why),
            };
        }
        _ => {}
    }
    let request = match args::parse(&words) {
        Ok(request) => request,
        Err(why) => return bad_words(why),
    };
    ExitCode::from(match request.command {
        Command::Run => roles::main(),
        Command::Menu => menu(),
        _ => command(request),
    })
}

/// Runs one command given on the command line.
fn command(request: Request) -> u8 {
    let Request {
        command,
        silent,
        after,
    } = request;
    if command.needs_administrator() && !system::is_elevated() {
        if silent {
            eprintln!("This needs administrator rights. Run it from an administrator terminal.");
            return NOT_ADMINISTRATOR;
        }
        println!("This needs administrator rights. Windows will ask, then a new window opens.");
        let words = format!("{} --pause", command.word());
        return match system::run_as_administrator(&words, true) {
            Ok(code) => code.unwrap_or(FAILED),
            Err(why) => {
                eprintln!("{why}");
                NOT_ADMINISTRATOR
            }
        };
    }
    let code = report(perform(command, silent));
    match after {
        After::Exit => code,
        After::Pause => {
            ask("\nPress Enter to close this window.");
            code
        }
        After::Menu => menu(),
    }
}

fn report(result: Outcome<()>) -> u8 {
    match result {
        Ok(()) => 0,
        Err(why) => {
            eprintln!("\n{why}");
            FAILED
        }
    }
}

fn perform(command: Command, silent: bool) -> Outcome<()> {
    match command {
        Command::Install => install(silent),
        Command::Uninstall => uninstall(silent),
        Command::Status => {
            let status = machine::status();
            println!();
            check_tailscale(false);
            status
        }
        Command::ShowKey => show_key(),
        Command::Proof => proof::run(),
        Command::ProofReport => proof::report(),
        Command::ProofRemove => proof::remove(),
        Command::Help | Command::Menu | Command::Run => {
            println!("{}", args::HELP);
            Ok(())
        }
    }
}

/// Prints a question and reads the answer. `None` means there is nobody to answer.
fn ask(question: &str) -> Option<String> {
    println!("{question}");
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    match std::io::stdin().lock().read_line(&mut answer) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(answer.trim().to_ascii_lowercase()),
    }
}

fn agreed(question: &str) -> bool {
    ask(&format!("{question} Type y for yes, then Enter."))
        .is_some_and(|answer| answer == "y" || answer == "yes")
}

fn install(silent: bool) -> Outcome<()> {
    // Checked before anything changes.
    let mut machine = machine::Windows::for_install()?;
    if let Some(warning) = smart_app_control::warning(system::smart_app_control()) {
        println!("{warning}\n");
        if !silent && !agreed("Install anyway?") {
            return Err("Not installed. Nothing was changed.".into());
        }
    }
    println!("Installing. This takes up to two minutes.");
    let version = wr_connect_update::VERSION;
    let installed = wr_connect_host::install::install(&mut machine, version)?;
    let result = match installed.not_running {
        None => {
            println!("{PRODUCT} {version} is installed, and its service is running.");
            println!("It starts by itself with Windows.");
            Ok(())
        }
        Some(why) => Err(format!(
            "{PRODUCT} {version} was installed, but its service is NOT running: {why}\n\
             Windows will keep trying. Run \"Status\" in a minute, or \"Install or repair\" \
             again."
        )),
    };
    // Last, and only told: nothing about Tailscale changes how the install ended.
    println!();
    check_tailscale(!silent && std::io::stdin().is_terminal());
    result
}

/// Says whether Tailscale is set up to keep this PC reachable. Only with `may_offer` does it ask
/// to turn on "Run unattended", which is all that it ever changes.
fn check_tailscale(may_offer: bool) {
    let found = match system::known_folder(&FOLDERID_ProgramFiles) {
        Ok(folder) => tailscale::find(&folder),
        Err(_) => Found::Unknown,
    };
    let mut agree = |question: &str| agreed(question);
    tailscale::check(
        &found,
        &mut |line| println!("{line}"),
        may_offer.then_some(&mut agree as &mut dyn FnMut(&str) -> bool),
        SystemTime::now(),
        tailscale::PATIENCE,
    );
}

fn uninstall(silent: bool) -> Outcome<()> {
    let mut machine = machine::Windows::for_uninstall()?;
    if !silent && !agreed("Remove WR-Connect, its settings and its logs from this PC?") {
        return Err("Nothing was removed.".into());
    }
    println!("Removing. This takes up to two minutes.");
    let removed = wr_connect_host::install::uninstall(&mut machine);
    // Last, because a host that still ran could add it again. Also if a folder could not be
    // deleted, but not while the service is still there and needs it.
    let rule = match service::exists(SERVICE_NAME) {
        Ok(false) => firewall::remove(),
        _ => Ok(()),
    };
    match (removed, rule) {
        (Ok(()), rule) => {
            println!("Removed: the service, the program folder and the data folder.");
            machine::print_what_remains();
            rule
        }
        (Err(why), Err(also)) => Err(format!("{why}\n{also}")),
        (removed, Ok(())) => removed,
    }
}

/// The only place that prints the key. It is never logged.
fn show_key() -> Outcome<()> {
    let layout = machine::layout()?;
    let folder = key::data_folder(&layout)?;
    security::give_new_files_to_administrators()?;
    let found = key::load_or_create(&folder, &layout.program_folder, key::PERMISSIONS)?;
    if found.is_new {
        println!("This PC had no host key yet, so a new one was made.");
    }
    println!("The host key of this PC:\n\n  {}\n", found.key.to_text());
    println!("Enter it in {PRODUCT} on each computer that may control this PC.");
    println!("Keep it secret: anyone who has it and can reach this PC controls all of it.");
    Ok(())
}

fn menu() -> u8 {
    const CHOICES: [(&str, Command); 7] = [
        ("Install or repair", Command::Install),
        ("Status", Command::Status),
        ("Run the screen proof", Command::Proof),
        ("Show proof report and the steps left", Command::ProofReport),
        ("Remove the proof", Command::ProofRemove),
        ("Uninstall", Command::Uninstall),
        ("Show the host key", Command::ShowKey),
    ];
    loop {
        println!("\n{}\n", wr_connect_update::title("host"));
        for (number, (name, _)) in CHOICES.iter().enumerate() {
            println!("  {}. {name}", number + 1);
        }
        println!("  {}. Exit\n", CHOICES.len() + 1);
        let Some(answer) = ask("Type a number, then Enter.") else {
            return 0;
        };
        let number: usize = answer.parse().unwrap_or(0);
        if number == CHOICES.len() + 1 || answer == "exit" {
            return 0;
        }
        let Some(&(_, command)) = number.checked_sub(1).and_then(|i| CHOICES.get(i)) else {
            println!("That is not one of the choices.");
            continue;
        };
        println!();
        if command.needs_administrator() && !system::is_elevated() {
            println!("This needs administrator rights. Windows will ask.");
            let words = format!("{} --then-menu", command.word());
            match system::run_as_administrator(&words, false) {
                // The new window carries on, with its own menu.
                Ok(_) => return 0,
                Err(why) => println!("{why}"),
            }
        } else {
            report(perform(command, false));
        }
    }
}
