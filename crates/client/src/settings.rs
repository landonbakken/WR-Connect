//! What the client remembers for this user, in a small text file with one "name=value" on each
//! line. A line that is missing or makes no sense means the default.

use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

pub const SETTINGS_FILE: &str = "client.txt";
/// Much more than the file ever has.
const MAX_BYTES: u64 = 4096;

/// Whether to start in immersive mode, which is the default.
pub fn load_immersive(path: &Path) -> bool {
    let mut bytes = Vec::new();
    // Whatever could be read before an error is as good as any other damaged file.
    let _ = File::open(path).and_then(|file| file.take(MAX_BYTES).read_to_end(&mut bytes));
    let text = String::from_utf8_lossy(&bytes);
    !text
        .lines()
        .filter_map(|line| line.split_once('='))
        .any(|(name, value)| name.trim() == "immersive" && value.trim() == "off")
}

pub fn save_immersive(path: &Path, on: bool) -> Result<(), String> {
    let folder = path.parent().map_or(Ok(()), fs::create_dir_all);
    let value = if on { "on" } else { "off" };
    folder
        .and_then(|()| fs::write(path, format!("immersive={value}\n")))
        .map_err(|e| format!("Could not remember the choice in {}: {e}.", path.display()))
}
