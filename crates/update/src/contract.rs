//! How the keeper and the host talk. **Hard to change after the first install**, because an old
//! keeper must keep working with every later host.
//!
//! # Starting
//!
//! The keeper starts `versions\<version>\wr-connect-host.exe` with the single argument
//! [`HOST_RUN_ARGUMENT`]. The host ignores any further arguments after it, so a later keeper can
//! add some. Started any other way, the host is the owner's menu and installer, and sends no
//! messages.
//!
//! # Transport
//!
//! The host's standard input and output are pipes made by the keeper (`Stdio::piped()`):
//! - standard output carries [`ToKeeper`] messages
//! - standard input carries [`ToHost`] messages
//! - standard error goes nowhere (`Stdio::null()`); the host writes its own log
//!
//! Only the keeper holds the other ends, so no names, ports or permissions are needed.
//!
//! # Format
//!
//! One uppercase ASCII word per line, ending in `\n` (a `\r` before it is allowed), at most
//! [`MAX_LINE`] bytes before the `\n`. Lines that are unknown, too long or not text are ignored,
//! so a later host can add messages and stray output does no harm. Use [`send`] and
//! [`Receiver`]; do not parse by hand.
//!
//! # Rules for the host
//!
//! - Send `READY` once, within [`READY_WITHIN`] of starting, when it is able to do its job.
//! - From then on send `ALIVE` every [`ALIVE_EVERY`], or `BUSY` instead while a client is
//!   connected. Send them from the main loop, not a separate timer thread, so that a hang shows.
//! - On `STOP`, or when standard input closes (the keeper is gone), release everything and exit
//!   within [`STOP_WITHIN`].
//! - Do not let child processes inherit standard input or output, or the keeper cannot see the
//!   pipes close.
//!
//! # Rules for the keeper
//!
//! - Read the host's messages all the time, or the host blocks when the pipe is full.
//! - Any exit it did not ask for is a failure, whatever the exit code. So is no `READY` in time,
//!   or no `ALIVE` or `BUSY` for [`SILENT_FOR`].
//! - To stop the host, send `STOP`, wait [`STOP_WITHIN`], then end it by force. Either way the
//!   stop is clean and does not count as a failure.
//! - Keep the host in a job object that ends it when the keeper dies, so there are never two.
//! - `BUSY` puts off update checks and installs, but never for more than [`BUSY_LIMIT`] on end.
//! - A message is only a hint about timing. It never carries a file, address or version.

use std::io::{BufRead, BufReader, Read, Write};
use std::marker::PhantomData;
use std::time::Duration;

/// The argument that makes the host program run as the host.
pub const HOST_RUN_ARGUMENT: &str = "run";

/// Longest line in bytes, without its `\n`.
pub const MAX_LINE: usize = 64;

/// The host must send `READY` this soon after it starts.
pub const READY_WITHIN: Duration = Duration::from_secs(2 * 60);
/// How often the host sends `ALIVE` or `BUSY`.
pub const ALIVE_EVERY: Duration = Duration::from_secs(10);
/// A ready host that sends neither for this long has hung.
pub const SILENT_FOR: Duration = Duration::from_secs(60);
/// A host that keeps running this long after `READY` is healthy, which clears its failures.
pub const HEALTHY_AFTER: Duration = Duration::from_secs(5 * 60);
/// How long the host has to exit after `STOP`.
pub const STOP_WITHIN: Duration = Duration::from_secs(10);
/// Failed starts in a row before the keeper goes back to the previous version.
pub const MAX_FAILURES: u32 = 3;
/// Time between update checks. There is also one when the service starts.
pub const CHECK_EVERY: Duration = Duration::from_secs(15 * 60);
/// Time until the next check after one that failed.
pub const CHECK_RETRY: Duration = Duration::from_secs(60);
/// An unbroken run of `BUSY` stops holding back updates after this, so a faulty host cannot
/// block its own fix.
pub const BUSY_LIMIT: Duration = Duration::from_secs(12 * 60 * 60);

/// One word sent as a line.
pub trait Message: Copy + 'static {
    const ALL: &'static [Self];
    fn word(self) -> &'static str;

    /// Reads one line without its `\n`. `None` means ignore it.
    fn parse(line: &[u8]) -> Option<Self> {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        Self::ALL
            .iter()
            .copied()
            .find(|message| message.word().as_bytes() == line)
    }
}

/// From the host to the keeper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToKeeper {
    /// Started and able to do its job.
    Ready,
    /// Working, with no client connected.
    Alive,
    /// Working, with a client connected.
    Busy,
    /// Check for an update now, because a client with the host key asked.
    Check,
    /// Like `Check`, but also allow the version that was rolled back. For *Try again*.
    Retry,
}

impl Message for ToKeeper {
    const ALL: &'static [Self] = &[
        Self::Ready,
        Self::Alive,
        Self::Busy,
        Self::Check,
        Self::Retry,
    ];

    fn word(self) -> &'static str {
        match self {
            Self::Ready => "READY",
            Self::Alive => "ALIVE",
            Self::Busy => "BUSY",
            Self::Check => "CHECK",
            Self::Retry => "RETRY",
        }
    }
}

/// From the keeper to the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToHost {
    /// Release everything and exit.
    Stop,
}

impl Message for ToHost {
    const ALL: &'static [Self] = &[Self::Stop];

    fn word(self) -> &'static str {
        match self {
            Self::Stop => "STOP",
        }
    }
}

/// Sends one message as a single write.
pub fn send(mut output: impl Write, message: impl Message) -> std::io::Result<()> {
    output.write_all(format!("{}\n", message.word()).as_bytes())?;
    output.flush()
}

/// Reads messages from a pipe, ignoring everything it does not understand. Never keeps more than
/// one short line in memory. Reading waits for data, so give it its own thread.
pub struct Receiver<R, M> {
    input: BufReader<R>,
    message: PhantomData<M>,
}

impl<R: Read, M: Message> Receiver<R, M> {
    pub fn new(input: R) -> Self {
        Self {
            input: BufReader::new(input),
            message: PhantomData,
        }
    }

    /// Waits for the next known message. `Ok(None)` means the other side closed the pipe.
    /// Treat an error the same way, since Windows may report a closed pipe as one.
    pub fn next_message(&mut self) -> std::io::Result<Option<M>> {
        let mut line = Vec::with_capacity(MAX_LINE);
        let mut too_long = false;
        loop {
            let data = match self.input.fill_buf() {
                Ok(data) => data,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            if data.is_empty() {
                // A last line without its end may have been cut off, so it does not count.
                return Ok(None);
            }
            let end = data.iter().position(|byte| *byte == b'\n');
            let part = &data[..end.unwrap_or(data.len())];
            too_long |= line.len() + part.len() > MAX_LINE;
            if !too_long {
                line.extend_from_slice(part);
            }
            let used = part.len() + usize::from(end.is_some());
            self.input.consume(used);
            if end.is_some() {
                if let Some(message) = M::parse(&line).filter(|_| !too_long) {
                    return Ok(Some(message));
                }
                line.clear();
                too_long = false;
            }
        }
    }
}
