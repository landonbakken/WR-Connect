//! The owner's settings for the host, in `host.json` in the data folder. The file is optional,
//! and the host never writes it.

use serde::Deserialize;
use std::fs::File;
use std::io::{ErrorKind, Read};
use std::path::Path;

pub const CONFIG_FILE: &str = "host.json";
/// Nobody has registered it with IANA, whose list has 47810 to 47999 as unassigned. It is below
/// 49152, where Windows starts handing out ports to any program that asks, and away from the
/// ports of other remote desktops just above 47980.
pub const DEFAULT_PORT: u16 = 47850;
/// Lower ports belong to well-known services.
const LOWEST_PORT: u16 = 1024;
const MAX_CONFIG_BYTES: u64 = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// The UDP port that clients connect to.
    pub port: u16,
    /// Also accept computers on the local network, not only those on Tailscale.
    pub lan: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            lan: false,
        }
    }
}

/// The settings to use, and what is wrong with the file if it is not used. One mistake sets
/// everything back to the defaults, so a half-understood file never opens the local network.
pub fn load(folder: &Path) -> (Config, Option<String>) {
    let path = folder.join(CONFIG_FILE);
    match read(&path) {
        Ok(config) => (config, None),
        Err(why) => (
            Config::default(),
            Some(format!(
                "The settings in {} are not used: {why} The port is {DEFAULT_PORT} and local \
                 network access is off until that is corrected.",
                path.display()
            )),
        ),
    }
}

fn read(path: &Path) -> Result<Config, String> {
    let what = |e| format!("the file could not be read: {e}.");
    let file = match File::open(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Config::default()),
        file => file.map_err(what)?,
    };
    let mut bytes = Vec::new();
    file.take(MAX_CONFIG_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(what)?;
    if bytes.len() as u64 > MAX_CONFIG_BYTES {
        return Err(format!("the file is larger than {MAX_CONFIG_BYTES} bytes."));
    }
    // Some Windows programs put this mark at the start of a text file.
    let text = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    let config: Config = serde_json::from_slice(text).map_err(|e| format!("{e}."))?;
    if config.port < LOWEST_PORT {
        return Err(format!(
            "the port must be from {LOWEST_PORT} to {}, not {}.",
            u16::MAX,
            config.port
        ));
    }
    Ok(config)
}
