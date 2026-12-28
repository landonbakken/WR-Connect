//! One try to connect, on a thread of its own. If the host is older than this client, it asks the
//! host to update itself, and waits until both have the same version. After a lost connection it
//! also tries again until the host is back.
//!
//! The rules are in [`follow`], which needs no clock and no network.

use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use wr_connect_net::{Connected, NotConnected, connect_through};
use wr_connect_protocol::handshake::{HostKey, Request, Status};
use wr_connect_update::source::CLIENT_SETUP_FILE;
use wr_connect_update::{VERSION, Version};

use crate::connect::{connect, find};
use crate::guest::{Guest, Why};

/// How long to wait for the host's update.
pub const GIVE_UP: Duration = Duration::from_secs(3 * 60);
/// How often to ask how it goes.
pub const ASK_EVERY: Duration = Duration::from_secs(3);
/// After *Try again* a host up to 0.1.6 can still tell of the failure before it for so long. A
/// version that fails again takes longer than this, because it is started several times.
pub const OLD_NEWS: Duration = Duration::from_secs(30);
/// After a lost connection the pause before a try begins at this, and doubles up to the other.
pub const FIRST_PAUSE: Duration = Duration::from_millis(500);
pub const LONGEST_PAUSE: Duration = Duration::from_secs(4);
/// After a lost connection the host can take this computer's old one for another computer, for up to
/// 10 seconds. Only after this long is it somebody else.
pub const OWN_SEAT: Duration = Duration::from_secs(15);
/// How often to look whether the user cancelled.
const LOOK: Duration = Duration::from_millis(50);

/// Asks for the version of the newest release. `None` if there is no usable answer. It may take
/// long.
pub type Newest = fn() -> Option<Version>;

#[derive(Debug, PartialEq, Eq)]
pub enum Trouble {
    Cancelled,
    NotConnected(NotConnected),
    /// The host is older and did not update.
    HostUpdate {
        /// In plain English.
        why: String,
        /// The host gave up on a version, so trying again needs [`Request::Retry`].
        gave_up: bool,
    },
    /// A guest cannot get to the host.
    Guest(Why),
}

impl From<NotConnected> for Trouble {
    fn from(why: NotConnected) -> Self {
        Self::NotConnected(why)
    }
}

/// What the user sees while the host is updated, or is reconnected to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Waiting {
    /// The host looks for the update, or installs it. With what it says about that.
    Updating(String),
    /// Somebody is connected to it.
    InUse,
    /// It does not answer, as while it starts again.
    Restarting,
    /// The connection was lost, and there is none again yet.
    Reconnecting,
}

impl Waiting {
    pub fn in_words(&self) -> &str {
        match self {
            Self::Updating(text) if text.is_empty() => "The host was asked to update itself.",
            Self::Updating(text) => text,
            Self::InUse => {
                "Another computer is connected to the host. It is not disconnected for this: the \
                 host updates itself once nobody is connected."
            }
            Self::Restarting => "Waiting for the host to start again.",
            Self::Reconnecting => "Connection lost. Reconnecting...",
        }
    }
}

/// Everything that [`follow`] needs.
pub trait Outside {
    type Connected;
    fn connect(&mut self, request: Request) -> Result<Self::Connected, NotConnected>;
    /// The version of the newest release, once it is known. The first call begins to ask.
    fn newest(&mut self) -> Option<Version>;
    /// Time since some fixed moment.
    fn now(&self) -> Duration;
    /// Returns early if the user cancels.
    fn pause(&mut self, time: Duration);
    fn cancelled(&self) -> bool;
    fn show(&mut self, waiting: Waiting);
}

/// An older host that was asked to update.
struct Older {
    version: Version,
    since: Duration,
    waiting: Waiting,
}

/// Connects, also after the host has updated itself. `first` is the first thing to ask of an older
/// host. With `lost`, after a lost connection, a host that does not answer is tried again until the
/// user cancels, and nothing is ever taken over.
pub fn follow<O: Outside>(
    outside: &mut O,
    ours: Version,
    first: Request,
    lost: bool,
) -> Result<O::Connected, Trouble> {
    let mut request = first;
    let mut older: Option<Older> = None;
    let mut pause = FIRST_PAUSE;
    let mut in_use_since = None;
    if lost {
        outside.show(Waiting::Reconnecting);
        outside.pause(pause);
    }
    loop {
        if outside.cancelled() {
            return Err(Trouble::Cancelled);
        }
        let result = outside.connect(request);
        if outside.cancelled() {
            // A connection that still came is closed at once.
            return Err(Trouble::Cancelled);
        }
        let now = outside.now();
        if !matches!(result, Err(NotConnected::InUse(_))) {
            in_use_since = None;
        }
        let waiting = match result {
            Ok(connected) => return Ok(connected),
            Err(NotConnected::OtherVersion {
                host,
                answer: Some(answer),
            }) => {
                let since = older.as_ref().map_or(now, |older| older.since);
                if let Some(newest) = outside.newest()
                    && newest < ours
                {
                    let why = format!(
                        "The host has version {host}. This computer has version {ours}, but the \
                         newest release is {newest}, so the host cannot update to the same \
                         version. Install the released version here with {CLIENT_SETUP_FILE}."
                    );
                    return Err(Trouble::HostUpdate {
                        why,
                        gave_up: false,
                    });
                }
                let retried = first == Request::Retry && now.saturating_sub(since) < OLD_NEWS;
                let waiting = match answer.status {
                    Some(Status::InUse) => Waiting::InUse,
                    Some(Status::Failed) if retried => Waiting::Updating(String::new()),
                    Some(status @ (Status::Failed | Status::UnknownRequest)) => {
                        return Err(Trouble::HostUpdate {
                            why: format!("The host still has version {host}. {}", answer.text),
                            gave_up: status == Status::Failed,
                        });
                    }
                    // A later version may have a new reason to wait, which its text explains.
                    Some(Status::Fine) | None => {
                        // Version 0.1.6 says so, but this does that by itself.
                        let text = answer.text.trim_end_matches(" Try again in a minute.");
                        Waiting::Updating(text.into())
                    }
                };
                // One that did update, but not far enough, has to be asked again.
                let asked = older.as_ref().is_none_or(|older| older.version == host);
                request = if asked {
                    Request::Status
                } else {
                    Request::Check
                };
                older = Some(Older {
                    version: host,
                    since,
                    waiting: waiting.clone(),
                });
                waiting
            }
            Err(
                why @ (NotConnected::Unreachable(_) | NotConnected::Busy | NotConnected::Failed(_)),
            ) => match &mut older {
                Some(older) => {
                    older.waiting = Waiting::Restarting;
                    Waiting::Restarting
                }
                None if lost => Waiting::Reconnecting,
                None => return Err(why.into()),
            },
            Err(NotConnected::InUse(_))
                if lost && now.saturating_sub(*in_use_since.get_or_insert(now)) < OWN_SEAT =>
            {
                Waiting::Reconnecting
            }
            // Including a host that is in use and has the same version by now, and one that is newer.
            Err(why) => return Err(why.into()),
        };
        if let Some(older) = &older
            && now.saturating_sub(older.since) >= GIVE_UP
        {
            return Err(Trouble::HostUpdate {
                why: too_long(older),
                gave_up: false,
            });
        }
        if waiting == Waiting::Reconnecting {
            pause = (pause * 2).min(LONGEST_PAUSE);
            outside.show(waiting);
            outside.pause(pause);
        } else {
            outside.show(waiting);
            outside.pause(ASK_EVERY);
        }
    }
}

fn too_long(older: &Older) -> String {
    let minutes = GIVE_UP.as_secs() / 60;
    let version = older.version;
    match &older.waiting {
        Waiting::Updating(text) => format!(
            "The host still has version {version} after {minutes} minutes. {text} It looks for \
             updates by itself, so try again in a few minutes. If that does not help, install the \
             newest version on the host by hand."
        ),
        Waiting::InUse => format!(
            "The host still has version {version}, because another computer is connected to it. It \
             updates itself once nobody is connected, so try again later."
        ),
        // Never an older host's.
        Waiting::Restarting | Waiting::Reconnecting => format!(
            "The host stopped answering while it updated itself from version {version}, and was \
             not back after {minutes} minutes. Try again in a few minutes."
        ),
    }
}

/// Why nothing can be done with a newer host. `trouble` is why this computer did not update.
pub fn too_old(host: Version, trouble: Option<&str>) -> String {
    let trouble = trouble.unwrap_or(
        "It found no update for itself. If another WR-Connect window is open here, close it.",
    );
    format!(
        "The host has the newer version {host}, and this computer still has {VERSION}. {trouble} \
         Try again, or install the newest {CLIENT_SETUP_FILE} by hand."
    )
}

/// How to get to the host.
pub enum Way {
    /// To this name or IP address, and port.
    Address(String, u16),
    /// Without Tailscale installed.
    Guest(Arc<Guest>),
}

impl From<(String, u16)> for Way {
    fn from((host, port): (String, u16)) -> Self {
        Self::Address(host, port)
    }
}

/// The real [`Outside`].
struct Real<W> {
    way: Way,
    key: Arc<HostKey>,
    /// Found once, because a name does not change while the host starts again.
    addresses: Vec<std::net::SocketAddr>,
    newest: Option<Newest>,
    answer: Option<Receiver<Version>>,
    released: Option<Version>,
    begin: Instant,
    cancelled: Arc<AtomicBool>,
    waiting: Arc<Mutex<Option<Waiting>>>,
    /// After a lost connection.
    lost: bool,
    /// The host of a guest has answered, but has another version.
    reached: bool,
    /// Why a guest need not try again.
    stopped: Option<Why>,
    wake: W,
}

impl<W: Fn() -> bool> Real<W> {
    /// Nothing that it says names 127.0.0.1, which would only confuse the user.
    fn through(&mut self, guest: &Guest, request: Request) -> Result<Connected, NotConnected> {
        let failed = |why: Why| NotConnected::Failed(why.to_string());
        let port = guest.ready(|| self.cancelled()).map_err(|why| {
            if why.is_final() || !(self.lost || self.reached) {
                self.stopped = Some(why);
            }
            failed(why)
        })?;
        let address = (Ipv4Addr::LOCALHOST, port).into();
        let result = connect_through(address, &self.key, request, |port| guest.tell(port));
        self.reached |= matches!(result, Err(NotConnected::OtherVersion { .. }));
        result.map_err(|why| match why {
            NotConnected::Unreachable(_) => failed(Why::Host),
            NotConnected::Failed(text) if text.contains("127.0.0.1") => failed(Why::Broken),
            why => why,
        })
    }
}

impl<W: Fn() -> bool> Outside for Real<W> {
    type Connected = Connected;

    fn connect(&mut self, request: Request) -> Result<Connected, NotConnected> {
        let (host, port) = match &self.way {
            Way::Address(host, port) => (host, *port),
            Way::Guest(guest) => {
                let guest = guest.clone();
                return self.through(&guest, request);
            }
        };
        if self.addresses.is_empty() {
            self.addresses = find(host, port);
            if self.cancelled() {
                return Err(NotConnected::Busy);
            }
        }
        connect(&self.addresses, &self.key, request)
    }

    fn newest(&mut self) -> Option<Version> {
        if let Some(ask) = self.newest.take() {
            let (tell, answer) = mpsc::channel();
            self.answer = Some(answer);
            thread::spawn(move || {
                if let Some(version) = ask() {
                    // An error means that nobody waits for it any more.
                    let _ = tell.send(version);
                }
            });
        }
        if let Some(version) = self.answer.as_ref().and_then(|it| it.try_recv().ok()) {
            self.released = Some(version);
        }
        self.released
    }

    fn now(&self) -> Duration {
        self.begin.elapsed()
    }

    fn pause(&mut self, time: Duration) {
        let end = Instant::now() + time;
        while !self.cancelled() && Instant::now() < end {
            thread::sleep(LOOK);
        }
    }

    fn cancelled(&self) -> bool {
        self.stopped.is_some() || self.cancelled.load(Ordering::Relaxed)
    }

    fn show(&mut self, waiting: Waiting) {
        let before = self
            .waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .replace(waiting.clone());
        if before != Some(waiting) {
            (self.wake)();
        }
    }
}

/// Finds the host and connects on a thread of its own, which wakes the window for each news.
/// Dropping it cancels.
pub struct Attempt {
    result: Receiver<Result<Connected, Trouble>>,
    waiting: Arc<Mutex<Option<Waiting>>>,
    cancelled: Arc<AtomicBool>,
}

impl Drop for Attempt {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

impl Attempt {
    /// It first waits for the thread of the one `before`, which may still be connected for a moment.
    pub fn start(
        way: impl Into<Way>,
        key: Arc<HostKey>,
        first: Request,
        newest: Option<Newest>,
        lost: bool,
        before: Option<JoinHandle<()>>,
        wake: impl Fn() -> bool + Send + 'static,
    ) -> (Self, JoinHandle<()>) {
        let (tell, result) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let waiting = Arc::default();
        let way = way.into();
        let attempt = Self {
            result,
            waiting: Arc::clone(&waiting),
            cancelled: cancelled.clone(),
        };
        let thread = thread::spawn(move || {
            if let Some(before) = before {
                // An error means that it is over too.
                let _ = before.join();
            }
            let mut real = Real {
                way,
                key,
                addresses: Vec::new(),
                newest,
                answer: None,
                released: None,
                begin: Instant::now(),
                cancelled,
                waiting,
                lost,
                reached: false,
                stopped: None,
                wake,
            };
            let result = follow(&mut real, VERSION, first, lost);
            let result = match real.stopped {
                Some(why) => Err(Trouble::Guest(why)),
                None => result,
            };
            // If nobody wants it any more, this says goodbye to the host.
            if tell.send(result).is_ok() {
                (real.wake)();
            }
        });
        (attempt, thread)
    }

    /// The result, if it is there within this time.
    pub fn result(&self, time: Duration) -> Option<Result<Connected, Trouble>> {
        let result = match time.is_zero() {
            true => self.result.try_recv().map_err(|e| e == TryRecvError::Empty),
            false => {
                let result = self.result.recv_timeout(time);
                result.map_err(|e| e == RecvTimeoutError::Timeout)
            }
        };
        match result {
            Ok(result) => Some(result),
            Err(true) => None,
            Err(false) => {
                let why = NotConnected::Failed("Connecting stopped working.".into());
                Some(Err(why.into()))
            }
        }
    }

    /// What it waits for, if the host is being updated or reconnected to.
    pub fn waiting(&self) -> Option<Waiting> {
        let waiting = self.waiting.lock();
        waiting.unwrap_or_else(PoisonError::into_inner).clone()
    }
}
