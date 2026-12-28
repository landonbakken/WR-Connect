//! What the words on the command line ask for.
//!
//! No error repeats a word, because it could be the host key, typed in the wrong place.

use std::ffi::OsString;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;

use crate::invite::is_secret;
use wr_connect_update::client::{ASK_KEY_WORD, CONNECT_WORD, UPDATED_WORD};

/// The same as in the host's `config.rs`, which Linux clients cannot use.
pub const DEFAULT_PORT: u16 = 47850;

pub const HELP: &str = "\
wr-connect-client [<host> [options]]
Without a host, it opens a window to connect from.
<host> is the host's IP address or name, with :port if it is not 47850.
  --key <file>  the file with the host key, if it is not in the usual place
  --take-over   disconnect another computer that is connected
  --view-only   send no keyboard or mouse input, share no copied text, and never use
                immersive mode
  --stats       print statistics every 5 seconds
  --overlay     show statistics over the picture
  --hardware-decoding
                decode the video on the graphics chip: less processor use, and faster only
                for busy video at high quality
  --help        show this
Ctrl+Shift+I turns immersive mode on or off. While it is on, the window fills the screen, and
shortcuts such as Alt+Tab act on the host. The volume keys always act on this computer.
Ctrl+Shift+M, or a right-click on the title bar, opens the menu of the session. Its
*Game mouse* is for games that turn the view with the mouse.
Exit codes: 0 window closed or disconnected, 1 could not start or connect, 2 unknown words,
3 connection lost, 4 another computer took over, 5 the video cannot be decoded.";

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Help,
    /// No words: connect from the window.
    Window(Begin),
    Connect(Wanted),
}

/// How the window begins.
#[derive(Debug, PartialEq, Eq)]
pub enum Begin {
    /// The user started it, so look for an update first.
    Fresh,
    /// After an update.
    Updated,
    /// After an update, go on to this host with the saved key.
    Connect(String),
    /// After an update, ask for the key of this host.
    AskKey(String),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Wanted {
    /// A name or an IP address.
    pub host: String,
    pub port: u16,
    pub key_file: Option<PathBuf>,
    pub take_over: bool,
    pub view_only: bool,
    pub stats: bool,
    pub overlay: bool,
    pub hardware_decoding: bool,
    /// An update was just tried.
    pub updated: bool,
}

pub fn parse(words: impl IntoIterator<Item = OsString>) -> Result<Command, String> {
    let mut words = words.into_iter().peekable();
    let updated = words.next_if(|word| word == UPDATED_WORD).is_some();
    let Some(first) = words.peek() else {
        return Ok(Command::Window(match updated {
            true => Begin::Updated,
            false => Begin::Fresh,
        }));
    };
    if updated && let Some(word @ (CONNECT_WORD | ASK_KEY_WORD)) = first.to_str() {
        let begin = match word {
            CONNECT_WORD => Begin::Connect,
            _ => Begin::AskKey,
        };
        words.next();
        let host = words.next().and_then(|host| host.into_string().ok());
        let host = host.filter(|host| address(host).is_ok() && words.next().is_none());
        // Without it, the window is still as useful as after a normal start.
        return Ok(Command::Window(host.map_or(Begin::Updated, begin)));
    }
    let (mut host, mut key_file) = (None, None);
    let (mut take_over, mut view_only) = (false, false);
    let (mut stats, mut overlay, mut hardware_decoding) = (false, false, false);
    while let Some(word) = words.next() {
        match word.to_str() {
            Some("--help" | "-h" | "/?") => return Ok(Command::Help),
            Some("--take-over") => take_over = true,
            Some("--view-only") => view_only = true,
            Some("--stats") => stats = true,
            Some("--overlay") => overlay = true,
            Some("--hardware-decoding") => hardware_decoding = true,
            Some("--key") => {
                let file = words.next().ok_or("\"--key\" needs a file after it.")?;
                match file.to_str() {
                    Some(file) if is_key(file) => return Err(NOT_THE_KEY.into()),
                    Some(file) if is_secret(file) => return Err(NOT_AN_INVITE_HERE.into()),
                    _ => {}
                }
                key_file = Some(file.into());
            }
            Some(word) if !word.starts_with('-') && host.is_none() => {
                host = Some(address(word).map_err(|why| match why {
                    BadAddress::IsKey => NOT_THE_KEY,
                    BadAddress::IsSecret => NOT_AN_INVITE_HERE,
                    BadAddress::Wrong => NOT_AN_ADDRESS,
                })?)
            }
            _ => {
                return Err(
                    "There is a word that is not an option, or more than one host. Put quotes \
                     around a file name with spaces."
                        .into(),
                );
            }
        }
    }
    let (host, port) = host.ok_or("Which host? Give its IP address or name.")?;
    Ok(Command::Connect(Wanted {
        host,
        port,
        key_file,
        take_over,
        view_only,
        stats,
        overlay,
        hardware_decoding,
        updated,
    }))
}

const NOT_THE_KEY: &str = "Do not type the host key here, where other programs can see it. Put it \
                           in a file, and give the file's name after \"--key\".";

const NOT_AN_INVITE_HERE: &str = "Do not type an invite here, where other programs can see it. Start \
                                  WR-Connect without any words, and paste it there.";

/// Also true for a key with a mistake in it.
fn is_key(word: &str) -> bool {
    let digits = word.chars().filter(char::is_ascii_hexdigit).count();
    let others = |c: char| c.is_ascii_hexdigit() || c.is_whitespace() || c == '-';
    digits >= 32 && word.chars().all(others)
}

/// Why something is not an address. It does not say what was typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadAddress {
    /// It is the host key, or was meant to be.
    IsKey,
    /// It is an invite, or a key of Tailscale's.
    IsSecret,
    Wrong,
}

pub const NOT_AN_ADDRESS: &str =
    "The host must be an IP address or a name, with :port after it if needed.";

/// The name or IP address, and the port.
pub fn address(word: &str) -> Result<(String, u16), BadAddress> {
    // Looking it up would send it to other computers.
    if is_key(word) {
        return Err(BadAddress::IsKey);
    }
    if is_secret(word) {
        return Err(BadAddress::IsSecret);
    }
    // An IPv6 address without a port has colons too.
    let bare = word.strip_prefix('[').and_then(|w| w.strip_suffix(']'));
    if let Ok(ip) = bare.unwrap_or(word).parse::<IpAddr>() {
        return Ok((ip.to_string(), DEFAULT_PORT));
    }
    if let Ok(address) = word.parse::<SocketAddr>()
        && address.port() > 0
    {
        return Ok((address.ip().to_string(), address.port()));
    }
    let (name, port) = match word.split_once(':') {
        None => (word, Some(DEFAULT_PORT)),
        Some((name, port)) => (name, port.parse().ok().filter(|port| *port > 0)),
    };
    let good = |c: char| c.is_alphanumeric() || matches!(c, '-' | '.' | '_');
    match port {
        Some(port) if !name.is_empty() && name.chars().all(good) => Ok((name.into(), port)),
        _ => Err(BadAddress::Wrong),
    }
}
