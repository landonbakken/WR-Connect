//! Reads and saves the host key, finds the host and connects to it.

use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Write};
use std::net::{SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};

use wr_connect_net::{Connected, NotConnected};
use wr_connect_protocol::handshake::{HostKey, Request};
use wr_connect_update::PRODUCT;

pub const KEY_FILE: &str = "host.key";
/// Much more than a key with any spacing.
const MAX_KEY_BYTES: u64 = 1024;

/// Where this user's files are, or `None` if the system does not say.
pub fn user_folder() -> Option<PathBuf> {
    // Not the roaming folder, which Windows may copy to other computers.
    #[cfg(windows)]
    let folder = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let folder = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|folder| folder.is_absolute())
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")));
    folder.map(|folder| folder.join(PRODUCT))
}

/// Where this user's key is if no other file is named.
pub fn default_key_file() -> Result<PathBuf, String> {
    user_folder()
        .map(|folder| folder.join(KEY_FILE))
        .ok_or("This user has no settings folder. Name the key's file with \"--key\".".into())
}

/// No error repeats any of the file.
pub fn read_key(path: &Path) -> Result<HostKey, String> {
    let file = path.display();
    let what = |e| format!("Could not read the host key in {file}: {e}.");
    let opened = match File::open(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return Err(format!(
                "There is no host key in {file}. Show the key on the host, and save it there as \
                 a text file."
            ));
        }
        opened => opened.map_err(what)?,
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if opened.metadata().map_err(what)?.permissions().mode() & 0o077 != 0 {
            return Err(format!(
                "Other users of this computer can open the host key in {file}. Run: chmod 600 \
                 '{file}'"
            ));
        }
    }
    let mut bytes = Vec::new();
    opened
        .take(MAX_KEY_BYTES)
        .read_to_end(&mut bytes)
        .map_err(what)?;
    std::str::from_utf8(&bytes)
        .map_err(|_| "It is not plain text. Save it as UTF-8.".to_owned())
        .and_then(str::parse)
        .map_err(|why| format!("The host key in {file} cannot be used. {why}"))
}

/// Replaces the key file as a whole. Only this user can read it, also while it is written. Call it
/// only once the host has accepted the key, so that a wrong one never replaces a good one.
pub fn save_key(path: &Path, key: &HostKey) -> Result<(), String> {
    let new = path.with_extension("new-key");
    let write = || {
        path.parent().map_or(Ok(()), fs::create_dir_all)?;
        // Left over if the computer stopped at the wrong moment.
        match fs::remove_file(&new) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let mut file = new_private_file(&new)?;
        file.write_all(key.to_text().as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&new, path)
    };
    write().map_err(|e: io::Error| {
        let _ = fs::remove_file(&new);
        format!("Could not save the host key in {}: {e}.", path.display())
    })
}

#[cfg(windows)]
use wr_connect_clipboard::new_private_file;

#[cfg(not(windows))]
fn new_private_file(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut options = File::options();
    options.write(true).create_new(true).mode(0o600).open(path)
}

pub const NOT_FOUND: &str = "No computer with that name was found. Check the name, and that \
                             Tailscale is connected on this computer.";

/// The addresses of a name or IP address, or nothing if there are none. IPv4 comes first, because
/// the host listens on that.
pub fn find(host: &str, port: u16) -> Vec<SocketAddr> {
    let mut found: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .map(Iterator::collect)
        .unwrap_or_default();
    found.sort_by_key(SocketAddr::is_ipv6);
    found.dedup();
    found
}

/// Tries each address until a host answers.
pub fn connect(
    addresses: &[SocketAddr],
    key: &HostKey,
    take_over: bool,
) -> Result<Connected, NotConnected> {
    let request = match take_over {
        true => Request::TakeOver,
        false => Request::Check,
    };
    let mut first = None;
    for address in addresses {
        match wr_connect_net::connect(*address, key, request) {
            Ok(connected) => return Ok(connected),
            Err(why @ (NotConnected::Unreachable(_) | NotConnected::Failed(_))) => {
                first.get_or_insert(why);
            }
            Err(why) => return Err(why),
        }
    }
    Err(first.unwrap_or_else(|| NotConnected::Failed(NOT_FOUND.into())))
}

/// For somebody who started the program with words.
pub fn explain(why: &NotConnected) -> String {
    match why {
        NotConnected::InUse => {
            format!("{why} To disconnect it and use this computer instead, add \"--take-over\".")
        }
        NotConnected::Failed(text) if text == NOT_FOUND => {
            format!("{text} The host's IP address works too.")
        }
        NotConnected::Refused(_) => format!("{why} The key file was not changed."),
        _ => why.to_string(),
    }
}
