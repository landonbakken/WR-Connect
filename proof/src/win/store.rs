//! Where things are kept, and safe reading and writing of the small state files.

use super::{Explain, Outcome, known_folder, local_time, security};
use crate::limits::InstallState;
use crate::results::Results;
use std::io::Write;
use std::path::{Path, PathBuf};
use windows::Win32::UI::Shell::{FOLDERID_ProgramData, FOLDERID_ProgramFiles};

pub const EXE_NAME: &str = "wr-connect-proof.exe";
/// Far more than the state files ever need.
const MAX_JSON: u64 = 4_000_000;

/// Only administrators can write here, which matters because the .exe runs as SYSTEM.
pub fn program_folder() -> Outcome<PathBuf> {
    Ok(known_folder(&FOLDERID_ProgramFiles)?.join(crate::proof_name()))
}

pub fn installed_exe() -> Outcome<PathBuf> {
    Ok(program_folder()?.join(EXE_NAME))
}

pub fn data_folder() -> Outcome<PathBuf> {
    Ok(known_folder(&FOLDERID_ProgramData)?.join(crate::proof_name()))
}

fn write_json(path: &Path, value: &impl serde::Serialize) -> Outcome<()> {
    let text = serde_json::to_vec_pretty(value)
        .map_err(|e| format!("could not prepare {}: {e}", path.display()))?;
    replace(path, &text)
}

/// Writes a new file, then swaps it in, so a crash never leaves half a file.
fn replace(path: &Path, bytes: &[u8]) -> Outcome<()> {
    let temporary = path.with_extension("new");
    std::fs::write(&temporary, bytes).explain(&format!("writing {}", temporary.display()))?;
    std::fs::rename(&temporary, path).explain(&format!("writing {}", path.display()))
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Outcome<T> {
    let what = format!("reading {}", path.display());
    if path.metadata().explain(&what)?.len() > MAX_JSON {
        return Err(format!("{} is far too large", path.display()));
    }
    let bytes = std::fs::read(path).explain(&what)?;
    serde_json::from_slice(&bytes).map_err(|e| format!("{} is damaged: {e}", path.display()))
}

pub fn load_state() -> Outcome<InstallState> {
    let state: InstallState = read_json(&data_folder()?.join("state.json"))?;
    let safe = !state.run_folder.is_empty()
        && state
            .run_folder
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-');
    if safe {
        Ok(state)
    } else {
        Err("state.json names an unexpected results folder".into())
    }
}

pub fn save_state(state: &InstallState) -> Outcome<()> {
    write_json(&data_folder()?.join("state.json"), state)
}

/// The results of one install.
#[derive(Clone)]
pub struct Run {
    pub folder: PathBuf,
}

impl Run {
    pub fn current() -> Outcome<Self> {
        let data = data_folder()?;
        security::check_trusted_folder(&data)?;
        Ok(Self {
            folder: data.join(load_state()?.run_folder),
        })
    }

    pub fn load_results(&self) -> Outcome<Results> {
        let path = self.folder.join("results.json");
        if path.exists() {
            read_json(&path)
        } else {
            Ok(Results::default())
        }
    }

    pub fn save_results(&self, results: &Results) -> Outcome<()> {
        write_json(&self.folder.join("results.json"), results)?;
        self.write_report(results).map(|_| ())
    }

    pub fn write_report(&self, results: &Results) -> Outcome<String> {
        let mut about = vec![format!("Written {}", local_time())];
        about.extend(super::session::about_this_pc());
        about.push(format!("Files: {}", self.folder.display()));
        let text = crate::report::render(results, &about);
        replace(
            &self.folder.join("report.txt"),
            text.replace('\n', "\r\n").as_bytes(),
        )?;
        Ok(text)
    }

    /// Adds a line to the detailed log. Never pass typed text or user names.
    pub fn log(&self, who: &str, text: &str) {
        let line = format!("{} [{who}] {text}\r\n", local_time());
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.folder.join("log.txt"));
        // A full disk must not stop the test itself; the report still shows the results.
        if let Ok(mut file) = file {
            let _ = file.write_all(line.as_bytes());
        }
    }
}
