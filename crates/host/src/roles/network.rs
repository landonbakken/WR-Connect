//! The network role: the only one that talks to other computers. It has almost no rights, and main
//! tells it everything it knows, the host key included, through its standard input.
//!
//! One thread reads main's messages and one sends what happens on the network. The network has a
//! thread of its own in [`Host`], whose `Alive` main waits for.

use std::io::{Read, Write};
use std::sync::{Arc, mpsc};
use std::thread;

use wr_connect_net::{Host, HostEvent, HostEvents};
use wr_connect_protocol::handshake::MAX_TEXT;
use wr_connect_protocol::video::{Frame, FrameInfo};
use wr_connect_update::Outcome;

use crate::link::messages::{MainToNetwork, NetworkToMain};
use crate::link::{Receiver, Sender};

/// Runs until main says stop or is gone. An error is for nobody but a person who started this by
/// hand, because main has heard it already.
pub fn run(input: impl Read + Send + 'static, output: impl Write + Send + 'static) -> Outcome<()> {
    let mut from_main = Receiver::<_, MainToNetwork>::new(input);
    let mut to_main = Sender::<_, NetworkToMain>::new(output);
    let Ok(Some(MainToNetwork::Start { address, key })) = from_main.next_message() else {
        return Err("The network role is started by the host, not by hand.".into());
    };
    let (host, events) = match Host::listen(address, key) {
        Ok(listening) => listening,
        Err(why) => {
            let _ = to_main.send(&NetworkToMain::Problem(one_line(&why)));
            return Err(why);
        }
    };
    let host = Arc::new(host);
    let (end, ended) = mpsc::channel();
    let start = |work: Box<dyn FnOnce() -> Outcome<()> + Send>| {
        let end = end.clone();
        thread::Builder::new()
            .spawn(move || {
                let _ = end.send(work());
            })
            .map_err(|e| format!("Could not start a thread: {e}."))
    };
    start(Box::new(move || tell_main(events, to_main)))?;
    let hears = host.clone();
    start(Box::new(move || hear_main(from_main, &hears)))?;
    // Whichever ends first. The other one may wait for ever, and ends with the process.
    let result = ended.recv().unwrap_or(Ok(()));
    // Dropping the host says goodbye to the client.
    drop(host);
    result
}

/// Until main says stop or is gone.
fn hear_main(mut from_main: Receiver<impl Read, MainToNetwork>, host: &Host) -> Outcome<()> {
    while let Ok(Some(message)) = from_main.next_message() {
        match message {
            MainToNetwork::Frame(frame) => host.send_frame(Frame {
                info: FrameInfo {
                    id: frame.id,
                    keyframe: frame.keyframe,
                    captured_us: frame.captured_us,
                },
                data: frame.data,
            }),
            MainToNetwork::Cursor(cursor) => host.send_cursor(cursor),
            MainToNetwork::Sound(packet) => host.send_sound(packet),
            MainToNetwork::Clip(clip) => host.send_clip(clip),
            MainToNetwork::ClipTaken => host.clip_taken(),
            MainToNetwork::Stats { encode_us } => host.send_stats(encode_us),
            MainToNetwork::UpdateStatus(status) => host.set_update_status(status),
            MainToNetwork::Stop => break,
            MainToNetwork::Start { .. } => return Err("It was started twice.".into()),
        }
    }
    Ok(())
}

/// Until the network does not work any more, so that main starts this role again, or main is gone.
fn tell_main(
    mut events: HostEvents,
    mut to_main: Sender<impl Write, NetworkToMain>,
) -> Outcome<()> {
    let mut send = |message| to_main.send(&message);
    let mut result = send(NetworkToMain::Listening);
    // An error means that main is gone.
    while result.is_ok()
        && let Some(event) = events.wait()
    {
        // The log should say why.
        if let HostEvent::Disconnected { why } = &event {
            let why = format!("The client left: {why}");
            let _ = send(NetworkToMain::Problem(one_line(&why)));
        }
        result = send(match event {
            HostEvent::Connected => NetworkToMain::Connected,
            HostEvent::Disconnected { .. } => NetworkToMain::Disconnected,
            HostEvent::Input(input) => NetworkToMain::Input(input),
            HostEvent::KeyframeRequest => NetworkToMain::KeyframeRequest,
            HostEvent::LockHost => NetworkToMain::LockHost,
            HostEvent::Bitrate { kbps } => NetworkToMain::Bitrate { kbps },
            HostEvent::FrameSent { id } => NetworkToMain::FrameSent { id },
            HostEvent::Clip(clip) => NetworkToMain::Clip(clip),
            HostEvent::ClipSent => NetworkToMain::ClipSent,
            HostEvent::Check => NetworkToMain::Check,
            HostEvent::Retry => NetworkToMain::Retry,
            HostEvent::Problem(text) => NetworkToMain::Problem(one_line(&text)),
            HostEvent::Alive => NetworkToMain::Alive,
        });
    }
    match result {
        Ok(()) => Err("The network stopped working.".into()),
        Err(_) => Ok(()),
    }
}

/// Text as main takes it.
fn one_line(text: &str) -> String {
    let mut line = text.replace(char::is_control, " ");
    line.truncate(line.floor_char_boundary(MAX_TEXT));
    line
}
