//! Asks Tailscale whether the connection to the host goes straight there or through a relay.
//!
//! What Tailscale answers names computers, so nothing of it is kept or logged but that.

use std::fmt;
use std::io::Read;
use std::net::IpAddr;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Duration;

use serde_json::Value;

const ASK_EVERY: Duration = Duration::from_secs(30);
/// The longest that Tailscale may take to answer.
const PATIENCE: Duration = Duration::from_secs(5);
/// The longest answer that is read, in bytes. A large network's is a few hundred kilobytes.
const LONGEST: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Direct,
    Relayed,
}

impl fmt::Display for Route {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Self::Direct => "direct",
            Self::Relayed => "relayed",
        })
    }
}

/// Asks at once and then every half minute, on its own thread, until the receiver is gone. `None`
/// if Tailscale is missing, does not answer, or the host is not one of its computers.
pub fn watch(host: IpAddr) -> Receiver<Option<Route>> {
    let (tell, told) = mpsc::channel();
    thread::spawn(move || {
        while tell
            .send(status().and_then(|text| route(&text, host)))
            .is_ok()
        {
            thread::sleep(ASK_EVERY);
        }
    });
    told
}

/// How `tailscale status --json` says that the computer with this address is reached.
pub fn route(status: &[u8], host: IpAddr) -> Option<Route> {
    if status.len() as u64 > LONGEST {
        return None;
    }
    let status: Value = serde_json::from_slice(status).ok()?;
    let has_host = |peer: &&Value| {
        let addresses = peer["TailscaleIPs"].as_array();
        addresses.is_some_and(|all| {
            all.iter()
                .any(|ip| ip.as_str().and_then(|ip| ip.parse().ok()) == Some(host))
        })
    };
    let peer = status["Peer"].as_object()?.values().find(has_host)?;
    let given = |name| peer[name].as_str().is_some_and(|text| !text.is_empty());
    if given("CurAddr") {
        Some(Route::Direct)
    } else if peer["Active"].as_bool() == Some(true) && (given("Relay") || given("PeerRelay")) {
        Some(Route::Relayed)
    } else {
        None
    }
}

/// Where Tailscale's installer puts it. PATH is not searched, so no other program is run.
#[cfg(windows)]
fn program() -> Option<PathBuf> {
    let folder = PathBuf::from(std::env::var_os("ProgramFiles")?);
    folder
        .is_absolute()
        .then(|| folder.join("Tailscale").join("tailscale.exe"))
}

#[cfg(not(windows))]
fn program() -> Option<PathBuf> {
    Some("/usr/bin/tailscale".into())
}

/// Its answer to `status --json`.
fn status() -> Option<Vec<u8>> {
    let mut command = Command::new(program()?);
    command
        .args(["status", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows::Win32::System::Threading::CREATE_NO_WINDOW;
        command.creation_flags(CREATE_NO_WINDOW.0);
    }
    let mut child = command.spawn().ok()?;
    let answer = child.stdout.take()?;
    let (tell, told) = mpsc::channel();
    // Read on another thread, so that a program that hangs can be stopped.
    thread::spawn(move || {
        let mut text = Vec::new();
        let read = answer.take(LONGEST + 1).read_to_end(&mut text);
        let _ = tell.send(read.map(|_| text));
    });
    let text = told.recv_timeout(PATIENCE);
    // It has ended already, unless it hangs or says too much.
    let _ = child.kill();
    let _ = child.wait();
    text.ok()?.ok()
}
