//! Where the programs are installed: [`ClientLayout`] for the Windows client, and the rest of this
//! page for the host and keeper. Hard to change after the first install.
//!
//! ```text
//! C:\Program Files\WR-Connect\
//!   wr-connect-keeper.exe
//!   wr-connect-host.exe.new             the keeper's download, until it is checked and moved
//!   host.key.sha256                     the hash of every host key made here; no other is used
//!   data\                               the keeper's spare data folder, see below
//!   versions\0.1.0\wr-connect-host.exe
//!   versions\0.1.0\wr-connect-host.exe.new  only while the installer replaces that program
//!   versions\0.1.0\host.sha256          64 lowercase hex digits and nothing else
//! C:\ProgramData\WR-Connect\            only SYSTEM and administrators
//!   state.json                          written by the keeper only
//!   host.key                            made by the host, which never replaces it
//!   host.key.new                        only while the host makes that file
//!   host.json                           the owner's settings for the host, optional
//!   logs\
//! ```
//!
//! A `.new` file can be left after a power cut. It is never used, and is replaced.
//!
//! **Spare data folder:** when the data folder does not belong to an administrator or SYSTEM and
//! cannot be moved aside, the keeper uses `data\` in the program folder in its place until its
//! next start, with the same `state.json` and `logs\`. If only the logs folder is unusable, only
//! the logs go there. The host never puts its key there. So look there too when `state.json` or the log seems to be missing.
//!
//! # Windows service
//!
//! Named [`SERVICE_NAME`], runs as LocalSystem, starts automatically, and Windows restarts it if
//! it crashes. Its command line is the quoted keeper path, then [`KEEPER_SERVICE_ARGUMENT`].
//!
//! # Writing a version folder
//!
//! The same for the keeper and the installer. Power can fail after any step:
//! 1. Delete `host.sha256` if it exists. From here the folder is not usable.
//! 2. Write the program as [`HOST_FILE`], whatever the manifest calls it, and flush it. The
//!    keeper then checks this saved copy with [`crate::manifest::verify_package`].
//! 3. Write `host.sha256` last and flush it. Only now is the folder usable.
//!
//! A folder is usable only if its hash file matches its program, so a half-written one is never
//! run and is simply written again. Delete a folder in the same order, hash file first.
//!
//! # Installer (part of the host program)
//!
//! It never writes `state.json`. With none, the keeper scans the version folders and runs the
//! newest usable one (see [`crate::state::State::load`]). The order matters, because a power
//! cut must not force another visit. Each step says what runs after a power cut during or just
//! after it, when there was an earlier install:
//! 1. Turn off Windows' restarts of the service if it exists. If it is stopped, wait up to 35
//!    seconds for a restart that is already due, which cannot be cancelled. Stop the service,
//!    and wait for the keeper and host processes to end. If they do not, start the service again
//!    and give up. *The old install runs, unchanged, and turns its restarts on again.*
//! 2. Delete `state.json`, before anything it describes changes. *The keeper scans, and runs the
//!    newest version already there.*
//! 3. Create the folders and set their permissions. A data folder that does not belong to an
//!    administrator or SYSTEM is renamed and not used, whatever is in it. Write the keeper to [`KEEPER_NEW_FILE`],
//!    flush it, then rename it over [`KEEPER_FILE`] with `MOVEFILE_REPLACE_EXISTING` and
//!    `MOVEFILE_WRITE_THROUGH`. *The old or the new keeper runs, never half of one. Either works
//!    with every host version.*
//! 4. Write its own version folder as above. If that folder is already usable and holds the same
//!    program, leave it alone. *Another version runs if there is one. If this was the only one,
//!    the keeper runs without a host, and downloads the latest release.*
//! 5. Delete every version folder newer than itself, so that the scan picks this one. *This
//!    version runs, or a newer one that was not deleted yet.*
//! 6. Create the service, or correct the existing one without deleting it, and start it.
//!
//! After a power cut the owner can always run the installer again from the start.
//!
//! - **First install:** there is no service until step 6, so after a power cut nothing runs until
//!   the installer is run again. The owner is still there. There is no `previous` version until
//!   the first update.
//! - **Installing an older version:** it runs at first, but the keeper's next check installs the
//!   latest release again. Folders older than it stay, and the newest of them is `previous`.
//! - **Installing the same version:** replaces a damaged copy, and clears any rollback.

use crate::source::{CLIENT_SETUP_FILE, HOST_FILE};
use crate::{PRODUCT, Version};
use std::path::{Path, PathBuf};

/// Both the internal and the displayed name.
pub const SERVICE_NAME: &str = PRODUCT;
pub const KEEPER_FILE: &str = "wr-connect-keeper.exe";
/// Where a new keeper is written, in the same folder, before it is renamed to [`KEEPER_FILE`].
/// A leftover one is overwritten.
pub const KEEPER_NEW_FILE: &str = "wr-connect-keeper.exe.new";
/// Tells the keeper that Windows started it as a service.
pub const KEEPER_SERVICE_ARGUMENT: &str = "service";
/// Holds the SHA-256 of the host program beside it.
pub const HASH_FILE: &str = "host.sha256";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub program_folder: PathBuf,
    pub data_folder: PathBuf,
}

impl Layout {
    /// Get both folders from Windows (`FOLDERID_ProgramFiles` and `FOLDERID_ProgramData`), not
    /// from environment variables.
    pub fn new(program_files: &Path, program_data: &Path) -> Self {
        Self {
            program_folder: program_files.join(PRODUCT),
            data_folder: program_data.join(PRODUCT),
        }
    }

    pub fn keeper_exe(&self) -> PathBuf {
        self.program_folder.join(KEEPER_FILE)
    }

    pub fn new_keeper_exe(&self) -> PathBuf {
        self.program_folder.join(KEEPER_NEW_FILE)
    }

    pub fn versions_folder(&self) -> PathBuf {
        self.program_folder.join("versions")
    }

    pub fn version_folder(&self, version: Version) -> PathBuf {
        self.versions_folder().join(version.to_string())
    }

    pub fn host_exe(&self, version: Version) -> PathBuf {
        self.version_folder(version).join(HOST_FILE)
    }

    pub fn host_hash(&self, version: Version) -> PathBuf {
        self.version_folder(version).join(HASH_FILE)
    }

    pub fn state_file(&self) -> PathBuf {
        self.data_folder.join("state.json")
    }

    pub fn logs_folder(&self) -> PathBuf {
        self.data_folder.join("logs")
    }
}

/// The fixed program that the client's shortcut starts.
pub const STARTER_FILE: &str = "WR-Connect.exe";
pub const CLIENT_FILE: &str = "wr-connect-client.exe";
/// Beside the client, which starts it for a guest. An older version may be without it.
pub const GUEST_FILE: &str = "wr-connect-guest.exe";
/// Lists the files of a client's version folder, in the form of `sha256sum`.
pub const CONTENTS_FILE: &str = "contents.txt";

/// Where the Windows client is installed, for one user and without administrator rights.
///
/// ```text
/// %LOCALAPPDATA%\Programs\WR-Connect\
///   WR-Connect.exe                           starts the version in current.txt, and uninstalls
///   current.txt                              one version number and nothing else
///   trial.txt                                only until a new version has started, see [`crate::client`]
///   refused.txt                              the last version that did not start
///   tried.txt                                only while an update is installed, or if that was cut off
///   update\                                  only while an update is downloaded and installed
///   setup.lock                               only while something is installed or removed
///   versions\0.1.7\wr-connect-client.exe     with its libraries, the guest program and the licences
///   versions\0.1.7\contents.txt              the names and hashes of the files beside it
///   versions\0.1.7.new\                      a version that is not completely written yet
///   versions\0.1.7.old\                      a damaged copy that was replaced, until it is deleted
/// ```
///
/// A version is written in its `.new` folder, `contents.txt` first, and flushed. Then the folder is
/// renamed, so one without `.new` was written completely. Replacing `current.txt` as a whole is
/// what changes the version, so going back is the same small step, and taskbar pins keep working.
/// The version before stays, to go back to. [`crate::client`] says how, and what cannot change.
///
/// Settings, the host key and copied files are not here but in `%LOCALAPPDATA%\WR-Connect`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientLayout {
    pub program_folder: PathBuf,
}

impl ClientLayout {
    /// Get the folder from Windows (`FOLDERID_LocalAppData`), not from an environment variable.
    pub fn new(local_app_data: &Path) -> Self {
        Self {
            program_folder: local_app_data.join("Programs").join(PRODUCT),
        }
    }

    pub fn starter_exe(&self) -> PathBuf {
        self.program_folder.join(STARTER_FILE)
    }

    pub fn current_file(&self) -> PathBuf {
        self.program_folder.join("current.txt")
    }

    pub fn trial_file(&self) -> PathBuf {
        self.program_folder.join("trial.txt")
    }

    pub fn refused_file(&self) -> PathBuf {
        self.program_folder.join("refused.txt")
    }

    pub fn tried_file(&self) -> PathBuf {
        self.program_folder.join("tried.txt")
    }

    /// Has only a downloaded setup program in it, which is started there.
    pub fn update_folder(&self) -> PathBuf {
        self.program_folder.join("update")
    }

    pub fn update_exe(&self) -> PathBuf {
        self.update_folder().join(CLIENT_SETUP_FILE)
    }

    pub fn lock_file(&self) -> PathBuf {
        self.program_folder.join("setup.lock")
    }

    pub fn versions_folder(&self) -> PathBuf {
        self.program_folder.join("versions")
    }

    pub fn version_folder(&self, version: Version) -> PathBuf {
        self.versions_folder().join(version.to_string())
    }

    pub fn new_version_folder(&self, version: Version) -> PathBuf {
        self.versions_folder().join(format!("{version}.new"))
    }

    pub fn client_exe(&self, version: Version) -> PathBuf {
        self.version_folder(version).join(CLIENT_FILE)
    }
}
