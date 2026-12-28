//! Where updates are published, and the names of the files there.
//!
//! Nothing here can be changed while a program runs. To test against another server, edit these
//! constants in a throwaway checkout.

use crate::Version;

/// "owner/repo". Leave empty to disable updates.
pub const UPDATE_REPO: &str = "landonbakken/WR-Connect";

/// The site that serves [`UPDATE_REPO`].
pub const UPDATE_SITE: &str = "https://github.com";

pub const MANIFEST_FILE: &str = "release-manifest.json";
pub const SIGNATURE_FILE: &str = "release-manifest.json.sig";
/// The host program, both as a release file and once installed.
pub const HOST_FILE: &str = "wr-connect-host.exe";
/// The Windows client with its libraries, as one program that installs it.
pub const CLIENT_SETUP_FILE: &str = "WR-Connect-Setup.exe";
/// The licences of everything in the programs. Not in the manifest, because no program fetches it.
pub const NOTICES_FILE: &str = "WR-Connect-Notices.txt";

/// Largest downloads allowed. Stop reading as soon as one is passed.
pub const MAX_MANIFEST_BYTES: u64 = 64 * 1024;
pub const MAX_SIGNATURE_BYTES: u64 = 4 * 1024;
pub const MAX_PACKAGE_BYTES: u64 = 200 * 1024 * 1024;

/// The git tag and GitHub release name of a version, such as `v0.1.0`.
pub fn release_tag(version: Version) -> String {
    format!("v{version}")
}

/// Address of [`MANIFEST_FILE`] or [`SIGNATURE_FILE`] in the latest release.
/// `None` when updates are disabled, which is not an error.
pub fn latest_url(file: &str) -> Option<String> {
    url("latest/download", file)
}

/// Address of a package in one exact release, so that a release published between two downloads
/// cannot mix files. Use the version and file name from the verified manifest.
pub fn package_url(version: Version, file: &str) -> Option<String> {
    url(&format!("download/{}", release_tag(version)), file)
}

fn url(folder: &str, file: &str) -> Option<String> {
    (!UPDATE_REPO.is_empty())
        .then(|| format!("{UPDATE_SITE}/{UPDATE_REPO}/releases/{folder}/{file}"))
}
