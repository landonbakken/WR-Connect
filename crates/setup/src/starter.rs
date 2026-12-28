//! Starts the current version, and goes back to the one before if a new one does not start.
//! [`wr_connect_update::client`] says what must stay as it is.

use crate::files::{remove_file_if_there, retry};
use crate::install::{current, lock, trial, write_and_replace};
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::{Child, Command};
use std::thread::sleep;
use std::time::{Duration, Instant};
use wr_connect_update::client::{MAX_TRIES, Trial};
use wr_connect_update::layout::ClientLayout;
use wr_connect_update::source::CLIENT_SETUP_FILE;
use wr_connect_update::{Outcome, PRODUCT, Version};

/// Starts the client with these words. With a version on trial it returns once that has started or
/// was closed. `within` is how long a start may take, and `tell` shows the user a text.
pub fn start(
    layout: &ClientLayout,
    words: &[OsString],
    within: Duration,
    tell: impl Fn(&str),
) -> Outcome<()> {
    // Counted here too, in case the file cannot be written.
    let mut failed = 0;
    loop {
        let Some((version, exe)) = to_start(layout) else {
            return Err(format!(
                "Files of {PRODUCT} are missing. Install it again with {CLIENT_SETUP_FILE}."
            ));
        };
        let mut command = Command::new(&exe);
        command.args(words);
        let on_trial = trial(layout).filter(|trial| {
            trial.version == version
                && trial.previous != version
                && layout.client_exe(trial.previous).is_file()
        });
        let Some(mut trial) = on_trial else {
            return command
                .spawn()
                .map(|_| ())
                .map_err(|e| format!("Could not start {PRODUCT}: {e}."));
        };
        if failed.max(trial.tries) >= MAX_TRIES {
            go_back(layout, &trial)?;
            tell(&format!(
                "{PRODUCT} {version} does not start on this computer, so {} is used again. \
                 It will be updated once there is a version after {version}.",
                trial.previous
            ));
            continue;
        }
        let before = trial;
        trial.tries += 1;
        failed += 1;
        // If this fails, it is only not remembered.
        let _ = save(layout, &trial);
        // An error means that Windows cannot run it, which is as bad as a crash.
        let Ok(mut client) = command.spawn() else {
            continue;
        };
        match watch(layout, version, &mut client, within) {
            Seen::Started => return Ok(()),
            Seen::Closed => {
                let _ = save(layout, &before);
                return Ok(());
            }
            Seen::Failed => {}
        }
    }
}

fn to_start(layout: &ClientLayout) -> Option<(Version, PathBuf)> {
    let version = current(layout)?;
    let exe = layout.client_exe(version);
    exe.is_file().then_some((version, exe))
}

fn save(layout: &ClientLayout, trial: &Trial) -> Outcome<()> {
    write_and_replace(&layout.trial_file(), trial.to_string().as_bytes())
}

enum Seen {
    /// It is no longer on trial.
    Started,
    /// By the user, before it could say that it started.
    Closed,
    Failed,
}

fn watch(layout: &ClientLayout, version: Version, client: &mut Child, within: Duration) -> Seen {
    let end = Instant::now() + within;
    loop {
        // Asked first, because it may say that it started and then end.
        let ended = client.try_wait().ok().flatten();
        let other = trial(layout).is_some_and(|trial| trial.version != version);
        // Only if it is really gone, not if it cannot be read for a moment.
        if other || matches!(layout.trial_file().try_exists(), Ok(false)) {
            return Seen::Started;
        }
        match ended {
            Some(status) if status.success() => return Seen::Closed,
            Some(_) => return Seen::Failed,
            None if Instant::now() >= end => {
                let _ = client.kill();
                let _ = client.wait();
                return Seen::Failed;
            }
            None => sleep(Duration::from_millis(50)),
        }
    }
}

fn go_back(layout: &ClientLayout, trial: &Trial) -> Outcome<()> {
    let _lock = retry(|| lock(layout))?;
    // Another window may have done it, or something newer was installed.
    if current(layout) == Some(trial.version) {
        for step in BACK_STEPS {
            step(layout, trial)?;
        }
    }
    Ok(())
}

type Step = fn(&ClientLayout, &Trial) -> Outcome<()>;

/// In this order, because power can fail after any of them.
pub const BACK_STEPS: [Step; 3] = [
    |layout, trial| {
        let text = trial.version.to_string();
        write_and_replace(&layout.refused_file(), text.as_bytes())
    },
    |layout, trial| {
        let text = trial.previous.to_string();
        write_and_replace(&layout.current_file(), text.as_bytes())
    },
    |layout, _| remove_file_if_there(&layout.trial_file()),
];
