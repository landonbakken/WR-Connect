//! The installer's steps on the real PC, and the status report.

use super::{processes, service, system};
use std::fs::{self, File};
use std::io::Read;
use std::path::PathBuf;
use std::time::Duration;
use windows::Win32::UI::Shell::{FOLDERID_ProgramData, FOLDERID_ProgramFiles};
use wr_connect_host::install::{Existing, Machine};
use wr_connect_host::{embedded, files, security};
use wr_connect_update::layout::{Layout, SERVICE_NAME};
use wr_connect_update::manifest::sha256;
use wr_connect_update::state::MAX_STATE_BYTES;
use wr_connect_update::{Outcome, VERSION, Version};

/// The screen proof's own service and folder names.
pub const PROOF_SERVICE: &str = "WR-Connect-Proof";
pub const PROOF_NAME: &str = "WR-Connect Proof";
/// Where the new host is written, in its version folder, before it replaces the old one. The
/// keeper ignores it, and a leftover one is overwritten.
const HOST_NEW_FILE: &str = "wr-connect-host.exe.new";

pub fn layout() -> Outcome<Layout> {
    Ok(Layout::new(
        &system::known_folder(&FOLDERID_ProgramFiles)?,
        &system::known_folder(&FOLDERID_ProgramData)?,
    ))
}

pub struct Windows {
    layout: Layout,
    keeper: &'static [u8],
    /// This program, which installs itself. Empty when uninstalling.
    host: Vec<u8>,
    /// The hash of the host being replaced, if that one was usable.
    old_hash: Option<String>,
}

fn own_path() -> Outcome<PathBuf> {
    std::env::current_exe().map_err(|e| format!("Could not find this program: {e}"))
}

impl Windows {
    fn new_host_exe(&self) -> PathBuf {
        self.layout.version_folder(VERSION).join(HOST_NEW_FILE)
    }

    pub fn for_install() -> Outcome<Self> {
        let keeper = embedded::keeper_exe()?;
        embedded::proof_exe()?;
        let own = own_path()?;
        let host = fs::read(&own).map_err(|e| format!("Could not read this program: {e}"))?;
        security::enable_owner_privileges();
        security::give_new_files_to_administrators()?;
        Ok(Self {
            layout: layout()?,
            keeper,
            host,
            old_hash: None,
        })
    }

    pub fn for_uninstall() -> Outcome<Self> {
        let layout = layout()?;
        let own = own_path()?;
        if files::is_inside(&own, &layout.program_folder) {
            return Err(format!(
                "This copy is inside the folder to be removed, and a running program cannot \
                 delete itself. Copy\n  {}\nto your desktop, and run Uninstall from that copy.",
                own.display()
            ));
        }
        Ok(Self {
            layout,
            keeper: &[],
            host: Vec::new(),
            old_hash: None,
        })
    }
}

impl Machine for Windows {
    fn existing(&mut self) -> Outcome<Existing> {
        Ok(Existing {
            service: service::exists(SERVICE_NAME)?,
            program_folder: files::check_folder(&self.layout.program_folder)?,
            data_folder: files::check_folder(&self.layout.data_folder)?,
        })
    }

    fn check_folders(&mut self) -> Outcome<()> {
        files::check_tree(&self.layout.program_folder)?;
        // A data folder that somebody else locked cannot be listed yet. Its links are refused
        // again while its permissions are reset.
        files::check_folder(&self.layout.data_folder).map(|_| ())
    }

    fn stop_and_wait(&mut self) -> Outcome<()> {
        service::stop_for_changes()?;
        processes::wait_until_none_in(&self.layout.program_folder, Duration::from_secs(30))?;
        self.stop_again()
    }

    fn stop_again(&mut self) -> Outcome<()> {
        service::stop()?;
        processes::wait_until_none_in(&self.layout.program_folder, Duration::from_secs(30))
    }

    fn restore_restarts(&mut self) -> Outcome<()> {
        service::restore_restarts()
    }

    fn start_service(&mut self) -> Outcome<()> {
        service::start()
    }

    fn delete_state(&mut self) -> Outcome<()> {
        files::remove_file_if_there(&self.layout.state_file())
    }

    fn secure_folders(&mut self) -> Outcome<()> {
        create(&self.layout.program_folder)?;
        security::secure_tree(&self.layout.program_folder, security::PROGRAM_FOLDER)?;
        let data = &self.layout.data_folder;
        if let Some(aside) = security::make_private_folder(data, security::DATA_FOLDER)? {
            println!(
                "{} did not belong to an administrator. It was renamed to {} and is not used.",
                data.display(),
                aside.display()
            );
        }
        // Made after their parents are protected, so they inherit the permissions, as do the
        // files written later. Their owner was chosen in `for_install`.
        create(&self.layout.logs_folder())?;
        create(&self.layout.version_folder(VERSION))
    }

    fn write_new_keeper(&mut self) -> Outcome<()> {
        files::write_flushed(&self.layout.new_keeper_exe(), self.keeper)
    }

    fn replace_keeper(&mut self) -> Outcome<()> {
        files::replace(&self.layout.new_keeper_exe(), &self.layout.keeper_exe())
    }

    fn host_is_current(&mut self) -> Outcome<bool> {
        let folder = self.layout.version_folder(VERSION);
        Ok(files::usable(&folder).is_some()
            && files::holds(&self.layout.host_exe(VERSION), &self.host))
    }

    fn write_new_host(&mut self) -> Outcome<()> {
        // Already right when repairing from the installed copy, which cannot replace itself.
        if files::holds(&self.layout.host_exe(VERSION), &self.host) {
            return Ok(());
        }
        files::write_flushed(&self.new_host_exe(), &self.host)
    }

    fn delete_host_hash(&mut self) -> Outcome<()> {
        self.old_hash = files::usable(&self.layout.version_folder(VERSION));
        files::remove_file_if_there(&self.layout.host_hash(VERSION))
    }

    fn replace_host(&mut self) -> Outcome<()> {
        let to = self.layout.host_exe(VERSION);
        if files::holds(&to, &self.host) {
            if let Ok(file) = File::options().write(true).open(&to) {
                let _ = file.sync_all();
            }
            return Ok(());
        }
        files::replace(&self.new_host_exe(), &to)
    }

    fn restore_host_hash(&mut self) -> Outcome<()> {
        let Some(hash) = self.old_hash.take() else {
            return Ok(());
        };
        files::write_flushed(&self.layout.host_hash(VERSION), hash.as_bytes())
    }

    fn write_host_hash(&mut self) -> Outcome<()> {
        let hash = sha256(self.host.as_slice())
            .map_err(|e| format!("Could not check this program: {e}"))?;
        files::write_flushed(&self.layout.host_hash(VERSION), hash.as_bytes())
    }

    fn versions(&mut self) -> Outcome<Vec<Version>> {
        files::versions(&self.layout.versions_folder())
    }

    fn delete_version(&mut self, version: Version) -> Outcome<()> {
        files::delete_version_folder(&self.layout.version_folder(version))
    }

    fn set_up_service(&mut self) -> Outcome<()> {
        service::set_up(&self.layout.keeper_exe())
    }

    fn remove_service(&mut self) -> Outcome<()> {
        service::delete()
    }

    fn remove_program_folder(&mut self) -> Outcome<()> {
        files::remove_tree(&self.layout.program_folder)
    }

    fn remove_data_folder(&mut self) -> Outcome<()> {
        files::remove_tree(&self.layout.data_folder)
    }
}

pub fn create(folder: &std::path::Path) -> Outcome<()> {
    fs::create_dir_all(folder).map_err(|e| format!("Could not create {}: {e}", folder.display()))
}

pub fn status() -> Outcome<()> {
    let layout = layout()?;
    println!("This program: {}", wr_connect_update::title("host"));
    println!("{}", service::describe()?);
    let keeper = if layout.keeper_exe().is_file() {
        "installed"
    } else {
        "not installed"
    };
    println!("Keeper: {keeper}");
    let versions = files::versions(&layout.versions_folder())?;
    if versions.is_empty() {
        println!("Installed host versions: none");
    } else {
        println!("Installed host versions:");
        for version in versions {
            let note = match files::usable(&layout.version_folder(version)) {
                Some(_) => "",
                None => " (incomplete or damaged)",
            };
            println!("  {version}{note}");
        }
    }
    // Shown as text for now. `State::load` can read it properly once it is built.
    let mut text = String::new();
    match File::open(layout.state_file())
        .and_then(|file| file.take(MAX_STATE_BYTES).read_to_string(&mut text))
    {
        Ok(_) => {
            text.retain(|c| c == '\n' || !c.is_control());
            println!("Update state:\n{}", text.trim_end());
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            println!("Update state: none saved yet.");
        }
        Err(_) if !system::is_elevated() => {
            println!("Update state: only administrators can read it.");
        }
        Err(e) => println!("Update state: could not be read: {e}"),
    }
    Ok(())
}

/// Told after uninstalling. Nothing here is removed.
pub fn print_what_remains() {
    println!("Still on this PC:");
    println!("  - this copy of the program, and any others you downloaded");
    if matches!(service::exists(PROOF_SERVICE), Ok(true)) {
        println!("  - the screen proof, which is still installed: use \"Remove the proof\"");
    }
    if let Ok(data) = system::known_folder(&FOLDERID_ProgramData) {
        let results = data.join(PROOF_NAME);
        if results.exists() {
            println!(
                "  - the screen proof's results, which can show private things: {}",
                results.display()
            );
        }
    }
}
