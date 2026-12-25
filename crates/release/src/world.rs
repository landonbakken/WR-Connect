//! The layer between the release command and the rest of the computer.

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;
use wr_connect_update::Outcome;

/// One program to run. No shell is involved.
#[derive(Debug, Clone)]
pub struct Cmd {
    pub program: String,
    pub args: Vec<String>,
    /// The folder to start in, or this program's own.
    pub dir: Option<PathBuf>,
    /// Environment variables to set, or with `None` to remove.
    pub env: Vec<(String, Option<String>)>,
    /// Show the program's output as it runs, for long builds. Otherwise it is captured.
    pub show: bool,
}

impl Cmd {
    pub fn new(program: impl Into<String>, args: &[&str]) -> Self {
        Self {
            program: program.into(),
            args: args.iter().map(|arg| arg.to_string()).collect(),
            dir: None,
            env: Vec::new(),
            show: false,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Output {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

pub trait World {
    /// `Err` only if the program could not be started at all.
    fn run(&mut self, cmd: &Cmd) -> Outcome<Output>;
    fn say(&mut self, text: &str);
    fn ask(&mut self, question: &str) -> Outcome<String>;
    /// Like [`World::ask`], without showing what is typed.
    fn secret(&mut self, question: &str) -> Outcome<String>;
    fn wait(&mut self, time: Duration);
}

/// The real computer.
pub struct Real;

impl World for Real {
    fn run(&mut self, cmd: &Cmd) -> Outcome<Output> {
        let mut command = Command::new(&cmd.program);
        command.args(&cmd.args).stdin(Stdio::null());
        if let Some(dir) = &cmd.dir {
            command.current_dir(dir);
        }
        for (name, value) in &cmd.env {
            match value {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
        }
        let failed = |e| format!("Could not run {}: {e}.", cmd.program);
        if cmd.show {
            let status = command.status().map_err(failed)?;
            return Ok(Output {
                ok: status.success(),
                ..Output::default()
            });
        }
        let output = command.output().map_err(failed)?;
        Ok(Output {
            ok: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }

    fn say(&mut self, text: &str) {
        println!("{text}");
    }

    fn ask(&mut self, question: &str) -> Outcome<String> {
        print!("{question} ");
        let mut answer = String::new();
        std::io::stdout()
            .flush()
            .and_then(|()| std::io::stdin().lock().read_line(&mut answer))
            .map_err(|e| format!("Could not read your answer: {e}."))?;
        Ok(answer.trim().to_string())
    }

    fn secret(&mut self, question: &str) -> Outcome<String> {
        rpassword::prompt_password(format!("{question} "))
            .map_err(|e| format!("Could not read the passphrase: {e}."))
    }

    fn wait(&mut self, time: Duration) {
        std::thread::sleep(time);
    }
}
