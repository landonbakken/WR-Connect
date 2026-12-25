//! Finds the installed versions and checks that their programs are whole and unchanged.

use crate::Version;
use crate::layout::Layout;
use crate::manifest::{is_sha256, sha256};
use crate::source::MAX_PACKAGE_BYTES;
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Take};
use std::path::Path;
use std::time::Duration;

/// Why a file on disk cannot be used. Turns into its plain-English text with `into()` or `?`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// The file is there but cannot be read now, for example because antivirus or a backup has
    /// it open. It may be fine, so try again for up to [`RETRY_FOR`] before giving up on it.
    Temporary(String),
    /// Missing or damaged. Trying again does not help.
    Damaged(String),
}

/// How long to keep trying after a [`Problem::Temporary`].
pub const RETRY_FOR: Duration = Duration::from_secs(2 * 60);
/// Time between those tries.
pub const RETRY_EVERY: Duration = Duration::from_secs(5);

impl Problem {
    pub(crate) fn from_io(e: &std::io::Error, text: String) -> Self {
        if e.kind() == ErrorKind::NotFound {
            Self::Damaged(text)
        } else {
            Self::Temporary(text)
        }
    }

    fn map(self, change: impl FnOnce(String) -> String) -> Self {
        match self {
            Self::Temporary(why) => Self::Temporary(change(why)),
            Self::Damaged(why) => Self::Damaged(change(why)),
        }
    }
}

impl From<Problem> for String {
    fn from(problem: Problem) -> String {
        match problem {
            Problem::Temporary(why) | Problem::Damaged(why) => why,
        }
    }
}

/// Succeeds only if this version's program exists and matches its recorded hash. Use it right
/// before every start. Links are refused.
pub fn check_program(layout: &Layout, version: Version) -> Result<(), Problem> {
    check(layout, version).map_err(|problem| {
        problem.map(|why| format!("Installed version {version} cannot be used: {why}."))
    })
}

fn check(layout: &Layout, version: Version) -> Result<(), Problem> {
    let unreadable = |what: &str, e| Problem::from_io(&e, format!("{what} cannot be read ({e})"));
    let folder = fs::symlink_metadata(layout.version_folder(version))
        .map_err(|e| unreadable("its folder", e))?;
    if !folder.is_dir() {
        return Err(Problem::Damaged("its folder is not a real folder".into()));
    }
    let mut recorded = Vec::new();
    open_file(&layout.host_hash(version), 64)
        .map_err(|e| unreadable("its hash file", e))?
        .ok_or_else(|| Problem::Damaged("its hash file is not a file, or too large".into()))?
        .read_to_end(&mut recorded)
        .map_err(|e| unreadable("its hash file", e))?;
    if !is_sha256(&recorded) {
        return Err(Problem::Damaged("its hash file is damaged".into()));
    }
    let program = open_file(&layout.host_exe(version), MAX_PACKAGE_BYTES)
        .map_err(|e| unreadable("its program", e))?
        .ok_or_else(|| Problem::Damaged("its program is not a file, or too large".into()))?;
    let actual = sha256(program).map_err(|e| unreadable("its program", e))?;
    if actual.as_bytes() != recorded {
        return Err(Problem::Damaged(
            "its program does not match its hash".into(),
        ));
    }
    Ok(())
}

/// Opens a real file of at most `limit` bytes, or `None` if it is something else or larger.
/// Never reads more than one byte past that.
fn open_file(path: &Path, limit: u64) -> std::io::Result<Option<Take<File>>> {
    let info = fs::symlink_metadata(path)?;
    if !info.is_file() || info.len() > limit {
        return Ok(None);
    }
    Ok(Some(File::open(path)?.take(limit + 1)))
}

/// Every real folder named after a version, newest first, whether usable or not.
pub(crate) fn version_folders(layout: &Layout) -> Result<Vec<Version>, Problem> {
    let entries: Vec<fs::DirEntry> =
        match fs::read_dir(layout.versions_folder()).and_then(|entries| entries.collect()) {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => {
                let why = format!("The installed versions cannot be listed: {e}.");
                return Err(Problem::Temporary(why));
            }
        };
    let mut versions: Vec<Version> = entries
        .into_iter()
        // This does not follow links, so a link is not a folder here.
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
        .collect();
    versions.sort_unstable_by(|a, b| b.cmp(a));
    Ok(versions)
}
