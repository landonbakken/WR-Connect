//! A host that plays a small generated video, to try the client on one PC without a real host. It
//! only listens on 127.0.0.1, and throws all input away. Run by hand, with the name of a file that
//! does not exist yet, for its key:
//!
//! `cargo run -p wr-connect-client --example test_host -- test.key`
//! `cargo run -p wr-connect-client -- 127.0.0.1 --key test.key --view-only --stats`

use std::fs::File;
use std::io::Write;
use std::thread;
use std::time::{Duration, Instant};

use wr_connect_client::args::DEFAULT_PORT;
use wr_connect_net::{Host, HostEvent};

#[path = "../tests/common/mod.rs"]
mod common;
use common::{ANY, clip, frame, key};

fn main() -> Result<(), String> {
    let path = std::env::args_os()
        .nth(1)
        .ok_or("Name a file for the key.")?;
    let mut address = ANY;
    address.set_port(DEFAULT_PORT);
    let (host, mut events) = Host::listen(address, key())?;
    // The key is in the source of the tests, so it must never be a real host's.
    File::create_new(path)
        .and_then(|mut file| file.write_all(key().to_text().as_bytes()))
        .map_err(|e| format!("Could not write the key: {e}"))?;
    println!("Listening on {address}. Stop it with Ctrl+C.");

    let clip = clip();
    let start = Instant::now();
    let (mut index, mut input, mut connected) = (0, 0, false);
    while let Some(event) = events.wait() {
        match event {
            HostEvent::Connected => {
                println!("A client connected.");
                (index, input, connected) = (0, 0, true);
            }
            HostEvent::Disconnected { why } => {
                println!("{why} It sent {input} input messages.");
                connected = false;
                continue;
            }
            HostEvent::FrameSent { .. } if connected => thread::sleep(Duration::from_millis(100)),
            HostEvent::Input(_) => {
                input += 1;
                continue;
            }
            _ => continue,
        }
        let captured = start.elapsed().as_micros() as u64;
        let data = &clip[index % clip.len()];
        // The clip has a keyframe every 6 frames.
        host.send_frame(frame(index as u32, index.is_multiple_of(6), captured, data));
        index += 1;
    }
    Ok(())
}
