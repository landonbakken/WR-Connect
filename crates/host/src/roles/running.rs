//! The running network, agent and helper roles, as main holds them. Nothing here ever waits on main's
//! thread: starting, ending, writing and reading each have threads of their own.

use std::io::{self, Read, Write};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::thread::{Builder, JoinHandle, sleep};
use std::time::{Duration, Instant};

use wr_connect_protocol::framing::Message;
use wr_connect_update::Outcome;
use wr_connect_winproc::{Child, Process};

use super::leftovers;
use super::log::Log;
use super::main_loop::{Action, Event};
use super::start::{self, Agent, LinkWords, Mode};
use super::watch::SharedKey;
use crate::link::messages::{MainToAgent, MainToHelper, MainToNetwork};
use crate::link::{Receiver, Sender, pipes};

/// Messages that may wait for a role. More means that it does not read them.
const WAITING: usize = 1024;
/// Packets of sound that may wait for the network process, 100 ms. More are thrown away.
const SOUND_WAITS: usize = 10;
/// How long a new agent or helper has to open its pipes. Less than main waits for its first message.
const CONNECT_WITHIN: Duration = Duration::from_secs(10);
/// How long a process may take to end after its pipe was closed, before the log says that it did
/// not.
const EXIT_WITHIN: Duration = Duration::from_secs(1);
/// The exit code (`DBG_TERMINATE_PROCESS`) of a program that Windows ends at sign-out.
const SIGNED_OUT: u32 = 0x4001_0004;

/// Why a role is not started while its last process is there. Another one would hang as well.
const STUCK: &str = "Windows cannot end the last one. If this stays so, restart the PC.";

/// The program that each role is, which differ only in tests.
#[derive(Clone)]
pub struct Programs {
    pub network: PathBuf,
    pub agent: PathBuf,
    pub helper: PathBuf,
}

pub struct Roles {
    network: Role<SocketAddr, MainToNetwork>,
    agent: Role<u32, MainToAgent>,
    helper: Role<u32, MainToHelper>,
    /// Each packet of sound that waits for the network process has a copy.
    sound: Arc<()>,
}

impl Roles {
    pub fn new(
        mode: Mode,
        programs: Programs,
        key: SharedKey,
        tell: &SyncSender<Event>,
        log: Log,
    ) -> io::Result<Self> {
        let Programs {
            network,
            agent,
            helper,
        } = programs;
        let start_network = move |address| {
            // Main gives no address before there is a key.
            let key = key.get().ok_or("There is no host key.")?;
            let (child, input, output) = start::network(&network, mode)?;
            let mut to = Sender::<_, MainToNetwork>::new(input);
            // Only here, so that the key never waits in a queue. A new pipe has room for it.
            let key = key.to_text().parse()?;
            let link = to
                .send(&MainToNetwork::Start { address, key })
                .map_err(|e| format!("Could not tell it the address: {e}"))
                .map(|()| (to, Receiver::new(output)));
            Ok((child, link))
        };
        let versions = agent.ancestors().nth(2).map(PathBuf::from);
        // At once, even if nobody is at the screen yet: their files are in the keeper's way.
        let end_leftovers = move || {
            if mode == Mode::Installed
                && let Some(versions) = versions
            {
                let count = leftovers::end_agents(&versions);
                if count > 0 {
                    log.write(format!(
                        "Ended {count} session agent(s) of an earlier start."
                    ));
                }
            }
        };
        let start_agent = move |session| {
            let waiting = pipes::Waiting::new()?;
            let words = LinkWords {
                pipe: waiting.name().into(),
                main: std::process::id(),
            };
            let agent = Agent::start(&agent, mode, session, &words)?;
            let link = waiting.accept(&agent, CONNECT_WITHIN);
            Ok((agent, link))
        };
        let start_helper = move |session| {
            let user = mode.user(session)?.ok_or("Nobody is signed in.")?;
            let waiting = pipes::Waiting::for_user(&user)?;
            let words = LinkWords {
                pipe: waiting.name().into(),
                main: std::process::id(),
            };
            let helper = start::helper(&helper, mode, &user, &words)?;
            let link = waiting.accept_helper(helper.process(), CONNECT_WITHIN);
            Ok((helper, link))
        };
        Ok(Self {
            network: Role::new(
                tell,
                || {},
                start_network,
                |run, message| Event::Network { run, message },
            )?,
            agent: Role::new(tell, end_leftovers, start_agent, |run, message| {
                Event::Agent { run, message }
            })?,
            helper: Role::new(
                tell,
                || {},
                start_helper,
                |run, message| Event::Helper { run, message },
            )?,
            sound: Arc::default(),
        })
    }

    /// Does one of the actions that are about a role. Returns what came of it at once.
    pub fn perform(&mut self, action: Action) -> Option<Event> {
        match action {
            Action::StartNetwork { run, address } => self.network.start(run, address),
            Action::StartAgent { run, session } => self.agent.start(run, session),
            Action::StartHelper { run, session } => self.helper.start(run, session),
            Action::ToNetwork(message @ MainToNetwork::Sound(_)) => {
                if Arc::strong_count(&self.sound) <= SOUND_WAITS {
                    return self.network.send((message, Some(self.sound.clone())));
                }
            }
            Action::ToNetwork(message) => return self.network.send((message, None)),
            Action::ToAgent(message) => return self.agent.send((message, None)),
            Action::ToHelper(message) => return self.helper.send((message, None)),
            Action::Kill { run } => {
                self.network.kill(run);
                self.agent.kill(run);
                self.helper.kill(run);
            }
            Action::Keeper(_) | Action::Log(_) | Action::Exit => {}
        }
        None
    }

    /// Waits until every process is gone, or `limit` has passed.
    pub fn finish(self, limit: Duration) {
        let threads = vec![self.network.thread, self.agent.thread, self.helper.thread];
        // Each thread ends after its last order.
        drop((self.network.orders, self.agent.orders, self.helper.orders));
        wait_for(threads, limit);
    }
}

pub fn wait_for(threads: Vec<JoinHandle<()>>, limit: Duration) {
    let end = Instant::now() + limit;
    while !threads.iter().all(JoinHandle::is_finished) && Instant::now() < end {
        sleep(Duration::from_millis(5));
    }
}

/// A process that main has started.
trait Running {
    fn process(&self) -> &Process;
    fn end(self);
}

impl Running for Child {
    fn process(&self) -> &Process {
        self.process()
    }
    fn end(self) {
        self.end();
    }
}

impl Running for Agent {
    fn process(&self) -> &Process {
        self.process()
    }
    fn end(self) {
        self.end();
    }
}

/// A new process, and its pipes if it opened them.
type Started<C, W, M, R, N> = (C, Outcome<(Sender<W, M>, Receiver<R, N>)>);

/// A message, and what is dropped once it is written.
type Waiting<M> = (M, Option<Arc<()>>);

enum Order<P, M> {
    Start {
        run: u32,
        place: P,
        messages: mpsc::Receiver<Waiting<M>>,
    },
    Kill {
        run: u32,
    },
}

/// One role. Its thread follows the orders one after the other, so there are never two processes.
struct Role<P, M> {
    orders: mpsc::Sender<Order<P, M>>,
    thread: JoinHandle<()>,
    /// The newest process, and the messages to it.
    newest: Option<(u32, SyncSender<Waiting<M>>)>,
}

impl<P: Send + 'static, M: Message + Send + 'static> Role<P, M> {
    fn new<C, W, R, N>(
        tell: &SyncSender<Event>,
        first: impl FnOnce() + Send + 'static,
        mut start: impl FnMut(P) -> Outcome<Started<C, W, M, R, N>> + Send + 'static,
        event: fn(u32, N) -> Event,
    ) -> io::Result<Self>
    where
        C: Running,
        W: Write + Send + 'static,
        R: Read + Send + 'static,
        N: Message + 'static,
    {
        let (orders, ordered) = mpsc::channel();
        let tell = tell.clone();
        let thread = Builder::new().spawn(move || {
            first();
            let mut current: Option<(u32, C)> = None;
            // One that was ended but is still there, for example because it hangs in a driver.
            let mut stuck: Option<Process> = None;
            for order in ordered {
                match order {
                    Order::Start {
                        run,
                        place,
                        messages,
                    } => {
                        stuck.take_if(|old| old.wait(Some(Duration::ZERO)).is_some());
                        let started = if stuck.is_some() {
                            Err(STUCK.into())
                        } else {
                            start(place)
                        };
                        let started = started.and_then(|(child, link)| {
                            let process = child.process().clone();
                            // Also without a link, so that `Kill` ends it.
                            current = Some((run, child));
                            let (to, from) = link?;
                            talk(run, process, to, messages, from, &tell, event)
                                .map_err(|e| format!("Could not start a thread: {e}."))
                        });
                        if let Err(why) = started {
                            let _ = tell.send(Event::Ended { run, why });
                        }
                    }
                    Order::Kill { run } => {
                        if let Some((_, child)) = current.take_if(|(current, _)| *current == run) {
                            let process = child.process().clone();
                            child.end();
                            // The next start finds out whether it is gone.
                            stuck = Some(process);
                        }
                    }
                }
            }
            if let Some((_, child)) = current {
                child.end();
            }
        })?;
        Ok(Self {
            orders,
            thread,
            newest: None,
        })
    }

    fn start(&mut self, run: u32, place: P) {
        let (sender, messages) = mpsc::sync_channel(WAITING);
        self.newest = Some((run, sender));
        // The thread ends only when the orders do.
        let _ = self.orders.send(Order::Start {
            run,
            place,
            messages,
        });
    }

    fn send(&mut self, message: Waiting<M>) -> Option<Event> {
        let (run, messages) = self.newest.as_ref()?;
        match messages.try_send(message) {
            Err(TrySendError::Full(_)) => Some(Event::Ended {
                run: *run,
                why: "It does not read its messages.".into(),
            }),
            // It has ended, and its reader says so.
            Ok(()) | Err(TrySendError::Disconnected(_)) => None,
        }
    }

    fn kill(&mut self, run: u32) {
        self.newest.take_if(|(newest, _)| *newest == run);
        let _ = self.orders.send(Order::Kill { run });
    }
}

/// Starts the threads that write to and read from a process. Both end when it does.
fn talk<W, M, R, N>(
    run: u32,
    process: Process,
    mut to: Sender<W, M>,
    messages: mpsc::Receiver<Waiting<M>>,
    mut from: Receiver<R, N>,
    tell: &SyncSender<Event>,
    event: fn(u32, N) -> Event,
) -> io::Result<()>
where
    W: Write + Send + 'static,
    M: Message + Send + 'static,
    R: Read + Send + 'static,
    N: Message + 'static,
{
    let (writes, tells) = (process.clone(), tell.clone());
    Builder::new().spawn(move || {
        for (message, _waits) in messages {
            if let Err(e) = to.send(&message) {
                let _ = tells.send(ended(run, &writes, &e.to_string()));
                return;
            }
        }
    })?;
    let tell = tell.clone();
    Builder::new().spawn(move || {
        let last = loop {
            match from.next_message() {
                Ok(Some(message)) => {
                    if tell.send(event(run, message)).is_err() {
                        return;
                    }
                }
                Ok(None) => break ended(run, &process, "It closed its pipe."),
                Err(e) => break ended(run, &process, &format!("What it said was wrong: {e}")),
            }
        };
        let _ = tell.send(last);
    })?;
    Ok(())
}

/// What to tell main about a process whose pipe no longer works.
fn ended(run: u32, process: &Process, otherwise: &str) -> Event {
    let why = match process.wait(Some(EXIT_WITHIN)) {
        Some(SIGNED_OUT) => return Event::SignedOut { run },
        Some(code) => format!("It ended with code {code:#x}."),
        None => otherwise.into(),
    };
    Event::Ended { run, why }
}
