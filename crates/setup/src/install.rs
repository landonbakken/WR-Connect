//! Installing the client. Until `current.txt` is replaced, the version that was there still starts.

use crate::files::{
    check_folder, holds, remove_file_if_there, remove_if_empty, replace, retry, write_flushed,
};
use crate::package::{File, is_plain};
use crate::windows_parts::{Entry, save_shortcut, write_entry};
use std::fs;
use std::io::{ErrorKind, Read};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use wr_connect_update::client::{Trial, Tried};
use wr_connect_update::layout::{
    CLIENT_FILE, CONTENTS_FILE, ClientLayout, GUEST_FILE, STARTER_FILE,
};
use wr_connect_update::manifest::sha256;
use wr_connect_update::{Outcome, PRODUCT, Version};

/// Everything that is changed on this computer. Tests give others.
pub struct Places {
    pub layout: ClientLayout,
    /// The settings, the host key and the copied files. Only uninstalling touches it, if asked.
    pub data_folder: PathBuf,
    /// The shortcut in the Start menu.
    pub shortcut: PathBuf,
    /// The entry in Windows' list of apps, below `HKEY_CURRENT_USER`.
    pub entry: String,
}

/// `ERROR_SHARING_VIOLATION`: another program has the file open, or Windows runs it.
const IN_USE: i32 = 32;

/// Who wants it installed.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum By {
    /// The user started the setup program.
    Hand,
    /// The client. It leaves the starter as it is, see [`wr_connect_update::client`].
    Update,
}

pub fn install(places: &Places, version: Version, package: &[File], by: By) -> Outcome<()> {
    let layout = &places.layout;
    let versions = layout.versions_folder();
    // Before anything is made in them, and after.
    check_folder(&layout.program_folder)?;
    check_folder(&versions)?;
    fs::create_dir_all(&versions)
        .map_err(|e| format!("Could not create {}: {e}.", versions.display()))?;
    let _lock = lock(layout)?;
    match by {
        By::Hand => refuse_if_open(layout)?,
        // It is just ending, which can take long on a busy computer.
        By::Update => (0..3)
            .map(|_| refuse_if_open(layout))
            .find(Result::is_ok)
            .unwrap_or_else(|| refuse_if_open(layout))?,
    }
    let before = current(layout).filter(|version| layout.client_exe(*version).is_file());
    if let Some(newer) = before.filter(|before| *before > version) {
        return Err(format!(
            "{PRODUCT} {newer} is already installed, and is newer than this {version}. Nothing \
             was changed. Start it from the Start menu."
        ));
    }
    // Never one that has not shown yet that it starts, if there is a better one.
    let previous = trial(layout)
        .filter(|trial| Some(trial.version) == current(layout))
        .map(|trial| trial.previous)
        .filter(|previous| layout.client_exe(*previous).is_file())
        .or(before)
        .filter(|previous| *previous != version);

    let (starter, files): (Vec<_>, Vec<_>) =
        package.iter().partition(|file| file.name == STARTER_FILE);
    let starter = starter.first().ok_or("The starter is missing.")?;
    let contents = contents(&files)?;
    if !is_whole(&layout.version_folder(version), &files, &contents) {
        write_version(layout, version, &files, &contents)?;
    }
    let exe = layout.starter_exe();
    let keep = by == By::Update && exe.is_file();
    if !keep && !holds(&exe, &starter.bytes) {
        write_and_replace(&exe, &starter.bytes)?;
    }
    if let Some(previous) = previous {
        let trial = Trial {
            version,
            previous,
            tries: 0,
        };
        write_and_replace(&layout.trial_file(), trial.to_string().as_bytes())?;
    } else {
        remove_file_if_there(&layout.trial_file())?;
    }
    write_and_replace(&layout.current_file(), version.to_string().as_bytes())?;

    let unfinished = |why| {
        format!("{PRODUCT} {version} is installed, but this did not work:\n{why}\nTry it again.")
    };
    let size: usize = package.iter().map(|file| file.bytes.len()).sum();
    let entry = Entry {
        version,
        folder: &layout.program_folder,
        starter: &exe,
        size: size as u64,
    };
    write_entry(&places.entry, &entry).map_err(unfinished)?;
    save_shortcut(&places.shortcut, &exe).map_err(unfinished)?;

    // One that cannot be deleted now is deleted the next time.
    for (name, folder) in version_folders(&versions).unwrap_or_default() {
        let mut keep = [Some(version), previous].into_iter().flatten();
        if !keep.any(|version| name == version.to_string()) {
            let _ = remove_version(&folder);
        }
    }
    Ok(())
}

/// Held while something is installed or removed. Windows deletes the file at the end.
pub fn lock(layout: &ClientLayout) -> Outcome<fs::File> {
    const GENERIC_WRITE_AND_DELETE: u32 = 0x4001_0000;
    const DELETE_ON_CLOSE_AND_NO_LINKS: u32 = 0x0420_0000;
    fs::OpenOptions::new()
        .create(true)
        .write(true)
        .access_mode(GENERIC_WRITE_AND_DELETE)
        .share_mode(0)
        .custom_flags(DELETE_ON_CLOSE_AND_NO_LINKS)
        .open(layout.lock_file())
        .map_err(|e| match e.raw_os_error() {
            Some(IN_USE) => format!("{PRODUCT} is already being installed or removed."),
            _ => format!(
                "Could not write in {}: {e}.",
                layout.program_folder.display()
            ),
        })
}

/// Windows lets nobody write to a program that runs. The guest program ends a moment after its client.
pub fn refuse_if_open(layout: &ClientLayout) -> Outcome<()> {
    let folders = version_folders(&layout.versions_folder())?;
    let programs = folders
        .iter()
        .flat_map(|(_, folder)| [CLIENT_FILE, GUEST_FILE].map(|name| folder.join(name)));
    for exe in programs {
        // Tried for some seconds, because it may be closing, or a virus scanner reads it.
        let open = retry(|| match fs::OpenOptions::new().write(true).open(&exe) {
            Err(e) if e.raw_os_error() == Some(IN_USE) => Err(()),
            _ => Ok(()),
        });
        if open.is_err() {
            return Err(format!(
                "{PRODUCT} is open. Close its window, then try again. Nothing was changed."
            ));
        }
    }
    Ok(())
}

/// The version that the starter starts.
pub fn current(layout: &ClientLayout) -> Option<Version> {
    read(&layout.current_file())
}

pub fn trial(layout: &ClientLayout) -> Option<Trial> {
    read(&layout.trial_file())
}

/// `None` also if it is damaged. Then the version may be tried once more.
pub fn refused(layout: &ClientLayout) -> Option<Version> {
    read(&layout.refused_file())
}

/// The version whose setup program was started and did not say that it was done.
pub fn tried(layout: &ClientLayout) -> Option<Tried> {
    read(&layout.tried_file())
}

fn read<T: std::str::FromStr>(file: &Path) -> Option<T> {
    let mut text = String::new();
    let file = fs::File::open(file).ok()?;
    file.take(100).read_to_string(&mut text).ok()?;
    text.trim().parse().ok()
}

/// The folders of versions, also of half-written ones, with their names. Skips all else.
pub fn version_folders(versions: &Path) -> Outcome<Vec<(String, PathBuf)>> {
    if !check_folder(versions)? {
        return Ok(Vec::new());
    }
    let what = |e| format!("Could not list {}: {e}.", versions.display());
    let mut found = Vec::new();
    for entry in fs::read_dir(versions).map_err(what)? {
        let entry = entry.map_err(what)?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let version = name
            .strip_suffix(".new")
            .or_else(|| name.strip_suffix(".old"))
            .unwrap_or(&name);
        if version.parse::<Version>().is_ok() {
            found.push((name, entry.path()));
        }
    }
    Ok(found)
}

/// Deletes the files that a version folder lists as its own, and the folder if nothing else is in it.
/// The programs go first, so that nothing is deleted of a version that is running, and the list
/// goes last, so that this can be continued.
pub fn remove_version(folder: &Path) -> Outcome<()> {
    if !check_folder(folder)? {
        return Ok(());
    }
    let list = folder.join(CONTENTS_FILE);
    let mut text = String::new();
    match fs::File::open(&list).and_then(|file| file.take(64 * 1024).read_to_string(&mut text)) {
        Err(e) if e.kind() != ErrorKind::NotFound => {
            return Err(format!("Could not read {}: {e}.", list.display()));
        }
        _ => {}
    }
    let mut names: Vec<&str> = text
        .lines()
        .filter_map(|line| line.split_once("  "))
        .map(|(_, name)| name)
        .filter(|name| is_plain(name))
        .collect();
    names.sort_by_key(|name| (*name != CLIENT_FILE, *name != GUEST_FILE));
    for name in names {
        retry(|| remove_file_if_there(&folder.join(name)))?;
    }
    remove_file_if_there(&list)?;
    remove_if_empty(folder)
}

/// Puts it beside the file, then replaces that as a whole.
pub fn write_and_replace(path: &Path, bytes: &[u8]) -> Outcome<()> {
    let new = new_file(path);
    // Not written through a link that may be there.
    remove_file_if_there(&new)?;
    write_flushed(&new, bytes)?;
    replace(&new, path)
}

pub fn new_file(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".new");
    name.into()
}

fn write_version(
    layout: &ClientLayout,
    version: Version,
    files: &[&File],
    contents: &str,
) -> Outcome<()> {
    let (new, folder) = (
        layout.new_version_folder(version),
        layout.version_folder(version),
    );
    let blocked = |e, folder: &Path| {
        format!(
            "Could not write {}: {e}. If something in it is not from {PRODUCT}, remove that.",
            folder.display()
        )
    };
    remove_version(&new)?;
    let write = || {
        fs::create_dir(&new).map_err(|e| blocked(e, &new))?;
        write_flushed(&new.join(CONTENTS_FILE), contents.as_bytes())?;
        for file in files {
            write_flushed(&new.join(&file.name), &file.bytes)?;
        }
        // Only there if it is damaged, or was built from other code. It is moved away as a whole, so
        // that it stays if this fails, and so does a file in it that is not from here.
        let old = layout.versions_folder().join(format!("{version}.old"));
        remove_version(&old)?;
        let replaces = check_folder(&folder)?;
        if replaces {
            retry(|| fs::rename(&folder, &old)).map_err(|e| blocked(e, &old))?;
        }
        if let Err(e) = retry(|| fs::rename(&new, &folder)) {
            if replaces {
                let _ = fs::rename(&old, &folder);
            }
            return Err(blocked(e, &folder));
        }
        // Its own list may be what is damaged. `install` deletes the rest.
        for file in files.iter().filter(|_| replaces) {
            let _ = remove_file_if_there(&old.join(&file.name));
        }
        Ok(())
    };
    write().inspect_err(|_| {
        let _ = remove_version(&new);
    })
}

fn contents(files: &[&File]) -> Outcome<String> {
    files
        .iter()
        .map(|file| {
            let hash =
                sha256(&file.bytes[..]).map_err(|e| format!("Could not hash a file: {e}."))?;
            Ok(format!("{hash}  {}\n", file.name))
        })
        .collect()
}

fn is_whole(folder: &Path, files: &[&File], contents: &str) -> bool {
    check_folder(folder).is_ok_and(|there| there)
        && holds(&folder.join(CONTENTS_FILE), contents.as_bytes())
        && files
            .iter()
            .all(|file| holds(&folder.join(&file.name), &file.bytes))
}

/// `CREATE_NO_WINDOW`
const NO_WINDOW: u32 = 0x0800_0000;

/// Deletes the starter and its folder a moment after this program ended, because Windows does not
/// let a program delete itself. It leaves the folder if something else is in it.
///
/// It may be installed again before that. So nothing is deleted while a setup program holds the lock,
/// or once there is a current version again.
pub fn remove_starter_after_exit(layout: &ClientLayout, system32: &Path) -> Outcome<()> {
    let folder = &layout.program_folder;
    let name = folder.file_name().and_then(|name| name.to_str());
    let name = name.filter(|name| is_plain(name));
    let (Some(parent), Some(name)) = (folder.parent(), name) else {
        return Err("The program folder has an unexpected name.".into());
    };
    // Only fixed names are in the command, below the folder that it is started in.
    let exe = format!("{name}\\{STARTER_FILE}");
    let ping = system32.join("ping.exe");
    let script = format!(
        "for /l %i in (1,1,60) do @if exist {exe} if not exist {name}\\current.txt \
         ((if not exist {name}\\setup.lock del /f /q {exe}) & \"{}\" -n 2 127.0.0.1 >nul)",
        ping.display()
    );
    Command::new(system32.join("cmd.exe"))
        .raw_arg(format!("/d /e:on /v:off /s /c \"{script} & rmdir {name}\""))
        .current_dir(parent)
        .creation_flags(NO_WINDOW)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Could not delete {}: {e}.", layout.starter_exe().display()))
}
