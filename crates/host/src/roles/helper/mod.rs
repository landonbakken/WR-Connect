//! The user helper: the process for what belongs to the signed-in user and not to the PC. It has
//! that user's ordinary rights, and exists only while somebody is signed in.
//!
//! One thread reads main's messages. The other one does the work and says every second that it is
//! well. If the work hangs, main ends this process, and Windows does if main is gone.

use std::io::{Read, Write};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use wr_connect_update::Outcome;

use crate::link::messages::{HelperToMain, MainToHelper};
use crate::link::{Receiver, Sender, pipes};
use crate::roles::start::LinkWords;

const ALIVE_EVERY: Duration = Duration::from_secs(1);
/// Messages that may wait for the work. More means that it hangs.
const WAITING: usize = 64;

/// Runs the helper until main says stop or is gone. `words` are those after `user-helper` on the
/// command line.
pub fn run(words: &[String]) -> Outcome<()> {
    let words = LinkWords::parse(words)?;
    if pipes::parent()? != words.main {
        return Err("The user helper was not started by the host.".into());
    }
    let (to_main, from_main) = pipes::connect_helper(&words.pipe, words.main)?;
    serve(from_main, to_main)
}

/// The helper with any pipes.
pub fn serve(
    mut from_main: Receiver<impl Read + Send + 'static, MainToHelper>,
    mut to_main: Sender<impl Write, HelperToMain>,
) -> Outcome<()> {
    let (sender, messages) = mpsc::sync_channel(WAITING);
    // It drops the sender when main is gone, which ends the work too.
    thread::Builder::new()
        .spawn(move || {
            while let Ok(Some(message)) = from_main.next_message() {
                if sender.try_send(message).is_err() {
                    return;
                }
            }
        })
        .map_err(|e| format!("Could not start a thread: {e}."))?;
    let mut alive_at = Instant::now();
    loop {
        let now = Instant::now();
        if now >= alive_at {
            alive_at = now + ALIVE_EVERY;
            // An error means that main is gone, and nobody is left to tell.
            if to_main.send(&HelperToMain::Alive).is_err() {
                return Ok(());
            }
        }
        match messages.recv_timeout(alive_at.saturating_duration_since(now)) {
            Ok(MainToHelper::Stop) | Err(RecvTimeoutError::Disconnected) => return Ok(()),
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}
