//! The host's log. Never give it a secret, input or an address of this PC.
//!
//! It is written on a thread of its own, because a disk can take long, and nothing may hold up
//! main.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, SyncSender};
use std::thread::{Builder, JoinHandle};

/// The file is renamed to [`OLD_LOG_FILE`] when it reaches this size, so both together stay under
/// about twice as much.
pub const MAX_LOG_BYTES: u64 = 512 * 1024;
pub const LOG_FILE: &str = "host.log";
pub const OLD_LOG_FILE: &str = "host.old.log";
/// Longest text of one line, in bytes.
const MAX_LINE_BYTES: usize = 2000;
/// Lines that may wait for a slow disk. More are lost.
const WAITING: usize = 200;

/// The place to write lines to. All copies write to the same one.
#[derive(Clone)]
pub struct Log(SyncSender<String>);

impl Log {
    /// Gives every line to `write`, on a new thread that ends after the last copy of the log.
    pub fn new(mut write: impl FnMut(&str) + Send + 'static) -> io::Result<(Self, JoinHandle<()>)> {
        let (sender, lines) = mpsc::sync_channel::<String>(WAITING);
        let thread = Builder::new().spawn(move || {
            for line in lines {
                let line = &line[..line.floor_char_boundary(MAX_LINE_BYTES)];
                write(&line.replace(char::is_control, " "));
            }
        })?;
        Ok((Self(sender), thread))
    }

    /// Never waits.
    pub fn write(&self, text: impl Into<String>) {
        let _ = self.0.try_send(text.into());
    }
}

/// Adds a line to the log file in this folder, which must exist. Problems are ignored, because a
/// log that cannot be written must never stop the host. `time` goes in front.
pub fn add_line(folder: &Path, time: &str, text: &str) {
    let path = folder.join(LOG_FILE);
    if let Ok(info) = path.metadata()
        && info.len() >= MAX_LOG_BYTES
        && fs::rename(&path, folder.join(OLD_LOG_FILE)).is_err()
        && info.len() >= 2 * MAX_LOG_BYTES
    {
        // Another program holds the old one open. Stay under the limit all the same.
        return;
    }
    if let Ok(mut file) = File::options().create(true).append(true).open(path) {
        let _ = file.write_all(format!("{time} {text}\r\n").as_bytes());
    }
}

/// Logs a problem that is looked at again and again, but not twice in a row.
#[derive(Default)]
pub struct Once(Option<String>);

impl Once {
    /// `None` means that all is well.
    pub fn say(&mut self, log: &Log, problem: Option<String>) {
        if self.0 != problem {
            if let Some(text) = &problem {
                log.write(text.as_str());
            }
            self.0 = problem;
        }
    }
}

#[cfg(windows)]
pub use windows_only::{local_time, logs_folder};

#[cfg(windows)]
mod windows_only {
    use super::{PathBuf, fs};
    use crate::key;
    use windows::Win32::System::SystemInformation::GetLocalTime;
    use wr_connect_update::layout::Layout;

    /// The same folder as the keeper's log, or the keeper's spare one if somebody else made the
    /// data folder.
    pub fn logs_folder(layout: &Layout) -> PathBuf {
        let folder = match key::data_folder(layout) {
            Ok(data) => data.join("logs"),
            Err(_) => layout.program_folder.join(r"data\logs"),
        };
        let _ = fs::create_dir_all(&folder);
        folder
    }

    pub fn local_time() -> String {
        // SAFETY: no arguments.
        let t = unsafe { GetLocalTime() };
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
        )
    }
}
