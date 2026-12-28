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
//! - Before starting any child process, clear inheritance on the standard input and output
//!   handles (`SetHandleInformation` with `HANDLE_FLAG_INHERIT`). They arrive inheritable, and a
//!   child that got them would hold the pipes open.
//! - Send `READY` once, within [`READY_WITHIN`] of starting, when it is able to do its job.
//! - From then on send `ALIVE` every [`ALIVE_EVERY`], or `BUSY` instead while a client is
//!   connected. Send them from the main loop, not a separate timer thread, so that a hang shows.
//! - A client whose version does not match never counts as connected, so it never causes `BUSY`.
//!   Otherwise a client waiting for the host to update would itself hold the update back.
//! - On `STOP`, or when standard input closes (the keeper is gone), release everything and exit
//!   within [`STOP_WITHIN`].
//!
//! # Rules for the keeper
//!
//! - Read the host's messages all the time on their own thread, or the host blocks when the pipe
//!   is full. Ignore messages left over from an earlier start.
//! - Detect that the host has ended by waiting on its process handle, not by the end of a pipe,
//!   which a leftover child can hold open. Never wait for the reader thread to finish.
//! - **Failed:** any exit the keeper did not ask for, whatever the exit code; no `READY` in time;
//!   no `ALIVE` or `BUSY` for [`SILENT_FOR`]. End a host that hangs or is not ready in time by
//!   force. That kill counts as failed, never as a clean stop.
//! - **Clean stop:** the keeper stops a host that has not failed, because the service is stopping
//!   or for an update. Send `STOP`, wait [`STOP_WITHIN`], then end it by force. It is clean either
//!   way. A clean stop clears the attempts, but does not prove the version.
//! - **Healthy:** still running [`HEALTHY_AFTER`] after `READY`. Only this proves a version.
//! - `BUSY` puts off update checks and installs, but never for more than [`BUSY_LIMIT`] on end.
//!   The host is busy from a `BUSY` until its next `ALIVE` or its end.
//! - `CHECK` and `RETRY` are acted on at once, or if the host is busy or a check is running,
//!   remembered until neither is so (or [`BUSY_LIMIT`] has passed). Remember only one, in memory:
//!   `RETRY` replaces `CHECK`, never the other way round.
//! - A message is only a hint about timing. It never carries a file, address or version.
//!
//! # The job object
//!
//! Each host start gets a new job object with both `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` and
//! `JOB_OBJECT_LIMIT_BREAKAWAY_OK`, set through `JOBOBJECT_EXTENDED_LIMIT_INFORMATION`. The keeper
//! holds the only handle, not inheritable, and assigns the host right after starting it.
//! - Kill on close ends the host and its children when the keeper dies, so there are never two.
//!   The keeper also closes the job once the host has ended, before the next start, so that no
//!   child outlives its host.
//! - Breakaway lets a child leave the job, but only if it is started with
//!   `CREATE_BREAKAWAY_FROM_JOB`. Do not use `JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK`, which would
//!   let every child leave.
//!
//! # How a later release can replace the keeper
//!
//! Not built yet, and needs nothing more from an installed keeper. Test it before it is needed.
//! 1. The host starts its own program as a helper, with a new argument and
//!    `CREATE_BREAKAWAY_FROM_JOB`. The helper is SYSTEM too, and outlives the service. If the host
//!    puts itself in a job of its own, that job must allow breakaway as well.
//! 2. The helper writes and flushes the new keeper to [`crate::layout::KEEPER_NEW_FILE`], and
//!    keeps a copy of the old one.
//! 3. It stops the service, which is a clean stop, waits for the keeper process to end, renames
//!    the new file over the old one, and starts the service. `state.json` stays as it is.
//! 4. If the new keeper does not start and stay running, it puts the old one back the same way.
//!
//! The service starts at boot, so a power cut at any point leaves one whole keeper that runs.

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
/// A ready host that sends neither for this long has hung. Never less than 20 seconds: released
/// hosts report every 10, and one report may come late.
pub const SILENT_FOR: Duration = Duration::from_secs(25);
/// A host that keeps running this long after `READY` is healthy, which clears its failures and
/// proves its version.
pub const HEALTHY_AFTER: Duration = Duration::from_secs(5 * 60);
/// How long the host has to exit after `STOP`.
pub const STOP_WITHIN: Duration = Duration::from_secs(10);
/// Failed starts in a row before the keeper goes back to the previous version, if there is one.
pub const MAX_FAILURES: u32 = 3;
/// Time between update checks. There is also one when the service starts.
pub const CHECK_EVERY: Duration = Duration::from_secs(60);
/// Time until the next check after one that failed.
pub const CHECK_RETRY: Duration = Duration::from_secs(60);
/// Time until a version that could not be installed several times is downloaded again.
pub const INSTALL_AGAIN: Duration = Duration::from_secs(15 * 60);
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
    /// For *Try again*: forget which version was rolled back
    /// ([`crate::state::State::allow_retry`]), save, then do the same as `Check`.
    ///
    /// So the latest release is downloaded and installed again even if it is the one that
    /// failed. It must still be newer than the running version, and a newer release than the
    /// failed one is taken instead. If it fails again it is rolled back again, and needs another
    /// `Retry`. With nothing rolled back it is just `Check`.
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
