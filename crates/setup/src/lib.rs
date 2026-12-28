//! Installs, updates, starts and removes the Windows client, for one user and without administrator rights.
//! Where everything goes is set out in [`wr_connect_update::layout::ClientLayout`].
#![cfg(windows)]

// The host's own code for files, which follows no links, without the rest of the host.
#[path = "../../host/src/files.rs"]
pub mod files;
pub mod install;
pub mod package;
pub mod starter;
pub mod uninstall;
pub mod update;
pub mod windows_parts;
