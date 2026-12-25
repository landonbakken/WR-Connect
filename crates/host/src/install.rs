//! The order of the installer and uninstaller. The order matters because power can fail after
//! any step: it is set out in [`wr_connect_update::layout`].

use wr_connect_update::{Outcome, Version};

/// What was on the PC before installing.
#[derive(Debug, Clone, Copy, Default)]
pub struct Existing {
    pub service: bool,
    pub program_folder: bool,
    pub data_folder: bool,
}

/// The changes the installer makes. Each one does nothing if there is nothing to do.
pub trait Machine {
    fn existing(&mut self) -> Outcome<Existing>;
    /// Changes nothing. Refuses links in the folders about to be written or deleted.
    fn check_folders(&mut self) -> Outcome<()>;
    /// Stops the service so that Windows does not restart it, and waits for the keeper and host
    /// processes to end. Every path after this must reach `restore_restarts`, `set_up_service`
    /// or `remove_service`.
    fn stop_and_wait(&mut self) -> Outcome<()>;
    /// Stops it once more in case something started it since.
    fn stop_again(&mut self) -> Outcome<()>;
    /// Lets Windows restart the service after a crash again.
    fn restore_restarts(&mut self) -> Outcome<()>;
    /// Starts the service and waits to see that it keeps running.
    fn start_service(&mut self) -> Outcome<()>;
    fn delete_state(&mut self) -> Outcome<()>;
    /// Creates the folders and sets who may use them.
    fn secure_folders(&mut self) -> Outcome<()>;
    /// Writes and flushes the new keeper beside the old one.
    fn write_new_keeper(&mut self) -> Outcome<()>;
    /// Renames the new keeper over the old one.
    fn replace_keeper(&mut self) -> Outcome<()>;
    /// Whether this version's folder is usable and holds this very program.
    fn host_is_current(&mut self) -> Outcome<bool>;
    /// Writes and flushes the new host beside the old one, which stays usable.
    fn write_new_host(&mut self) -> Outcome<()>;
    fn delete_host_hash(&mut self) -> Outcome<()>;
    /// Renames the new host over the old one.
    fn replace_host(&mut self) -> Outcome<()>;
    fn write_host_hash(&mut self) -> Outcome<()>;
    /// Makes the old host usable again, if it was, after it could not be replaced.
    fn restore_host_hash(&mut self) -> Outcome<()>;
    fn versions(&mut self) -> Outcome<Vec<Version>>;
    fn delete_version(&mut self, version: Version) -> Outcome<()>;
    /// Creates the service, or corrects the existing one without deleting it.
    fn set_up_service(&mut self) -> Outcome<()>;
    fn remove_service(&mut self) -> Outcome<()>;
    fn remove_program_folder(&mut self) -> Outcome<()>;
    fn remove_data_folder(&mut self) -> Outcome<()>;
}

/// The files and the service are in place.
#[derive(Debug)]
pub struct Installed {
    /// Why the service is not running, if it is not.
    pub not_running: Option<String>,
}

/// Installs or repairs. An error means the install did not finish, and says what was undone.
pub fn install(machine: &mut impl Machine, version: Version) -> Outcome<Installed> {
    let before = machine.existing()?;
    machine.check_folders()?;
    stop(machine, before)?;
    if let Err(why) = copy_and_register(machine, version) {
        return Err(format!("{why}\n{}", undo(machine, before)));
    }
    Ok(Installed {
        not_running: machine.start_service().err(),
    })
}

/// Step 1. If it cannot stop, the old install is started again, unchanged.
fn stop(machine: &mut impl Machine, before: Existing) -> Outcome<()> {
    let Err(why) = machine.stop_and_wait() else {
        return Ok(());
    };
    let problems = start_again(machine, before);
    if problems.is_empty() {
        Err(format!("{why}\nNothing was changed."))
    } else {
        Err(format!(
            "{why}\nStarting it again also failed: {}",
            problems.join("\n")
        ))
    }
}

/// Puts an existing service back to work after `stop_and_wait`. Returns what went wrong.
fn start_again(machine: &mut impl Machine, before: Existing) -> Vec<String> {
    if !before.service {
        return Vec::new();
    }
    let restored = machine.restore_restarts().err();
    let started = machine.start_service().err();
    restored.into_iter().chain(started).collect()
}

/// Steps 2 to 6.
fn copy_and_register(machine: &mut impl Machine, version: Version) -> Outcome<()> {
    machine.delete_state()?;
    machine.secure_folders()?;
    machine.write_new_keeper()?;
    // A keeper that did start since would be in the way, and may have saved its state.
    machine.stop_again()?;
    machine.delete_state()?;
    machine.replace_keeper()?;
    if !machine.host_is_current()? {
        machine.write_new_host()?;
        machine.delete_host_hash()?;
        if let Err(why) = machine.replace_host() {
            return Err(match machine.restore_host_hash() {
                Ok(()) => why,
                Err(also) => format!("{why}\n{also}"),
            });
        }
        machine.write_host_hash()?;
    }
    for newer in machine.versions()?.into_iter().filter(|v| *v > version) {
        machine.delete_version(newer)?;
    }
    machine.set_up_service()
}

/// Removes only what this run created. An earlier install is started again.
fn undo(machine: &mut impl Machine, before: Existing) -> String {
    let mut problems = Vec::new();
    if before.service {
        problems = start_again(machine, before);
    } else {
        problems.extend(machine.remove_service().err());
        if !before.program_folder {
            problems.extend(machine.remove_program_folder().err());
        }
        if !before.data_folder {
            problems.extend(machine.remove_data_folder().err());
        }
    }
    let done = if before.service {
        "The earlier install was started again. Run the installer again to finish."
    } else {
        "What this run had added was removed."
    };
    if problems.is_empty() {
        done.into()
    } else {
        format!("Cleaning up also failed: {}", problems.join("\n"))
    }
}

/// Stops and deletes the service, then the two folders.
pub fn uninstall(machine: &mut impl Machine) -> Outcome<()> {
    let before = machine.existing()?;
    machine.check_folders()?;
    stop(machine, before)?;
    if let Err(why) = machine.remove_service() {
        let mut lines = vec![why, "The program and its data were kept.".into()];
        lines.extend(start_again(machine, before));
        return Err(lines.join("\n"));
    }
    // Both are tried, so that one problem leaves the least behind.
    let problems: Vec<String> = [
        machine.remove_program_folder().err(),
        machine.remove_data_folder().err(),
    ]
    .into_iter()
    .flatten()
    .collect();
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("\n"))
    }
}
