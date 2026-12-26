//! What the words on the command line ask for.

use std::path::PathBuf;
use wr_connect_update::contract::HOST_RUN_ARGUMENT;

/// One thing the owner, a script or the keeper can ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    /// No words, as when double-clicked.
    Menu,
    /// Started by the keeper.
    Run,
    Install,
    Status,
    ShowKey,
    Proof,
    ProofReport,
    ProofRemove,
    Uninstall,
    Help,
}

/// What happens to the window once the command is done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum After {
    /// Exit at once.
    Exit,
    /// Wait for Enter first, because the window was opened just for this command.
    Pause,
    /// Carry on with the menu.
    Menu,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request {
    pub command: Command,
    /// Ask nothing and never wait. Only for install and uninstall.
    pub silent: bool,
    pub after: After,
}

impl Command {
    /// The word that asks for this command.
    pub fn word(self) -> &'static str {
        match self {
            Self::Menu => "menu",
            Self::Run => HOST_RUN_ARGUMENT,
            Self::Install => "install",
            Self::Status => "status",
            Self::ShowKey => "show-key",
            Self::Proof => "proof",
            Self::ProofReport => "proof-report",
            Self::ProofRemove => "proof-remove",
            Self::Uninstall => "uninstall",
            Self::Help => "help",
        }
    }

    pub fn needs_administrator(self) -> bool {
        !matches!(self, Self::Menu | Self::Run | Self::Status | Self::Help)
    }
}

pub const HELP: &str = "\
Run with no words for the menu, or with one of these:
  install [--silent]    install or repair
  status                what is installed and running
  show-key              show the host key, and make one if there is none
  proof                 run the screen proof
  proof-report          show the screen proof's report
  proof-remove          remove the screen proof
  uninstall [--silent]  remove WR-Connect
  console <folder> [--input]
                        for developers: be a host for this PC only, without installing. The key
                        and settings are in that folder. Input does nothing without --input.
Exit codes: 0 done, 1 failed, 2 unknown words, 3 needs administrator rights.";

/// The word for trying the host in a terminal.
pub const CONSOLE: &str = "console";

/// What comes after [`CONSOLE`].
#[derive(Debug, PartialEq, Eq)]
pub struct Console {
    pub folder: PathBuf,
    /// Let the client press keys and move the mouse. With the client on the same PC, everything
    /// would come back to it.
    pub input: bool,
}

impl Console {
    pub fn parse(words: &[String]) -> Result<Self, String> {
        let (folder, input) = match words {
            [folder] => (folder, false),
            [folder, word] if word == "--input" => (folder, true),
            _ => return Err("Give a folder, and nothing else but \"--input\".".into()),
        };
        if folder.starts_with('-') {
            return Err(format!("\"{folder}\" is not a folder."));
        }
        Ok(Self {
            folder: folder.into(),
            input,
        })
    }
}

pub fn parse(words: &[String]) -> Result<Request, String> {
    let request = |command| Request {
        command,
        silent: false,
        after: After::Exit,
    };
    let Some((first, rest)) = words.split_first() else {
        return Ok(request(Command::Menu));
    };
    // The keeper's word is exact, and anything after it is for later versions.
    if first == HOST_RUN_ARGUMENT {
        return Ok(request(Command::Run));
    }
    let command = [
        Command::Menu,
        Command::Install,
        Command::Status,
        Command::ShowKey,
        Command::Proof,
        Command::ProofReport,
        Command::ProofRemove,
        Command::Uninstall,
        Command::Help,
    ]
    .into_iter()
    .find(|command| command.word().eq_ignore_ascii_case(first))
    .or_else(|| matches!(first.as_str(), "--help" | "-h" | "/?").then_some(Command::Help))
    .ok_or_else(|| format!("\"{first}\" is not a command."))?;

    let mut request = request(command);
    for word in rest {
        match word.as_str() {
            "--silent" if matches!(command, Command::Install | Command::Uninstall) => {
                request.silent = true;
            }
            "--pause" => request.after = After::Pause,
            "--then-menu" => request.after = After::Menu,
            _ => return Err(format!("\"{first}\" does not take \"{word}\".")),
        }
    }
    if request.silent && request.after != After::Exit {
        return Err("\"--silent\" never waits and never opens the menu.".into());
    }
    Ok(request)
}
