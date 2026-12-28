//! Updating this client before it connects: what the window shows meanwhile, and going on after.
//! How it is done is in the system's own file.

use std::ffi::OsString;
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{self, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use wr_connect_update::Version;

use crate::attempt::Newest;
use crate::menu::updating;
use crate::session::closes;
use crate::ui::Ui;
use crate::window::Window;

#[cfg(windows)]
mod windows;

/// How often to look for progress.
const LOOK: Duration = Duration::from_millis(50);

/// What is downloaded and how much of it in percent. `None` while it only looks for an update.
pub type Progress = Option<(Version, u8)>;

/// Installs the update and starts the client again with these words. This program must end then.
pub type Install = Box<dyn FnOnce(&[OsString]) -> Result<(), String> + Send>;

pub enum Found {
    Nothing,
    /// The server gave no usable answer, and why.
    NoAnswer(String),
    /// What it gave cannot be used, and why.
    Failed(String),
    Ready(Install),
}

/// An installed client that can update itself.
pub trait Updates: Send + Sync {
    /// Whether this version is new, and is still taken back if it ends with an error.
    fn on_trial(&self) -> bool;
    /// The window was drawn. If this version can also look for an update, it is not taken back. May
    /// take some seconds, which nothing should wait for.
    fn prove(&self);
    /// Looks for an update and downloads it. It never waits long for a server that does not answer.
    fn look(&self, show: &dyn Fn(Progress)) -> Found;
}

/// `None` if this client was not installed, such as one in a build folder. It never updates.
pub fn installed() -> Option<Arc<dyn Updates>> {
    #[cfg(windows)]
    return windows::installed();
    #[cfg(not(windows))]
    None
}

/// The version of the newest release, for [`crate::attempt`]. Every client may ask, also one that was
/// not installed: only that one can be newer than all releases.
#[cfg(windows)]
pub const NEWEST: Option<Newest> = Some(windows::newest);
#[cfg(not(windows))]
pub const NEWEST: Option<Newest> = None;

/// Lets this version prove itself meanwhile, once its window was drawn.
pub fn report(updates: Option<&Arc<dyn Updates>>) {
    if let Some(updates) = updates.cloned() {
        thread::spawn(move || {
            let prove = || updates.prove();
            if catch_unwind(AssertUnwindSafe(prove)).is_err() && updates.on_trial() {
                // It could never update itself. Better now than when the starter loses patience.
                std::process::exit(101);
            }
        });
    }
}

/// Why there was no update.
pub struct Trouble {
    /// Short, for where there is no room for more.
    pub what: &'static str,
    pub why: String,
}

impl fmt::Display for Trouble {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{} {}", self.what, self.why)
    }
}

/// For a client that was not installed and meets a newer host.
pub const NEVER_UPDATES: &str = "It was not installed, so it does not update itself.";

const NOT_LOOKED: &str = "WR-Connect could not look for an update.";
const NOT_UPDATED: &str = "WR-Connect could not be updated.";

pub enum Next {
    /// Connect, and tell the user if there was a trouble.
    GoOn(Option<Trouble>),
    /// The user closed the window, or the update is being installed.
    End,
}

/// Shows how it goes in the window. `words` are for the client that is started after the update.
pub fn run(
    window: &mut Window,
    ui: &mut Ui,
    updates: &Arc<dyn Updates>,
    words: &[OsString],
) -> Result<Next, String> {
    let progress: Arc<Mutex<Progress>> = Arc::default();
    let mut shown = None;
    let mut result: Option<mpsc::Receiver<Found>> = None;
    ui.redraw();
    loop {
        // Closing the window always wins.
        if !window.has_events()
            && let Some(found) = &result
        {
            let trouble = match found.try_recv() {
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => {
                    Some((NOT_UPDATED, "Updating stopped working.".into()))
                }
                Ok(Found::Nothing) => return Ok(Next::GoOn(None)),
                Ok(Found::NoAnswer(why)) => Some((NOT_LOOKED, why)),
                Ok(Found::Failed(why)) => Some((NOT_UPDATED, why)),
                Ok(Found::Ready(install)) => match install(words) {
                    Ok(()) => return Ok(Next::End),
                    Err(why) => Some((NOT_UPDATED, why)),
                },
            };
            if let Some((what, why)) = trouble {
                eprintln!("{what} {why}");
                return Ok(Next::GoOn(Some(Trouble { what, why })));
            }
        }
        let now = *progress.lock().unwrap_or_else(PoisonError::into_inner);
        if now != shown {
            shown = now;
            ui.redraw();
        }
        if ui.rest().is_zero() {
            ui.draw(window, |ui| updating(ui, shown))?;
            if result.is_none() {
                let (tell, found) = mpsc::channel();
                let (updates, progress) = (updates.clone(), progress.clone());
                thread::spawn(move || {
                    let show = |now| {
                        *progress.lock().unwrap_or_else(PoisonError::into_inner) = now;
                    };
                    // An error means that the window was closed.
                    let _ = tell.send(updates.look(&show));
                });
                result = Some(found);
            }
        }
        // Also after drawing, which can take longer than the pause between two pictures.
        if let Some(event) = window.wait(ui.rest().min(LOOK))? {
            if closes(&event) {
                return Ok(Next::End);
            }
            ui.event(&event, window);
        }
    }
}
