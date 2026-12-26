//! Reads the host key, finds the host and connects to it.
//!
//! The key file is only ever read, so nothing that goes wrong here can harm it.

use std::fs::File;
use std::io::{ErrorKind, Read};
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

/// The addresses of a name or IP address. IPv4 comes first, because the host listens on that.
pub fn find(host: &str, port: u16) -> Result<Vec<SocketAddr>, String> {
    let mut found: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .map(Iterator::collect)
        .unwrap_or_default();
    found.sort_by_key(SocketAddr::is_ipv6);
    found.dedup();
    if found.is_empty() {
        return Err(
            "No computer with that name was found. Check the name, and that Tailscale is \
             connected on this computer. The host's IP address works too."
                .into(),
        );
    }
    Ok(found)
}

/// Tries each address until a host answers.
pub fn connect(
    addresses: &[SocketAddr],
    key: &HostKey,
    take_over: bool,
) -> Result<Connected, String> {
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
            Err(why) => return Err(explain(&why)),
        }
    }
    Err(
        first.map_or("There is no address to connect to.".into(), |why| {
            explain(&why)
        }),
    )
}

fn explain(why: &NotConnected) -> String {
    match why {
        NotConnected::InUse => {
            format!("{why} To disconnect it and use this computer instead, add \"--take-over\".")
        }
        NotConnected::Refused(_) => format!("{why} The key file was not changed."),
        _ => why.to_string(),
    }
}
