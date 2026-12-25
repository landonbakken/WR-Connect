//! Where the host and keeper are installed. Hard to change after the first install.
//!
//! ```text
//! C:\Program Files\WR-Connect\
//!   wr-connect-keeper.exe
//!   versions\0.1.0\wr-connect-host.exe
//!   versions\0.1.0\host.sha256          64 lowercase hex digits and nothing else
//! C:\ProgramData\WR-Connect\            only SYSTEM and administrators
//!   state.json                          written by the keeper only
//!   logs\
//! ```
//!
//! **Windows service:** named [`SERVICE_NAME`], runs as LocalSystem, starts automatically, and
//! Windows restarts it if it crashes. Its command line is the quoted keeper path, then
//! [`KEEPER_SERVICE_ARGUMENT`].
//!
//! **Installer (part of the host program):** stops the service if it exists, writes the keeper
//! and its own version folder, removes any version folder newer than itself, deletes
//! `state.json`, then creates or corrects the service and starts it. It never writes
//! `state.json`: with none, the keeper scans the version folders and runs the newest one whose
//! hash matches. Write `host.sha256` last, so a half-finished folder is never used.

use crate::source::HOST_FILE;
use crate::{PRODUCT, Version};
use std::path::{Path, PathBuf};

/// Both the internal and the displayed name.
pub const SERVICE_NAME: &str = PRODUCT;
pub const KEEPER_FILE: &str = "wr-connect-keeper.exe";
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
