//! Real files for the clipboard, because many programs cannot paste virtual ones. Each copy gets a new
//! folder below one of WR-Connect's own, which only the signed-in user can read. Its name is the time, by
//! which it is deleted later.
//!
//! Nothing here follows a link: only folders that are no links are used, and what is in a new one was
//! made here.

use std::ffi::OsStr;
use std::fs::{self, File, create_dir, remove_dir_all, symlink_metadata};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wr_connect_protocol::files::MAX_PATH_LEN;

use crate::files::Remote;

const KEEP: Duration = Duration::from_hours(7 * 24);
/// How much is written at a time.
const BLOCK: usize = 64 * 1024;

/// Where all of them are.
#[derive(Clone)]
pub struct Folder {
    ours: PathBuf,
    copies: PathBuf,
}

impl Folder {
    /// `local` is where programs keep what belongs to the user on this computer.
    pub fn new(local: &Path) -> Self {
        let ours = local.join("WR-Connect");
        let copies = ours.join("Copied");
        Self { ours, copies }
    }

    fn is_there(&self) -> bool {
        is_folder(&self.ours) && is_folder(&self.copies)
    }

    /// A new folder for one copy.
    pub fn start(&self) -> io::Result<Saved> {
        for folder in [&self.ours, &self.copies] {
            match create_dir(folder) {
                Err(why) if why.kind() != ErrorKind::AlreadyExists => return Err(why),
                _ if is_folder(folder) => {}
                _ => return Err(ErrorKind::NotADirectory.into()),
            }
        }
        let mut name = since_1970(SystemTime::now());
        loop {
            let folder = self.copies.join(name.to_string());
            match new_private_folder(&folder) {
                Ok(()) => {
                    return Ok(Saved {
                        folder,
                        names: Vec::new(),
                        keep: false,
                    });
                }
                Err(why) if why.kind() == ErrorKind::AlreadyExists => name += 1,
                Err(why) => return Err(why),
            }
        }
    }

    /// The folders of copies that are old enough to be deleted.
    pub fn old(&self, now: SystemTime) -> Vec<PathBuf> {
        let folders = self.is_there().then(|| fs::read_dir(&self.copies).ok());
        let folders = folders.flatten().into_iter().flatten().flatten();
        let is_old = |folder: &PathBuf| {
            let name = folder.file_name().and_then(OsStr::to_str);
            let time = name.and_then(|name| {
                let time = name.parse::<u64>().ok()?;
                (time.to_string() == name).then_some(time)
            });
            // Also what comes from a clock that was far ahead.
            time.is_some_and(|time| since_1970(now).abs_diff(time) > KEEP.as_millis() as u64)
                && is_folder(folder)
        };
        folders.map(|entry| entry.path()).filter(is_old).collect()
    }
}

/// Deletes these [`Folder::old`] ones, but none with a file that is `used`.
pub fn delete(old: Vec<PathBuf>, used: &[PathBuf]) {
    for folder in old {
        // By its name alone, because Windows has more than one way to write what is above it.
        let is_in = |file: &PathBuf| file.iter().any(|part| Some(part) == folder.file_name());
        if !used.iter().any(is_in) {
            // Another time if a program has something open there. Links in it are not followed.
            let _ = remove_dir_all(folder);
        }
    }
}

fn since_1970(time: SystemTime) -> u64 {
    let time = time.duration_since(UNIX_EPOCH);
    time.map_or(0, |time| time.as_millis() as u64)
}

/// `false` for a link to one.
fn is_folder(path: &Path) -> bool {
    symlink_metadata(path).is_ok_and(|about| about.is_dir())
}

#[cfg(windows)]
use crate::windows::new_private_folder;

#[cfg(not(windows))]
fn new_private_folder(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().mode(0o700).create(path)
}

/// The files of one copy. They are deleted with it, unless [`Self::keep`] was called.
pub struct Saved {
    folder: PathBuf,
    /// What is directly in the folder.
    names: Vec<String>,
    keep: bool,
}

impl Saved {
    /// `path` has `/` between the names and is one that the check of an offer allows, so it stays in the
    /// folder.
    fn place(&mut self, path: &str) -> PathBuf {
        if !path.contains('/') {
            self.names.push(path.into());
        }
        path.split('/').fold(self.folder.clone(), |a, b| a.join(b))
    }

    pub fn add_folder(&mut self, path: &str) -> io::Result<()> {
        create_dir(self.place(path))
    }

    pub fn add_file(&mut self, path: &str) -> io::Result<File> {
        File::create_new(self.place(path))
    }

    /// What was copied, for the clipboard.
    pub fn paths(&self) -> Vec<PathBuf> {
        // Windows gives a program that was started by an app from its store another folder than the one
        // it asks for. Others only find the real one.
        let real = fs::canonicalize(&self.folder).ok();
        let real = real.as_ref().and_then(|path| path.to_str());
        let real = real.and_then(|path| path.strip_prefix(r"\\?\"));
        let real = real.filter(|path| !path.starts_with("UNC"));
        let folder = real.map_or(self.folder.as_path(), Path::new);
        self.names.iter().map(|name| folder.join(name)).collect()
    }

    /// They are on the clipboard now, and are deleted when they are old.
    pub fn keep(&mut self) {
        self.keep = true;
    }
}

impl Drop for Saved {
    fn drop(&mut self) {
        if !self.keep {
            let _ = remove_dir_all(&self.folder);
        }
    }
}

/// Gets all of these files. `None` if any of them is missing, and then nothing is left here.
pub(crate) fn fetch(folder: &Folder, remote: &Remote) -> Option<Saved> {
    let mut saved = folder.start().ok()?;
    let room = MAX_PATH_LEN.checked_sub(saved.folder.as_os_str().len() + 1)?;
    // Many programs cannot open longer ones.
    if remote.entries().iter().any(|entry| entry.path.len() > room) {
        return None;
    }
    let mut block = vec![0; BLOCK];
    for (number, entry) in remote.entries().iter().enumerate() {
        let Some(mut from) = remote.open(number) else {
            saved.add_folder(&entry.path).ok()?;
            continue;
        };
        let mut to = saved.add_file(&entry.path).ok()?;
        loop {
            match from.read(&mut block).ok()? {
                0 => break,
                count => to.write_all(&block[..count]).ok()?,
            }
        }
        let modified = Duration::from_millis(entry.modified_ms.unwrap_or_default());
        if let Some(time) = UNIX_EPOCH.checked_add(modified)
            && entry.modified_ms.is_some()
        {
            // Not every disk can keep every time.
            let _ = to.set_modified(time);
        }
    }
    Some(saved)
}
