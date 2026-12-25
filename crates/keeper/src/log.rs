//! The keeper's log: starts, versions, update results, rollbacks and their reasons.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use windows::Win32::System::SystemInformation::GetLocalTime;

/// The file is renamed to [`OLD_LOG_FILE`] when it reaches this size, so both together stay
/// under about twice as much.
pub const MAX_LOG_BYTES: u64 = 512 * 1024;
pub const LOG_FILE: &str = "keeper.log";
pub const OLD_LOG_FILE: &str = "keeper.old.log";
/// Longest text of one line, in bytes.
const MAX_LINE_BYTES: usize = 2000;

#[derive(Debug, Clone)]
pub struct Log {
    folder: PathBuf,
}

impl Log {
    /// The folder must exist.
    pub fn new(folder: &Path) -> Self {
        Self {
            folder: folder.into(),
        }
    }

    /// Adds one line. A log that cannot be written must never stop the keeper, so problems are
    /// ignored. Never give it a secret.
    pub fn write(&self, text: &str) {
        let path = self.folder.join(LOG_FILE);
        if let Ok(info) = path.metadata()
            && info.len() >= MAX_LOG_BYTES
            && fs::rename(&path, self.folder.join(OLD_LOG_FILE)).is_err()
            && info.len() >= 2 * MAX_LOG_BYTES
        {
            // Another program holds the old one open. Stay under the limit all the same.
            return;
        }
        let text = &text[..text.floor_char_boundary(MAX_LINE_BYTES)];
        let text = text.replace(char::is_control, " ");
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
            let _ = file.write_all(format!("{} {text}\r\n", local_time()).as_bytes());
        }
    }
}

fn local_time() -> String {
    // SAFETY: no arguments.
    let t = unsafe { GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}
