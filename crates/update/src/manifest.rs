//! The signed list of files in a release, and the checks on a download.

use crate::keys::{PUBLIC_KEYS, PublicKeys};
use crate::source::{MAX_MANIFEST_BYTES, MAX_PACKAGE_BYTES, MAX_SIGNATURE_BYTES};
use crate::{Outcome, PRODUCT, Version};
use minisign_verify::{Error, PublicKey, Signature};
use serde::de::{Error as _, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Read;

/// The only manifest format this version understands.
pub const MANIFEST_FORMAT: u32 = 1;

/// Name of the package holding the host's single `.exe`.
pub const HOST_PACKAGE: &str = "host-windows-x64";

/// Name of the package holding the Windows client's setup program.
pub const CLIENT_PACKAGE: &str = "client-windows-x64";

/// Longest [`Package::file`] in bytes.
pub const MAX_FILE_NAME_BYTES: usize = 100;

/// Contents of `release-manifest.json`, written by the release command.
///
/// Unknown fields and unknown package names are ignored, so later releases can add to it. But
/// every package, known or not, must have the three fields of [`Package`] and pass the checks in
/// [`verify_manifest`], or installed keepers refuse the whole release. So does a package name
/// that is listed twice.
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
    #[serde(deserialize_with = "unique_packages")]
    pub packages: BTreeMap<String, Package>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Package {
    /// The name of the release file, used only in its download address: 1 to
    /// [`MAX_FILE_NAME_BYTES`] of `A-Z a-z 0-9 . _ -`, not starting with a dot. Never used as a
    /// name on disk: the host package is always saved as [`crate::source::HOST_FILE`].
    pub file: String,
    /// Exact size in bytes.
    pub size: u64,
    /// 64 lowercase hex digits, as made by [`sha256`].
    pub sha256: String,
}

/// Without this, the last of two packages with the same name would silently win.
fn unique_packages<'de, D: Deserializer<'de>>(
    input: D,
) -> Result<BTreeMap<String, Package>, D::Error> {
    struct Packages;
    impl<'de> Visitor<'de> for Packages {
        type Value = BTreeMap<String, Package>;

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("packages by name")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut packages = BTreeMap::new();
            while let Some((name, package)) = map.next_entry::<String, Package>()? {
                if packages.contains_key(&name) {
                    return Err(A::Error::custom(format!(
                        "the {name:?} package is listed twice"
                    )));
                }
                packages.insert(name, package);
            }
            Ok(packages)
        }
    }
    input.deserialize_map(Packages)
}

impl Manifest {
    pub fn package(&self, name: &str) -> Outcome<&Package> {
        self.packages
            .get(name)
            .ok_or_else(|| format!("The release has no \"{name}\" package."))
    }

    /// The exact bytes to sign and publish. Fails if installed programs would refuse them.
    pub fn to_bytes(&self) -> Outcome<Vec<u8>> {
        self.check()?;
        let bytes = serde_json::to_vec_pretty(self)
            .map_err(|e| format!("The release manifest could not be written: {e}."))?;
        check_size(&bytes, MAX_MANIFEST_BYTES, "release manifest")?;
        Ok(bytes)
    }

    fn check(&self) -> Outcome<()> {
        check_kind(self.format, &self.product)?;
        for (name, package) in &self.packages {
            package
                .check()
                .map_err(|why| format!("The release's {name:?} package {why}."))?;
        }
        Ok(())
    }
}

impl Package {
    /// The reason completes the sentence "The package ...".
    fn check(&self) -> Outcome<()> {
        let name_byte = |b: u8| b.is_ascii_alphanumeric() || b"._-".contains(&b);
        if self.file.is_empty()
            || self.file.len() > MAX_FILE_NAME_BYTES
            || self.file.starts_with('.')
            || !self.file.bytes().all(name_byte)
        {
            return Err("has a file name that is not allowed".into());
        }
        if self.size > MAX_PACKAGE_BYTES {
            return Err(format!(
                "is {} bytes, more than the {MAX_PACKAGE_BYTES} allowed",
                self.size
            ));
        }
        if !is_sha256(self.sha256.as_bytes()) {
            return Err("has a SHA-256 that is not 64 lowercase hex digits".into());
        }
        Ok(())
    }
}

/// A manifest whose signature and contents have been checked against [`PUBLIC_KEYS`]. Only
/// [`verify_manifest`] makes one. Code that installs updates must take this type, never a plain
/// [`Manifest`], which anyone can make.
#[derive(Debug, Clone)]
pub struct VerifiedManifest(Manifest);

impl VerifiedManifest {
    pub fn version(&self) -> Version {
        self.0.version
    }

    pub fn package(&self, name: &str) -> Outcome<&Package> {
        self.0.package(name)
    }
}

/// Checks a downloaded manifest against its signature file, using either of [`PUBLIC_KEYS`].
///
/// In this order:
/// 1. Refuses everything unless [`PublicKeys::check`] passes, so both keys must be valid even
///    though one signature is enough.
/// 2. Checks the signature over the exact bytes, before they are parsed. Legacy (not prehashed)
///    minisign signatures are refused. The trusted comment is never used for any decision.
/// 3. Checks the format and product, and for every package the size (at most
///    [`MAX_PACKAGE_BYTES`]), the form of the hash, and the file name.
///
/// It does not compare versions: [`crate::state::State::check_newer`] does.
pub fn verify_manifest(manifest: &[u8], signature: &[u8]) -> Outcome<VerifiedManifest> {
    verify(manifest, signature, &PUBLIC_KEYS).map(VerifiedManifest)
}

/// The same checks as [`verify_manifest`] with other keys. For tests only: the result is a plain
/// [`Manifest`], never a [`VerifiedManifest`].
pub fn verify_with_test_keys(
    manifest: &[u8],
    signature: &[u8],
    keys: &PublicKeys,
) -> Outcome<Manifest> {
    verify(manifest, signature, keys)
}

fn verify(manifest: &[u8], signature: &[u8], keys: &PublicKeys) -> Outcome<Manifest> {
    keys.check()?;
    check_size(manifest, MAX_MANIFEST_BYTES, "release manifest")?;
    check_size(signature, MAX_SIGNATURE_BYTES, "release signature")?;
    verify_signature(manifest, signature, keys)?;

    // Read first on its own, because everything else may differ in another format.
    #[derive(Deserialize)]
    struct Kind {
        format: u32,
        product: String,
    }
    let unreadable = |e| format!("The release manifest is signed but cannot be read: {e}.");
    let kind: Kind = serde_json::from_slice(manifest).map_err(unreadable)?;
    check_kind(kind.format, &kind.product)?;
    let manifest: Manifest = serde_json::from_slice(manifest).map_err(unreadable)?;
    manifest.check()?;
    Ok(manifest)
}

fn verify_signature(manifest: &[u8], signature: &[u8], keys: &PublicKeys) -> Outcome<()> {
    let signature = std::str::from_utf8(signature)
        .ok()
        .and_then(|text| Signature::decode(text).ok())
        .ok_or("The release signature file is damaged or not a minisign signature.")?;
    let mut why = "The release is not signed with either of this program's signing keys.";
    for key in [keys.main, keys.backup] {
        match PublicKey::from_base64(key).and_then(|key| key.verify(manifest, &signature, false)) {
            Ok(()) => return Ok(()),
            Err(Error::UnexpectedKeyId) => {}
            Err(Error::UnexpectedAlgorithm) => {
                why = "The release has an old or unsupported kind of signature.";
            }
            Err(_) => why = "The release signature does not match the release manifest.",
        }
    }
    Err(why.into())
}

fn check_kind(format: u32, product: &str) -> Outcome<()> {
    if format != MANIFEST_FORMAT {
        return Err(format!(
            "The release manifest has format {format}, but this program only understands \
             {MANIFEST_FORMAT}."
        ));
    }
    if product != PRODUCT {
        return Err(format!("The release is not for {PRODUCT}."));
    }
    Ok(())
}

fn check_size(bytes: &[u8], limit: u64, what: &str) -> Outcome<()> {
    if bytes.len() as u64 > limit {
        return Err(format!(
            "The {what} is larger than the {limit} bytes allowed."
        ));
    }
    Ok(())
}

/// Checks a package's exact size and SHA-256. Stops reading once it is too long.
/// Give it the saved copy in the protected folder, not the download stream.
pub fn verify_package(package: &Package, content: impl Read) -> Outcome<()> {
    package
        .check()
        .map_err(|why| format!("The update {why}."))?;
    let limit = package.size + 1;
    let mut content = content.take(limit);
    let hash =
        sha256(&mut content).map_err(|e| format!("The downloaded update cannot be read: {e}."))?;
    let size = limit - content.limit();
    if size > package.size {
        return Err(format!(
            "The downloaded update is larger than the {} bytes in the release manifest.",
            package.size
        ));
    }
    if size < package.size {
        return Err(format!(
            "The downloaded update is incomplete: {size} of {} bytes.",
            package.size
        ));
    }
    if hash != package.sha256 {
        return Err("The downloaded update does not match its SHA-256 in the manifest.".into());
    }
    Ok(())
}

pub(crate) fn is_sha256(text: &[u8]) -> bool {
    text.len() == 64 && text.iter().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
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
