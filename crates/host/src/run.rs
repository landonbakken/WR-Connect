//! The host as the keeper runs it. It only reports that it is healthy, as
//! [`wr_connect_update::contract`] describes. Nothing else may be written to its output.

use std::io::{self, Read, Write};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;
use wr_connect_update::contract::{Receiver, ToHost, ToKeeper, send};

/// Sends `READY`, then `ALIVE` after every `every`, until `STOP` arrives or `input` closes.
/// Returns an error if the output can no longer be written, which means the keeper is gone.
pub fn serve(
    input: impl Read + Send + 'static,
    mut output: impl Write,
    every: Duration,
) -> io::Result<()> {
    let (stop, stopped) = mpsc::channel();
    // Never joined: it may still be waiting for input when the program ends.
    std::thread::Builder::new().spawn(move || {
        // `STOP`, a closed pipe and a read error all mean the same, and anything else is
        // ignored by the receiver.
        let _ = Receiver::<_, ToHost>::new(input).next_message();
        let _ = stop.send(());
    })?;
    send(&mut output, ToKeeper::Ready)?;
    while stopped.recv_timeout(every) == Err(RecvTimeoutError::Timeout) {
        // Sent from this loop, not a timer thread, so that a hang shows.
        send(&mut output, ToKeeper::Alive)?;
    }
    Ok(())
}
