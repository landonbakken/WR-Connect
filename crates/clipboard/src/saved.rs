//! Real files for the clipboard, because many programs cannot paste virtual ones. Each copy gets a new
//! folder below one of WR-Connect's own, which only the signed-in user can read. Its name is the time and
//! how large it is, by which it is deleted later.
//!
//! Nothing here follows a link: only folders that are no links are used, and what is in a new one was
//! made here.

use std::fs::{self, File, create_dir, remove_dir_all, symlink_metadata};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wr_connect_protocol::files::MAX_PATH_LEN;

use crate::files::Remote;

const KEEP: Duration = Duration::from_hours(7 * 24);
/// The most of all copies together. The oldest ones make room.
const MOST: u64 = 1024 * 1024 * 1024;
/// What a file or folder takes at least, so that empty ones cannot pile up either.
const LEAST_EACH: u64 = 4096;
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

    /// A new folder for one copy with files of these sizes, where a folder has none.
    pub fn start(&self, sizes: impl IntoIterator<Item = u64>) -> io::Result<Saved> {
        for folder in [&self.ours, &self.copies] {
            match create_dir(folder) {
                Err(why) if why.kind() != ErrorKind::AlreadyExists => return Err(why),
                _ if is_folder(folder) => {}
                _ => return Err(ErrorKind::NotADirectory.into()),
            }
        }
        let sizes = sizes.into_iter().map(|size| size.max(LEAST_EACH));
        let bytes = sizes.fold(0, u64::saturating_add);
        let mut time = since_1970(SystemTime::now());
        loop {
            let folder = self.copies.join(name(time, bytes));
            match new_private_folder(&folder) {
                Ok(()) => {
                    return Ok(Saved {
                        folder,
                        names: Vec::new(),
                        keep: false,
                    });
                }
                Err(why) if why.kind() == ErrorKind::AlreadyExists => time += 1,
                Err(why) => return Err(why),
            }
        }
    }

    /// The folders of copies that are too old, or too much together with all newer ones.
    pub fn surplus(&self, now: SystemTime) -> Vec<PathBuf> {
        let folders = self.is_there().then(|| fs::read_dir(&self.copies).ok());
        let folders = folders.flatten().into_iter().flatten().flatten();
        let ours = |folder: PathBuf| {
            let (time, bytes) = folder.file_name()?.to_str()?.split_once('-')?;
            let (time, bytes) = (time.parse().ok()?, bytes.parse().ok()?);
            let is_ours = folder.ends_with(name(time, bytes)) && is_folder(&folder);
            is_ours.then_some((time, bytes, folder))
        };
        let mut copies: Vec<(u64, u64, PathBuf)> =
            folders.filter_map(|entry| ours(entry.path())).collect();
        copies.sort_unstable_by(|a, b| b.cmp(a));
        let mut total = 0u64;
        let is_surplus = |(time, bytes, _): &(u64, u64, PathBuf)| {
            // Also what comes from a clock that was far ahead.
            let is_old = since_1970(now).abs_diff(*time) > KEEP.as_millis() as u64;
            if !is_old {
                total = total.saturating_add(*bytes);
            }
            is_old || total > MOST
        };
        let surplus = copies.into_iter().filter(is_surplus);
        surplus.map(|(.., folder)| folder).collect()
    }
}

/// The name of a copy from this time.
fn name(time: u64, bytes: u64) -> String {
    format!("{time}-{bytes}")
}

/// Deletes these [`Folder::surplus`] ones, but none with a file that is `used`.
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
    let sizes = remote.entries().iter().map(|entry| entry.size);
    let mut saved = folder.start(sizes).ok()?;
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
