//! Command line parsing.

use std::path::PathBuf;

/// How the previous agent process ended, told to the next one by the service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Previous {
    /// Stopped on purpose, or never ran.
    Stopped,
    Crashed,
    Hung,
}

impl Previous {
    pub fn as_arg(self) -> &'static str {
        match self {
            Previous::Stopped => "stopped",
            Previous::Crashed => "crashed",
            Previous::Hung => "hung",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Help,
    Install,
    Status,
    Report,
    Uninstall,
    /// Tests capture and encoding on the normal desktop. No input, no service.
    SelfTest {
        folder: PathBuf,
    },
    /// Started by Windows only.
    Service,
    /// Started by the service only.
    Agent {
        parent: u32,
        fresh_boot: bool,
        previous: Previous,
    },
}

pub fn parse(args: &[String]) -> Result<Command, String> {
    let Some(first) = args.first() else {
        return Ok(Command::Help);
    };
    let rest = &args[1..];
    let alone = |command: Command| {
        if rest.is_empty() {
            Ok(command)
        } else {
            Err(format!("\"{first}\" does not take any extra words."))
        }
    };
    match first.to_ascii_lowercase().as_str() {
        "help" | "--help" | "-h" | "/?" => Ok(Command::Help),
        "install" => alone(Command::Install),
        "status" => alone(Command::Status),
        "report" => alone(Command::Report),
        "uninstall" => alone(Command::Uninstall),
        "service" => alone(Command::Service),
        "selftest" => match rest {
            [folder] if !folder.is_empty() => Ok(Command::SelfTest {
                folder: PathBuf::from(folder),
            }),
            _ => Err("\"selftest\" needs one folder to write its files to.".into()),
        },
        "agent" => parse_agent(rest),
        _ => Err(format!("\"{first}\" is not a command.")),
    }
}

fn parse_agent(rest: &[String]) -> Result<Command, String> {
    let bad = || "\"agent\" is started by the service, not by hand.".to_string();
    let [parent, fresh, previous] = rest else {
        return Err(bad());
    };
    Ok(Command::Agent {
        parent: parent.parse().map_err(|_| bad())?,
        fresh_boot: match fresh.as_str() {
            "fresh" => true,
            "used" => false,
            _ => return Err(bad()),
        },
        previous: match previous.as_str() {
            "stopped" => Previous::Stopped,
            "crashed" => Previous::Crashed,
            "hung" => Previous::Hung,
            _ => return Err(bad()),
        },
    })
}

pub fn agent_args(parent: u32, fresh_boot: bool, previous: Previous) -> String {
    let fresh = if fresh_boot { "fresh" } else { "used" };
    format!("agent {parent} {fresh} {}", previous.as_arg())
}

pub fn help() -> String {
    format!(
        "{} - tests capture, encoding and input on the UAC, lock and login screens\n\n\
         Run these from a terminal opened with \"Run as administrator\":\n\
         \x20 install            copy the test program to Program Files and start it\n\
         \x20 status             show whether it is running and which screens are done\n\
         \x20 report             show the results\n\
         \x20 uninstall          remove everything except the results\n\n\
         This one needs no administrator rights:\n\
         \x20 selftest <folder>  test capture and encoding on the normal desktop only\n",
        crate::proof_name()
    )
}
