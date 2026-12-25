//! Finds the installed versions and checks that their programs are whole and unchanged.

use crate::layout::Layout;
use crate::manifest::{is_sha256, sha256};
use crate::source::MAX_PACKAGE_BYTES;
use crate::{Outcome, Version};
use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::path::Path;

/// Succeeds only if this version's program exists and matches its recorded hash. Use it right
/// before every start. Links are refused.
pub fn check_program(layout: &Layout, version: Version) -> Outcome<()> {
    let problem = |why: String| format!("Installed version {version} cannot be used: {why}.");
    let folder = fs::symlink_metadata(layout.version_folder(version));
    if !folder.is_ok_and(|folder| folder.is_dir()) {
        return Err(problem("its folder is missing".into()));
    }
    let mut recorded = Vec::new();
    open_file(&layout.host_hash(version), 64)
        .and_then(|mut file| file.read_to_end(&mut recorded))
        .map_err(|e| problem(format!("its hash file cannot be read ({e})")))?;
    if !is_sha256(&recorded) {
        return Err(problem("its hash file is damaged".into()));
    }
    let actual = open_file(&layout.host_exe(version), MAX_PACKAGE_BYTES)
        .and_then(sha256)
        .map_err(|e| problem(format!("its program cannot be read ({e})")))?;
    if actual.as_bytes() != recorded {
        return Err(problem("its program does not match its hash".into()));
    }
    Ok(())
}

/// Opens a real file of at most `limit` bytes. Never reads more than one byte past that.
fn open_file(path: &Path, limit: u64) -> std::io::Result<impl Read> {
    let info = fs::symlink_metadata(path)?;
    if !info.is_file() || info.len() > limit {
        return Err(std::io::Error::other("not a file, or too large"));
    }
    Ok(File::open(path)?.take(limit + 1))
}

/// Every real folder named after a version, newest first, whether usable or not.
pub(crate) fn version_folders(layout: &Layout) -> Outcome<Vec<Version>> {
    let entries = match fs::read_dir(layout.versions_folder()) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("The installed versions cannot be listed: {e}.")),
    };
    let mut versions: Vec<Version> = entries
        .flatten()
        // This does not follow links, so a link is not a folder here.
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
        .collect();
    versions.sort_unstable_by(|a, b| b.cmp(a));
    Ok(versions)
}

/// Every version that passes [`check_program`], newest first, each checked only when asked for.
pub(crate) fn usable_versions(layout: &Layout) -> Outcome<impl Iterator<Item = Version>> {
    Ok(version_folders(layout)?
        .into_iter()
        .filter(|version| check_program(layout, *version).is_ok()))
}
