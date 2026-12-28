//! What the client remembers for this user, in a small text file with one "name=value" on each
//! line. A line that is missing or makes no sense means the default.

use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use crate::args;

pub const SETTINGS_FILE: &str = "client.txt";
/// Much more than the file ever has.
const MAX_BYTES: u64 = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quality {
    Low,
    Balanced,
    High,
}

impl Quality {
    pub const ALL: [Self; 3] = [Self::Low, Self::Balanced, Self::High];

    pub fn name(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::Balanced => "Balanced",
            Self::High => "High",
        }
    }

    /// The most video that the host may send.
    pub fn kbps(self) -> u32 {
        match self {
            Self::Low => 8_000,
            Self::Balanced => 20_000,
            Self::High => 40_000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// As typed, and good for [`args::address`]. Only the window saves it.
    pub host: Option<String>,
    /// The host came with an invite, so [`crate::guest`] leads there.
    pub invited: bool,
    pub quality: Quality,
    /// In percent.
    pub volume: u8,
    /// Whether to share the clipboard.
    pub clipboard: bool,
    /// Whether to start in immersive mode.
    pub immersive: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            host: None,
            invited: false,
            quality: Quality::Balanced,
            volume: 100,
            clipboard: true,
            immersive: true,
        }
    }
}

impl Settings {
    pub fn load(path: &Path) -> Self {
        let mut bytes = Vec::new();
        // Whatever could be read before an error is as good as any other damaged file.
        let _ = File::open(path).and_then(|file| file.take(MAX_BYTES).read_to_end(&mut bytes));
        let text = String::from_utf8_lossy(&bytes);
        let mut settings = Self::default();
        for (name, value) in text.lines().filter_map(|line| line.split_once('=')) {
            settings.read(name.trim(), value.trim());
        }
        settings
    }

    fn read(&mut self, name: &str, value: &str) {
        let on = match value {
            "on" => Some(true),
            "off" => Some(false),
            _ => None,
        };
        match name {
            "host" if args::address(value).is_ok() => self.host = Some(value.into()),
            "invited" => self.invited = on.unwrap_or(self.invited),
            "quality" => {
                let named = |quality: &Quality| quality.name().eq_ignore_ascii_case(value);
                self.quality = Quality::ALL.into_iter().find(named).unwrap_or(self.quality);
            }
            "volume" => {
                let volume = value.parse().ok().filter(|volume| *volume <= 100);
                self.volume = volume.unwrap_or(self.volume);
            }
            "clipboard" => self.clipboard = on.unwrap_or(self.clipboard),
            "immersive" => self.immersive = on.unwrap_or(self.immersive),
            _ => {}
        }
    }

    /// Changes only this. The rest may have changed since it was loaded last.
    pub fn save_immersive(path: &Path, on: bool) -> Result<(), String> {
        let mut settings = Self::load(path);
        settings.immersive = on;
        settings.save(path)
    }

    /// Replaces the file as a whole, so that it is never half written.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let on = |on| if on { "on" } else { "off" };
        let host = self.host.as_ref();
        let invited = if self.invited { "invited=on\n" } else { "" };
        let text = format!(
            "{}{invited}quality={}\nvolume={}\nclipboard={}\nimmersive={}\n",
            host.map_or(String::new(), |host| format!("host={host}\n")),
            self.quality.name().to_ascii_lowercase(),
            self.volume,
            on(self.clipboard),
            on(self.immersive),
        );
        let new = path.with_extension("new");
        path.parent()
            .map_or(Ok(()), fs::create_dir_all)
            .and_then(|()| fs::write(&new, text))
            .and_then(|()| fs::rename(&new, path))
            .map_err(|e| format!("Could not save the settings in {}: {e}.", path.display()))
    }
}
