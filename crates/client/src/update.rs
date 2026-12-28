//! Updating this client before it connects: what the window shows meanwhile, and going on after.
//! How it is done is in the system's own file.

use std::ffi::OsString;
use std::sync::mpsc::{self, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use wr_connect_update::Version;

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
    /// There is one, but it cannot be used, and why.
    Failed(String),
    Ready(Install),
}

/// An installed client that can update itself.
pub trait Updates: Send + Sync {
    /// Whether this version is new and [`Updates::started`] was not called yet.
    fn on_trial(&self) -> bool;
    /// This version works, so it is not taken back. May take some seconds.
    fn started(&self);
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

/// Says that this version works, once its window was drawn.
pub fn report(updates: Option<&Arc<dyn Updates>>) {
    if let Some(updates) = updates.cloned() {
        thread::spawn(move || updates.started());
    }
}

pub enum Next {
    /// Connect. If there was an update that could not be used, this says why.
    GoOn(Option<String>),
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
    let mut result = None;
    ui.redraw();
    loop {
        // Closing the window always wins.
        if !window.has_events()
            && let Some(found) = &result
        {
            let failed = match mpsc::Receiver::try_recv(found) {
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Some("Updating stopped working.".into())),
                Ok(Found::Nothing) => Some(None),
                Ok(Found::Failed(why)) => Some(Some(why)),
                Ok(Found::Ready(install)) => match install(words) {
                    Ok(()) => return Ok(Next::End),
                    Err(why) => Some(Some(why)),
                },
            };
            if let Some(failed) = failed {
                return Ok(Next::GoOn(failed.inspect(|why| eprintln!("{why}"))));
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
                    // The window was drawn, so this version works. First, because both use the
                    // same files.
                    updates.started();
                    let show = |now| {
                        *progress.lock().unwrap_or_else(PoisonError::into_inner) = now;
                    };
                    // An error means that the window was closed.
                    let _ = tell.send(updates.look(&show));
                });
                result = Some(found);
            }
        } else if let Some(event) = window.wait(ui.rest().min(LOOK))? {
            if closes(&event) {
                return Ok(Next::End);
            }
            ui.event(&event, window);
        }
    }
}
