//! Looks after what the network role needs: the key, the settings, the address and the firewall
//! rule. Also looks whether somebody is signed in, for the user helper. Each has a problem of its
//! own that is logged once, and tried again until it works.
//!
//! All of it is on threads of its own, because every question to Windows can take long.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, OnceLock};
use std::thread::{Builder, sleep};
use std::time::Duration;

use wr_connect_protocol::handshake::HostKey;
use wr_connect_update::Outcome;
use wr_connect_update::layout::Layout;
use wr_connect_update::state::{Failure, MAX_STATE_BYTES, State};
use wr_connect_update::status::{CheckResult, DOWNLOAD_FILE, KEEPER_LOG_FILE, plain};

use super::log::{Log, Once};
use super::main_loop::{Event, KeeperNews};
use super::start::Mode;
use crate::config::Config;
use crate::firewall::Rule;
use crate::run::contained;
use crate::{address, config, firewall, key};

/// How often the settings and the address are looked at.
const LOOK_EVERY: Duration = Duration::from_secs(3);
/// How often the firewall rule is looked at, and how soon again if that failed.
const FIREWALL_EVERY: Duration = Duration::from_secs(10 * 60);
const FIREWALL_AGAIN: Duration = Duration::from_secs(60);
/// How often to look whether somebody is signed in.
const USER_EVERY: Duration = Duration::from_secs(1);
/// How much of the end of the keeper's log is read. More than its longest lines.
const LOG_END: u64 = 16 * 1024;
/// Only the owner of the file, which is whoever runs `console`.
const OWNER_ONLY: &str = "D:P(A;;FA;;;OW)";

/// Where the key and the settings are.
pub enum Home {
    /// In the data folder. Asks Windows for it, and can fail.
    Installed(fn() -> Outcome<Layout>),
    /// In a developer's folder. Then the host listens on this PC only, and leaves the firewall
    /// alone. `input` is whether the client's keyboard and mouse do anything.
    Console { folder: PathBuf, input: bool },
}

impl Home {
    /// So only `console` can ever have an agent without input.
    pub fn mode(&self) -> Mode {
        match self {
            Self::Installed(_) => Mode::Installed,
            Self::Console { input: false, .. } => Mode::Console,
            Self::Console { input: true, .. } => Mode::ConsoleWithInput,
        }
    }
}

/// The key, once there is one. It stays the same until the host is started again.
pub type SharedKey = Arc<OnceLock<HostKey>>;

/// Starts to look, and tells main what it finds until the process ends.
pub fn start(home: Home, key: SharedKey, tell: SyncSender<Event>, log: Log) -> io::Result<()> {
    let firewall = match &home {
        Home::Installed(_) => {
            let (changed, changes) = mpsc::channel();
            let log = log.clone();
            Builder::new().spawn(move || keep_rule(&changes, &log))?;
            Some(changed)
        }
        Home::Console { .. } => None,
    };
    if let Home::Installed(layout) = &home {
        let (layout, tells) = (*layout, tell.clone());
        // An error means only that clients hear less.
        let _ = Builder::new().spawn(move || look_for_news(layout, &tells));
    }
    let (mode, tells, logs) = (home.mode(), tell.clone(), log.clone());
    Builder::new().spawn(move || look_for_user(mode, &tells, &logs))?;
    Builder::new().spawn(move || {
        let mut problems = Problems::default();
        let mut last = None;
        loop {
            let config = look(&home, &key, &tell, &log, &mut problems);
            if config.is_some() && config != last {
                last = config;
                if let (Some(firewall), Some(config)) = (&firewall, config) {
                    let _ = firewall.send(config);
                }
            }
            sleep(LOOK_EVERY);
        }
    })?;
    Ok(())
}

/// Until main ends. It has a thread of its own and may fail in any way, because this version of the
/// host must start and work whatever the keeper's files say.
fn look_for_news(layout: fn() -> Outcome<Layout>, tell: &SyncSender<Event>) {
    loop {
        let news = contained(|| {
            let layout = layout().ok()?;
            keeper_news(&key::data_folder(&layout).ok()?, &layout.program_folder)
        });
        if let Some(Some(news)) = news
            && tell.send(Event::Keeper(news)).is_err()
        {
            return;
        }
        sleep(LOOK_EVERY);
    }
}

/// Until main ends. An error says nothing about the user, so main then goes on as it was.
fn look_for_user(mode: Mode, tell: &SyncSender<Event>, log: &Log) {
    let mut problem = Once::default();
    loop {
        let user = mode.signed_in();
        problem.say(log, user.as_ref().err().cloned());
        if let Ok(session) = user
            && tell.send(Event::User(session)).is_err()
        {
            return;
        }
        sleep(USER_EVERY);
    }
}

#[derive(Default)]
struct Problems {
    folder: Once,
    config: Once,
    key: Once,
    address: Once,
}

/// One look at everything. Returns the settings if they could be looked for.
fn look(
    home: &Home,
    key: &SharedKey,
    tell: &SyncSender<Event>,
    log: &Log,
    problems: &mut Problems,
) -> Option<Config> {
    let found = match home {
        Home::Installed(layout) => layout().and_then(|layout| {
            let folder = key::data_folder(&layout)?;
            Ok((folder, layout.program_folder, key::PERMISSIONS))
        }),
        Home::Console { folder, .. } => Ok((folder.clone(), folder.clone(), OWNER_ONLY)),
    };
    let (folder, programs, permissions) = match found {
        Ok(found) => {
            problems.folder.say(log, None);
            found
        }
        Err(why) => {
            problems.folder.say(log, Some(why));
            // With a key it can go on as it is.
            return None;
        }
    };
    if key.get().is_none() {
        match key::load_or_create(&folder, &programs, permissions) {
            Ok(found) => {
                if found.is_new {
                    log.write("This PC had no host key yet, so a new one was made.");
                }
                let _ = key.set(found.key);
                problems.key.say(log, None);
            }
            Err(why) => problems.key.say(log, Some(why)),
        }
    }
    let (config, problem) = config::load(&folder);
    problems.config.say(log, problem);
    let ip = match home {
        Home::Console { .. } => Ok(Ipv4Addr::LOCALHOST),
        Home::Installed(_) => {
            match address::adapters() {
                Ok(adapters) => address::choose(&adapters, config.lan),
                Err(why) => {
                    problems.address.say(log, Some(why));
                    // That says nothing about the address, so it stays as it was.
                    return Some(config);
                }
            }
        }
    };
    problems.address.say(log, ip.as_ref().err().cloned());
    let address = ip
        .ok()
        .filter(|_| key.get().is_some())
        .map(|ip| SocketAddr::from((ip, config.port)));
    let _ = tell.send(Event::Address(address));
    Some(config)
}

/// What the keeper's files say, from the data and the program folder. `None` if its state cannot be
/// read just now.
pub fn keeper_news(folder: &Path, programs: &Path) -> Option<KeeperNews> {
    Some(KeeperNews {
        rolled_back: rolled_back(folder)?,
        installing: programs.join(DOWNLOAD_FILE).exists(),
        last_check: last_check(&folder.join("logs").join(KEEPER_LOG_FILE)),
    })
}

fn last_check(log: &Path) -> Option<CheckResult> {
    let mut log = File::open(log).ok()?;
    let start = log.metadata().ok()?.len().saturating_sub(LOG_END);
    log.seek(SeekFrom::Start(start)).ok()?;
    let mut end = Vec::new();
    log.take(LOG_END).read_to_end(&mut end).ok()?;
    CheckResult::newest(&end)
}

/// Which version the keeper gave up on, if any. `None` if the file cannot be read just now.
fn rolled_back(folder: &Path) -> Option<Option<Failure>> {
    let mut text = Vec::new();
    File::open(folder.join("state.json"))
        .ok()?
        .take(MAX_STATE_BYTES)
        .read_to_end(&mut text)
        .ok()?;
    let state: State = serde_json::from_slice(&text).ok()?;
    Some(state.rolled_back.map(|failure| Failure {
        reason: plain(&failure.reason),
        ..failure
    }))
}

/// Keeps the firewall rule right for the newest settings.
fn keep_rule(changes: &Receiver<Config>, log: &Log) {
    let Ok(mut config) = changes.recv() else {
        return;
    };
    let mut problem = Once::default();
    loop {
        // The program's folder changes with every version, so the first look always matters.
        let ensured = std::env::current_exe()
            .map_err(|e| format!("Could not find this program: {e}"))
            .and_then(|exe| firewall::ensure(&Rule::wanted(&exe, config.port, config.lan)));
        let next = match ensured {
            Ok(done) => {
                if done.changed {
                    log.write("The firewall rule was added or corrected.");
                }
                problem.say(log, done.warning.map(String::from));
                FIREWALL_EVERY
            }
            Err(why) => {
                problem.say(log, Some(why));
                FIREWALL_AGAIN
            }
        };
        match changes.recv_timeout(next) {
            Ok(newer) => config = newer,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}
