//! Connects to a host as a client does, and leaves again.
//!
//! ```text
//! connect <address:port> <key file> [wrong]
//! ```
//! Says `connected`, or `refused: ` and why. With `wrong` it uses another key than the one in the
//! file. It never shows a key.

use wr_connect_net::{ClientEvent, connect};
use wr_connect_protocol::handshake::{HostKey, Request};

fn main() -> Result<(), String> {
    let words: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let (address, file, wrong) = match words[..] {
        [address, file] => (address, file, false),
        [address, file, "wrong"] => (address, file, true),
        _ => return Err("unknown words".into()),
    };
    let address = address.parse().map_err(|e| format!("{address}: {e}"))?;
    let key = if wrong {
        HostKey::from_random([1; 32])
    } else {
        let text = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
        text.trim().parse()?
    };
    let mut connected =
        connect(address, &key, Request::Check).map_err(|why| format!("refused: {why}"))?;
    // Ten a second, so the host does more than let it in.
    while let Some(event) = connected.events.wait() {
        match event {
            ClientEvent::Heartbeat { .. } => {
                println!("connected");
                return Ok(());
            }
            ClientEvent::Ended(why) => return Err(format!("ended: {why:?}")),
            _ => {}
        }
    }
    Err("The connection ended without a word.".into())
}
