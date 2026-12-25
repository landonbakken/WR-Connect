//! The supervisor's connection to the real PC.

use super::child::{Child, start_host};
use crate::log::Log;
use crate::supervisor::{Event, World};
use crate::update::{self, Fetch, Verify};
use std::fs::File;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread::Builder;
use std::time::Duration;
use windows::Win32::System::WindowsProgramming::QueryUnbiasedInterruptTime;
use wr_connect_update::Outcome;
use wr_connect_update::contract::{self, ToHost, send};
use wr_connect_update::layout::Layout;
use wr_connect_update::state::State;

/// Lets another thread stop the supervisor.
#[derive(Clone)]
pub struct Stopper {
    stopping: Arc<AtomicBool>,
    /// `None` only wakes the supervisor.
    events: SyncSender<Option<Event>>,
}

impl Stopper {
    /// Never waits.
    pub fn stop(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        // If the queue is full, the supervisor is awake anyway.
        let _ = self.events.try_send(None);
    }

    pub fn stopping(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }
}

pub struct Windows {
    layout: Layout,
    log: Log,
    fetch: Arc<dyn Fetch>,
    verify: Verify,
    host: Option<(Child, File)>,
    stopper: Stopper,
    events: Receiver<Option<Event>>,
}

impl Windows {
    pub fn new(layout: Layout, log: Log, fetch: Arc<dyn Fetch>, verify: Verify) -> Self {
        // When it is full, the threads that fill it wait, and in the end so does the host.
        let (sender, events) = sync_channel(100);
        Self {
            layout,
            log,
            fetch,
            verify,
            host: None,
            stopper: Stopper {
                stopping: Arc::default(),
                events: sender,
            },
            events,
        }
    }

    pub fn stopper(&self) -> Stopper {
        self.stopper.clone()
    }

    fn try_start_host(&mut self, start: u64, exe: &Path) -> Outcome<()> {
        let (child, input, output) = start_host(exe)?;
        let process = child.process().clone();
        // Neither thread is ever waited for. The first can outlive the host if a program that
        // left the job still holds the pipe.
        let events = self.stopper.events.clone();
        let reader = Builder::new().spawn(move || {
            let mut messages = contract::Receiver::new(output);
            while let Ok(Some(message)) = messages.next_message() {
                if events
                    .send(Some(Event::Message { start, message }))
                    .is_err()
                {
                    return;
                }
            }
        });
        let events = self.stopper.events.clone();
        let waiter = Builder::new().spawn(move || {
            if let Some(code) = process.wait(None) {
                let _ = events.send(Some(Event::Ended { start, code }));
            }
        });
        reader.and(waiter).map_err(|e| e.to_string())?;
        self.host = Some((child, input));
        Ok(())
    }
}

impl World for Windows {
    fn now(&self) -> Duration {
        let mut time = 0;
        // Counts in units of 100 nanoseconds.
        // SAFETY: valid out pointer. It cannot fail with one.
        let _ = unsafe { QueryUnbiasedInterruptTime(&mut time) };
        Duration::from_nanos(time.saturating_mul(100))
    }

    fn wait(&mut self, limit: Duration) -> Option<Event> {
        self.events.recv_timeout(limit).ok().flatten()
    }

    fn stopping(&self) -> bool {
        self.stopper.stopping()
    }

    fn start_host(&mut self, start: u64, exe: &Path) -> Outcome<()> {
        self.end_host();
        self.try_start_host(start, exe)
    }

    fn ask_to_stop(&mut self) {
        if let Some((_, input)) = &mut self.host {
            // Fails only if the host has already ended.
            let _ = send(input, ToHost::Stop);
        }
    }

    fn end_host(&mut self) {
        if let Some((child, _)) = self.host.take() {
            child.end();
        }
    }

    fn start_check(&mut self, state: Option<State>) {
        let (layout, fetch, verify) = (self.layout.clone(), self.fetch.clone(), self.verify);
        let events = self.stopper.events.clone();
        let result = Builder::new().spawn(move || {
            let result = update::check(&layout, &*fetch, verify, state.as_ref());
            let _ = events.send(Some(Event::Checked(result)));
        });
        if let Err(e) = result {
            // Room is made by the supervisor itself, so this must not wait. If the queue is
            // full, the thread that could not start is the smaller problem.
            let why = format!("The check could not be started: {e}.");
            let _ = self.stopper.events.try_send(Some(Event::Checked(Err(why))));
        }
    }

    fn log(&mut self, text: &str) {
        self.log.write(text);
    }
}
