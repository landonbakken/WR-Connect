//! Removing the client. It deletes only what is known to be its own, by name, and follows no links.

use crate::files::{check_folder, remove_file_if_there, remove_if_empty, remove_tree};
use crate::install::{Places, lock, new_file, refuse_if_open, remove_version, version_folders};
use crate::update::remove_download;
use crate::windows_parts::{remove_entry, remove_shortcut};
use wr_connect_update::Outcome;

/// Tells the starter to remove the client in place of starting it.
pub const WORD: &str = "--uninstall";

/// What the client keeps in the data folder, also while it replaces one: see its `settings.rs` and
/// `connect.rs`.
const DATA_FILES: [&str; 4] = ["client.txt", "client.new", "host.key", "host.new-key"];
/// Files copied from the host, see `saved.rs` of the clipboard.
const COPIED_FOLDER: &str = "Copied";
/// What makes this computer a guest, with Tailscale's private keys, see the client's `guest.rs`.
const GUEST_FOLDER: &str = "guest";
/// Open alone while a guest program uses that folder.
const GUEST_LOCK: &str = "guest.lock";

/// Removes all but the starter, which is running. If something fails, the entry in the list of apps
/// stays, so that it can be tried again.
pub fn uninstall(places: &Places, with_data: bool) -> Outcome<()> {
    let layout = &places.layout;
    if check_folder(&layout.program_folder)? {
        let _lock = lock(layout)?;
        refuse_if_open(layout)?;
        let versions = layout.versions_folder();
        for (_, folder) in version_folders(&versions)? {
            remove_version(&folder)?;
        }
        remove_if_empty(&versions)?;
        remove_download(layout)?;
        for file in [
            layout.current_file(),
            new_file(&layout.current_file()),
            layout.trial_file(),
            new_file(&layout.trial_file()),
            layout.refused_file(),
            new_file(&layout.refused_file()),
            layout.tried_file(),
            new_file(&layout.tried_file()),
            new_file(&layout.starter_exe()),
        ] {
            remove_file_if_there(&file)?;
        }
    }
    if with_data && check_folder(&places.data_folder)? {
        for name in DATA_FILES {
            remove_file_if_there(&places.data_folder.join(name))?;
        }
        remove_tree(&places.data_folder.join(COPIED_FOLDER))?;
        // First, because it cannot be deleted while a client from elsewhere would write the keys again.
        remove_file_if_there(&places.data_folder.join(GUEST_LOCK))?;
        remove_tree(&places.data_folder.join(GUEST_FOLDER))?;
        remove_if_empty(&places.data_folder)?;
    }
    remove_shortcut(&places.shortcut, &layout.starter_exe())?;
    remove_entry(&places.entry)
}
