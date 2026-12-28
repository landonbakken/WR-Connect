//! Work on files and folders. Nothing here follows a link out of the folder it was given.

use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;
use wr_connect_update::layout::HASH_FILE;
use wr_connect_update::manifest::sha256;
use wr_connect_update::source::HOST_FILE;
use wr_connect_update::{Outcome, Version};

/// A symbolic link, junction or any other kind of redirection.
pub fn is_link(info: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        info.file_attributes() & REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        info.file_type().is_symlink()
    }
}

fn info(path: &Path) -> Outcome<Option<Metadata>> {
    match path.symlink_metadata() {
        Ok(info) => Ok(Some(info)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("Could not check {}: {e}", path.display())),
    }
}

pub fn refused(path: &Path, why: &str) -> String {
    format!(
        "{} {why}. Look at what it is, then rename or remove it and try again.",
        path.display()
    )
}

/// Accepts a missing path or an ordinary folder. Returns whether it is there.
pub fn check_folder(path: &Path) -> Outcome<bool> {
    match info(path)? {
        None => Ok(false),
        Some(info) if info.is_dir() && !is_link(&info) => Ok(true),
        Some(_) => Err(refused(path, "is a link or is not a normal folder")),
    }
}

/// [`check_folder`], and no link anywhere inside it either.
pub fn check_tree(path: &Path) -> Outcome<()> {
    if !check_folder(path)? {
        return Ok(());
    }
    let what = |e| format!("Could not look inside {}: {e}", path.display());
    for entry in fs::read_dir(path).map_err(what)? {
        let inside = entry.map_err(what)?.path();
        let Some(info) = info(&inside)? else { continue };
        if is_link(&info) {
            return Err(refused(&inside, "is a link"));
        }
        if info.is_dir() {
            check_tree(&inside)?;
        }
    }
    Ok(())
}

/// Tries for about 5 seconds, because Windows or a virus scanner can hold a program for a moment.
pub fn retry<T, E>(mut action: impl FnMut() -> Result<T, E>) -> Result<T, E> {
    let mut result = action();
    for _ in 0..20 {
        if result.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
        result = action();
    }
    result
}

/// Writes a whole file and waits until it is on the disk.
pub fn write_flushed(path: &Path, bytes: &[u8]) -> Outcome<()> {
    retry(|| {
        let mut file = File::create(path)?;
        file.write_all(bytes)?;
        file.sync_all()
    })
    .map_err(|e: io::Error| format!("Could not write {}: {e}", path.display()))
}

/// Renames a flushed file over another in the same folder, and waits until that is on the disk.
/// The old one is untouched if this fails.
#[cfg(windows)]
pub fn replace(from: &Path, to: &Path) -> Outcome<()> {
    use windows::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };
    use windows::core::HSTRING;
    let (old, new) = (
        HSTRING::from(from.as_os_str()),
        HSTRING::from(to.as_os_str()),
    );
    retry(|| {
        // SAFETY: both strings outlive the call.
        unsafe {
            MoveFileExW(
                &old,
                &new,
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        }
    })
    .map_err(|e| format!("Could not replace {}: {e}", to.display()))
}

/// True if the file holds exactly these bytes.
pub fn holds(path: &Path, bytes: &[u8]) -> bool {
    path.metadata()
        .is_ok_and(|info| info.len() == bytes.len() as u64)
        && fs::read(path).is_ok_and(|found| found == bytes)
}

pub fn remove_file_if_there(path: &Path) -> Outcome<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            Err(format!("Could not delete {}: {e}", path.display()))
        }
        _ => Ok(()),
    }
}

/// Deletes a folder with everything in it. Links inside are removed, not followed, and a folder
/// that is itself a link is refused.
pub fn remove_tree(path: &Path) -> Outcome<()> {
    if !check_folder(path)? {
        return Ok(());
    }
    retry(|| fs::remove_dir_all(path))
        .map_err(|e| format!("Could not delete {}: {e}", path.display()))
}

/// Deletes a folder only if nothing is in it.
pub fn remove_if_empty(path: &Path) -> Outcome<()> {
    let what = |e| format!("Could not delete {}: {e}", path.display());
    if check_folder(path)? && fs::read_dir(path).map_err(what)?.next().is_none() {
        fs::remove_dir(path).map_err(what)?;
    }
    Ok(())
}

/// The hash recorded for a version folder, if the program there matches it.
pub fn usable(version_folder: &Path) -> Option<String> {
    let recorded = fs::read_to_string(version_folder.join(HASH_FILE)).ok()?;
    let program = File::open(version_folder.join(HOST_FILE)).ok()?;
    (sha256(program).ok()? == recorded).then_some(recorded)
}

/// The versions that have a folder, oldest first.
pub fn versions(versions_folder: &Path) -> Outcome<Vec<Version>> {
    if !check_folder(versions_folder)? {
        return Ok(Vec::new());
    }
    let what = |e| format!("Could not list {}: {e}", versions_folder.display());
    let mut found = Vec::new();
    for entry in fs::read_dir(versions_folder).map_err(what)? {
        if let Some(version) = entry
            .map_err(what)?
            .file_name()
            .to_str()
            .and_then(|name| name.parse().ok())
        {
            found.push(version);
        }
    }
    found.sort_unstable();
    Ok(found)
}

/// Deletes one version folder, the hash file first so that a half-deleted one is never run.
pub fn delete_version_folder(folder: &Path) -> Outcome<()> {
    if !check_folder(folder)? {
        return Ok(());
    }
    remove_file_if_there(&folder.join(HASH_FILE))?;
    remove_tree(folder)
}

/// Whether `path` is inside `folder`, ignoring upper and lower case as Windows does.
pub fn is_inside(path: &Path, folder: &Path) -> bool {
    let lower = |path: &Path| PathBuf::from(path.to_string_lossy().to_lowercase());
    lower(path).starts_with(lower(folder))
}

/// Copies the screen proof's `report.txt` and `log.txt` from its newest run into a new folder
/// in `desktop`. Never its pictures or clips, and never over anything already there.
pub fn copy_reports(proof_data: &Path, desktop: &Path) -> Outcome<PathBuf> {
    let none = || "There are no results to copy.".to_string();
    if !check_folder(proof_data)? {
        return Err(none());
    }
    // Run folders are named by date and time, so the last name is the newest.
    let run = fs::read_dir(proof_data)
        .map_err(|e| format!("Could not list {}: {e}", proof_data.display()))?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("run-"))
        })
        .max()
        .ok_or_else(none)?;
    check_folder(&run)?;

    let mut texts = Vec::new();
    for name in ["report.txt", "log.txt"] {
        let from = run.join(name);
        match info(&from)? {
            Some(info) if info.is_file() && !is_link(&info) => {
                let text = fs::read(&from)
                    .map_err(|e| format!("Could not read {}: {e}", from.display()))?;
                texts.push((name, text));
            }
            Some(_) => return Err(refused(&from, "is not a normal file")),
            None => {}
        }
    }
    if texts.is_empty() {
        return Err(none());
    }

    // A new folder and new files, so that nothing waiting there is written through.
    let to = (1..100)
        .map(|number| match number {
            1 => desktop.join("WR-Connect proof results"),
            _ => desktop.join(format!("WR-Connect proof results ({number})")),
        })
        .find(|to| fs::create_dir(to).is_ok())
        .ok_or_else(|| format!("Could not make a folder in {}.", desktop.display()))?;
    for (name, text) in texts {
        let file = to.join(name);
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&file)
            .and_then(|mut file| file.write_all(&text))
            .map_err(|e| format!("Could not write {}: {e}", file.display()))?;
    }
    Ok(to)
}
