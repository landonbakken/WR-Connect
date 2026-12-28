//! Runs `wr-connect-guest.exe`, which takes a guest to the host without Tailscale installed, and
//! talks with it in lines of JSON: see `guest/README.md`. It passes packets on between a port of
//! 127.0.0.1 and the host, and runs only for a host that was saved from an invite.
//!
//! What it says is checked like anything from outside.

use std::fmt;
use std::io::{BufRead, BufReader, Read};
use std::net::SocketAddrV4;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;
use wr_connect_update::layout::GUEST_FILE;
use wr_connect_update::source::CLIENT_SETUP_FILE;
use zeroize::Zeroizing;

use crate::invite::AuthKey;
use crate::tailscale::Route;

#[cfg(windows)]
#[path = "guest/windows.rs"]
mod system;
#[cfg(not(windows))]
#[path = "guest/other.rs"]
mod system;

use system::Program;

pub const PROGRAM: &str = GUEST_FILE;
/// Beside the settings. The program makes it, private to this user, and keeps what Tailscale needs to
/// know this computer again. Uninstalling deletes it, and the `.lock` file beside it.
pub const FOLDER: &str = "guest";

/// It gives up by itself after about 2 minutes at most.
const PATIENCE: Duration = Duration::from_secs(150);
/// How often to look whether the user cancelled.
const LOOK: Duration = Duration::from_millis(50);
/// Many times more than any line needs.
const MAX_LINE: u64 = 1024;

/// Why there is no way to the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// The invite was used, has expired or was withdrawn.
    Key,
    Removed,
    Approval,
    Network,
    Host,
    Time,
    /// Another window of this program has it.
    Open,
    Missing,
    /// It ended, or does not work as it should.
    Broken,
}

impl Why {
    /// Trying again does not help until somebody does something.
    pub fn is_final(self) -> bool {
        !matches!(self, Self::Network | Self::Host | Self::Time | Self::Broken)
    }

    pub fn needs_invite(self) -> bool {
        matches!(self, Self::Key | Self::Removed)
    }

    fn from_code(code: &str) -> Self {
        match code {
            "key" => Self::Key,
            "removed" => Self::Removed,
            "approval" => Self::Approval,
            "network" => Self::Network,
            "host" => Self::Host,
            "time" => Self::Time,
            // "input", "internal" and whatever else, like an end without a reason.
            _ => Self::Broken,
        }
    }
}

impl fmt::Display for Why {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Self::Key => "This invite was used already or has expired. Ask for a new one.",
            Self::Removed => "This computer was removed by the host's owner. Ask for a new invite.",
            Self::Approval => {
                "The host's owner must approve this computer in Tailscale first. Then try again."
            }
            Self::Network => "There is no internet connection, or this network blocks Tailscale.",
            Self::Host => "The host does not answer. Ask its owner whether it is on.",
            Self::Time => "Connecting took too long. Try again.",
            Self::Open => "Another WR-Connect window is connected. Close it first.",
            Self::Missing => {
                return write!(
                    f,
                    "A part of WR-Connect is missing. Install it again with {CLIENT_SETUP_FILE}."
                );
            }
            Self::Broken => "A part of WR-Connect stopped working. Try again.",
        })
    }
}

/// The way of a guest to one host. The program is started when it is needed, and again after it ended.
/// Dropping this ends it.
pub struct Guest {
    program: PathBuf,
    folder: PathBuf,
    host: SocketAddrV4,
    /// Until the host was reached with it. It may not have been needed before.
    auth: Mutex<Option<Arc<AuthKey>>>,
    joined: AtomicBool,
    slot: Mutex<Slot>,
}

#[derive(Default)]
struct Slot {
    run: Option<Run>,
    /// It is not started any more.
    over: bool,
}

struct Run {
    program: Program,
    heard: Arc<Heard>,
}

impl Guest {
    /// `program` is its full path, and `folder` is where this user's settings are. The key is only for
    /// the first time.
    pub fn new(
        program: PathBuf,
        folder: &Path,
        host: SocketAddrV4,
        auth: Option<Arc<AuthKey>>,
    ) -> Self {
        Self {
            program,
            folder: folder.join(FOLDER),
            host,
            auth: Mutex::new(auth),
            joined: AtomicBool::new(false),
            slot: Mutex::default(),
        }
    }

    /// Whether this computer has joined, so that it needs no invite from now on.
    pub fn joined(&self) -> bool {
        self.joined.load(Ordering::Relaxed)
    }

    /// The port of 127.0.0.1 that leads to the host. Starts the program if it does not run, and waits
    /// for it, which can take minutes.
    pub fn ready(&self, cancelled: impl Fn() -> bool) -> Result<u16, Why> {
        let heard = {
            let mut slot = lock(&self.slot);
            if slot.over {
                return Err(Why::Broken);
            }
            match &slot.run {
                Some(run) if !matches!(lock(&run.heard.now).state, State::Failed(_)) => {
                    run.heard.clone()
                }
                _ => {
                    // The old one must be gone first.
                    slot.run = None;
                    let run = self.start()?;
                    slot.run.insert(run).heard.clone()
                }
            }
        };
        let end = Instant::now() + PATIENCE;
        let mut now = lock(&heard.now);
        let result = loop {
            match now.state {
                State::Ready(port) => break Ok(port),
                State::Failed(why) => break Err(why),
                State::Joining if cancelled() => return Err(Why::Time),
                State::Joining if Instant::now() >= end => {
                    // The next try starts another one.
                    now.state = State::Failed(Why::Time);
                }
                State::Joining => {
                    let waited = heard.news.wait_timeout(now, LOOK);
                    now = waited.unwrap_or_else(PoisonError::into_inner).0;
                }
            }
        };
        // The last two come only after joining.
        if matches!(result, Ok(_) | Err(Why::Host | Why::Approval)) {
            self.joined.store(true, Ordering::Relaxed);
        }
        drop(now);
        match result {
            Ok(_) => *lock(&self.auth) = None,
            // Another window may try now.
            Err(_) => lock(&self.slot).run = None,
        }
        result
    }

    fn start(&self) -> Result<Run, Why> {
        let auth = lock(&self.auth).clone();
        let first = first_line(&self.folder, self.host, auth.as_deref()).ok_or(Why::Broken)?;
        let (mut program, output) = Program::start(&self.program, &self.folder)?;
        let heard = Arc::<Heard>::default();
        thread::spawn({
            let heard = heard.clone();
            move || listen(output, &heard)
        });
        // If it has ended already, listening says so.
        let _ = program.say(first.as_bytes());
        Ok(Run { program, heard })
    }

    /// Says from which port of 127.0.0.1 the next connection comes.
    pub fn tell(&self, port: u16) -> Result<(), String> {
        let mut slot = lock(&self.slot);
        let run = slot.run.as_mut().filter(|_| port > 0);
        run.and_then(|run| {
            run.program
                .say(format!("{{\"client\":{port}}}\n").as_bytes())
                .ok()
        })
        .ok_or_else(|| Why::Broken.to_string())
    }

    /// Whether packets go straight to the host, now and whenever that changes.
    pub fn routes(&self) -> Receiver<Option<Route>> {
        let (tell, told) = mpsc::channel();
        if let Some(run) = &lock(&self.slot).run {
            let mut now = lock(&run.heard.now);
            // An error is not possible: the receiver is here.
            let _ = tell.send(now.route);
            now.watchers.push(tell);
        }
        told
    }

    /// Ends the program for good, and waits until its file is no longer in use.
    pub fn end(&self) {
        let mut slot = lock(&self.slot);
        slot.over = true;
        slot.run = None;
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `None` if the folder's name is not Unicode.
fn first_line(
    folder: &Path,
    host: SocketAddrV4,
    auth: Option<&AuthKey>,
) -> Option<Zeroizing<String>> {
    let folder = Value::from(folder.to_str()?).to_string();
    let (ip, port) = (host.ip(), host.port());
    let start = format!("{{\"folder\":{folder},\"host\":\"{ip}\",\"port\":{port}");
    let auth = auth.map_or("", AuthKey::as_str);
    // Large enough at once, because growing would leave a copy of the key behind.
    let mut line = Zeroizing::new(String::with_capacity(start.len() + auth.len() + 20));
    line.push_str(&start);
    if !auth.is_empty() {
        // It has nothing that JSON would write in another way.
        line.push_str(",\"auth_key\":\"");
        line.push_str(auth);
        line.push('"');
    }
    line.push_str("}\n");
    Some(line)
}

/// What the program has said.
#[derive(Default)]
struct Heard {
    now: Mutex<Now>,
    news: Condvar,
}

#[derive(Default)]
struct Now {
    state: State,
    route: Option<Route>,
    watchers: Vec<Sender<Option<Route>>>,
}

#[derive(Clone, Copy, Default)]
enum State {
    #[default]
    Joining,
    Ready(u16),
    Failed(Why),
}

enum Said {
    State(State),
    Route(Route),
}

/// Takes what it says until it ends, or says something that makes no sense.
fn listen(output: impl Read, heard: &Heard) {
    let mut lines = BufReader::new(output);
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = (&mut lines).take(MAX_LINE).read_until(b'\n', &mut line);
        let said = match read {
            Ok(_) if line.ends_with(b"\n") => read_line(&line),
            _ => None,
        };
        if !heard.take(said) {
            return;
        }
    }
}

fn read_line(line: &[u8]) -> Option<Said> {
    let said: Value = serde_json::from_slice(line).ok()?;
    if let Some(route) = said.get("route") {
        return Some(Said::Route(match route.as_str()? {
            "direct" => Route::Direct,
            "relayed" => Route::Relayed,
            _ => return None,
        }));
    }
    Some(Said::State(match said["state"].as_str()? {
        "joining" => State::Joining,
        "ready" => {
            let port = u16::try_from(said["port"].as_u64()?).ok()?;
            State::Ready(Some(port).filter(|port| *port > 0)?)
        }
        "failed" => State::Failed(Why::from_code(said["why"].as_str()?)),
        _ => return None,
    }))
}

impl Heard {
    /// False if nothing more is to be heard. `None` is the end, or nonsense.
    fn take(&self, said: Option<Said>) -> bool {
        let mut now = lock(&self.now);
        let route = match (said, now.state) {
            (Some(Said::Route(route)), State::Ready(_)) => Some(route),
            (Some(Said::State(State::Joining)), State::Joining) => None,
            (Some(Said::State(state @ State::Ready(_))), State::Joining) => {
                now.state = state;
                None
            }
            (Some(Said::State(state @ State::Failed(_))), State::Joining | State::Ready(_)) => {
                now.state = state;
                None
            }
            // It has said why before.
            (_, State::Failed(_)) => None,
            _ => {
                now.state = State::Failed(Why::Broken);
                None
            }
        };
        if route != now.route {
            now.route = route;
            now.watchers.retain(|tell| tell.send(route).is_ok());
        }
        self.news.notify_all();
        !matches!(now.state, State::Failed(_))
    }
}
