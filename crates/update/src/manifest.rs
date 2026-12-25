//! The signed list of files in a release, and the checks on a download.

use crate::keys::PublicKeys;
use crate::{Outcome, Version, not_built_yet};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Read;

/// The only manifest format this version understands.
pub const MANIFEST_FORMAT: u32 = 1;

/// Name of the package holding the host's single `.exe`.
pub const HOST_PACKAGE: &str = "host-windows-x64";

/// Contents of `release-manifest.json`, written by the release command.
///
/// Unknown fields and unknown package names are ignored, so later releases can add to it.
/// An unknown `format` is refused. Changing the meaning of a field needs a new format, which
/// installed keepers will refuse, so avoid it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// Always [`MANIFEST_FORMAT`].
    pub format: u32,
    /// Always [`crate::PRODUCT`], so a file signed for something else is refused.
    pub product: String,
    pub version: Version,
    /// Package name, such as [`HOST_PACKAGE`], to its file.
    pub packages: BTreeMap<String, Package>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Package {
    /// A plain file name with no folder.
    pub file: String,
    /// Exact size in bytes.
    pub size: u64,
    /// 64 lowercase hex digits, as made by [`sha256`].
    pub sha256: String,
}

/// A manifest whose signature and contents have been checked. Only [`verify_manifest`] makes one.
#[derive(Debug, Clone)]
pub struct VerifiedManifest(Manifest);

impl VerifiedManifest {
    pub fn version(&self) -> Version {
        self.0.version
    }

    pub fn package(&self, name: &str) -> Outcome<&Package> {
        self.0
            .packages
            .get(name)
            .ok_or_else(|| format!("The release has no \"{name}\" package."))
    }
}

/// Checks a downloaded manifest against its signature file, using either key.
///
/// The signature is checked over the exact bytes before they are parsed. Then the format,
/// product, sizes (at most [`crate::source::MAX_PACKAGE_BYTES`]), hashes and file names are
/// checked. It does not compare versions: [`crate::state::State::check_newer`] does.
///
/// NOT BUILT YET: always fails.
pub fn verify_manifest(
    _manifest: &[u8],
    _signature: &[u8],
    _keys: &PublicKeys,
) -> Outcome<VerifiedManifest> {
    not_built_yet("Checking the update signature")
}

/// Checks a package's exact size and SHA-256. Stops reading once it is too long.
/// Give it the saved copy in the protected folder, not the download stream.
///
/// NOT BUILT YET: always fails.
pub fn verify_package(_package: &Package, _content: impl Read) -> Outcome<()> {
    not_built_yet("Checking the downloaded update")
}

/// SHA-256 as 64 lowercase hex digits, the form used in the manifest and in
/// [`crate::layout::HASH_FILE`].
pub fn sha256(mut content: impl Read) -> std::io::Result<String> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        match content.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => hasher.update(&buffer[..count]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}
