//! Main: the host as the keeper runs it, as [`wr_connect_update::contract`] describes, or as a
//! developer runs it with `console`. Nothing but the keeper's words may be written to its output.
//!
//! The loop here only asks [`MainLoop`] what to do and hands it on. It never waits for a role, the
//! network, a file, the firewall or the log: each has a thread of its own. So whatever goes wrong
//! with them, the keeper hears that this version works.

use std::cell::Cell;
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::Builder;
use std::time::{Duration, Instant};

use wr_connect_update::contract::{Receiver, ToHost, send};

use crate::roles::log::Log;
use crate::roles::main_loop::{Action, Event, MainLoop, TICK_EVERY};
use crate::roles::running::{Programs, Roles, wait_for};
use crate::roles::watch::{self, Home, SharedKey};

/// Events that may wait. When they are full, whoever has more waits.
const EVENTS: usize = 256;
/// How long the roles have to be gone at the end. With the time that they had to leave by
/// themselves, it is less than the keeper gives main.
const GONE_WITHIN: Duration = Duration::from_secs(4);

/// How long the last lines of the log may take.
pub const LOG_WITHIN: Duration = Duration::from_secs(1);

/// What the roles are.
pub struct Setup {
    pub programs: Programs,
    pub home: Home,
}

/// Makes a panic on any thread end the whole program at once, with `end`. Otherwise only that thread
/// would end, and main would go on telling the keeper that all is well. `write` gets a line for the
/// log first.
pub fn end_on_panic(write: fn(&str), end: fn() -> !) {
    std::panic::set_hook(Box::new(move |info| {
        if CONTAINED.get() {
            return;
        }
        // Not the message, which can repeat what the program was working on.
        let place = info.location().map(ToString::to_string).unwrap_or_default();
        let line = format!("The host ends, because of a mistake in it at {place}.");
        // On a thread of its own, because a disk that hangs must not prevent the end.
        if let Ok(writing) = Builder::new().spawn(move || write(&line)) {
            wait_for(vec![writing], LOG_WITHIN);
        }
        end()
    }));
}

thread_local! {
    static CONTAINED: Cell<bool> = const { Cell::new(false) };
}

/// Does work that the host can do without. `None` if it panics, which then does not end the program.
/// Do not start threads in it.
pub fn contained<T>(work: impl FnOnce() -> T) -> Option<T> {
    CONTAINED.set(true);
    let result = catch_unwind(AssertUnwindSafe(work));
    CONTAINED.set(false);
    result.ok()
}

/// Runs until `STOP` arrives or `input` closes. An error means that the output could no longer be
/// written, so the keeper is gone. Without a `setup` there are no roles: it only answers the
/// keeper.
pub fn run(
    setup: Option<Setup>,
    input: impl Read + Send + 'static,
    mut output: impl Write,
    log: &Log,
) -> io::Result<()> {
    let (tell, events) = mpsc::sync_channel(EVENTS);
    let stop = tell.clone();
    // Never joined: it may still be waiting for input when the program ends.
    Builder::new().spawn(move || {
        // `STOP`, a closed pipe and a read error all mean the same, and anything else is
        // ignored by the receiver.
        let _ = Receiver::<_, ToHost>::new(input).next_message();
        let _ = stop.send(Event::Stop);
    })?;
    let mode = setup.as_ref().map(|setup| setup.home.mode());
    let mut roles = None;
    if let Some(setup) = setup {
        let key = SharedKey::default();
        roles = Some(Roles::new(
            setup.home.mode(),
            setup.programs,
            key.clone(),
            &tell,
            log.clone(),
        )?);
        watch::start(setup.home, key, tell.clone(), log.clone())?;
    }

    let mut main = MainLoop::new(Instant::now());
    let mut result = Ok(());
    let mut waiting = VecDeque::new();
    let mut tick_at = Instant::now();
    loop {
        let now = Instant::now();
        if now >= tick_at {
            // Even if a role never stops talking.
            tick_at = now + TICK_EVERY;
            waiting.push_back(Event::Tick);
            waiting.extend(mode.map(|mode| Event::Console(mode.session())));
        }
        let event = match waiting.pop_front() {
            Some(event) => event,
            None => match events.recv_timeout(tick_at.saturating_duration_since(now)) {
                Ok(event) => event,
                // It cannot be disconnected, because `tell` is here.
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => continue,
            },
        };
        for action in main.handle(event, Instant::now()) {
            match action {
                Action::Keeper(word) => {
                    if result.is_ok() {
                        result = send(&mut output, word);
                        if result.is_err() {
                            waiting.push_back(Event::Stop);
                        }
                    }
                }
                Action::Log(text) => log.write(text),
                Action::Exit => {
                    // Nobody has to wait for main to listen any more.
                    drop(events);
                    if let Some(roles) = roles {
                        roles.finish(GONE_WITHIN);
                    }
                    return result;
                }
                action => {
                    waiting.extend(roles.as_mut().and_then(|roles| roles.perform(action)));
                }
            }
        }
    }
}
