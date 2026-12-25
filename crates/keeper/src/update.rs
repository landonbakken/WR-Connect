//! Checks for a new release, downloads it and writes its version folder.
//!
//! [`check`] runs on its own thread and only ever writes [`temporary_file`]. The version folder
//! is written afterwards by [`INSTALL_STEPS`] on the supervisor's thread, which also starts the
//! hosts, so a folder never changes between the check of a program and its start.

use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;
use windows::Win32::Storage::FileSystem::{
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};
use windows::core::HSTRING;
use wr_connect_update::layout::Layout;
use wr_connect_update::manifest::{
    HOST_PACKAGE, MAX_FILE_NAME_BYTES, Package, verify_manifest, verify_package,
};
use wr_connect_update::source::{
    MANIFEST_FILE, MAX_MANIFEST_BYTES, MAX_PACKAGE_BYTES, MAX_SIGNATURE_BYTES, SIGNATURE_FILE,
    latest_url, package_url,
};
use wr_connect_update::state::State;
use wr_connect_update::{Outcome, Version};

/// First word of the command line of the download helper.
const FETCH_ARGUMENT: &str = "fetch";

/// The only things that can be downloaded. The helper is told which one, never an address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Download {
    Manifest,
    Signature,
    Package { version: Version, file: String },
}

impl Download {
    /// The helper's command line.
    pub fn to_words(&self) -> String {
        match self {
            Self::Manifest => format!("{FETCH_ARGUMENT} manifest"),
            Self::Signature => format!("{FETCH_ARGUMENT} signature"),
            // The manifest check allows only letters, digits and "._-", so it needs no quotes.
            Self::Package { version, file } => format!("{FETCH_ARGUMENT} package {version} {file}"),
        }
    }

    pub fn from_words(words: &[&str]) -> Option<Self> {
        match words {
            [FETCH_ARGUMENT, "manifest"] => Some(Self::Manifest),
            [FETCH_ARGUMENT, "signature"] => Some(Self::Signature),
            [FETCH_ARGUMENT, "package", version, file] => {
                let allowed = |b: u8| b.is_ascii_alphanumeric() || b"._-".contains(&b);
                let good = file.len() <= MAX_FILE_NAME_BYTES
                    && !file.starts_with('.')
                    && file.bytes().all(allowed);
                Some(Self::Package {
                    version: version.parse().ok()?,
                    file: good.then(|| (*file).into())?,
                })
            }
            _ => None,
        }
    }

    /// `None` when updates are turned off.
    pub fn url(&self) -> Option<String> {
        match self {
            Self::Manifest => latest_url(MANIFEST_FILE),
            Self::Signature => latest_url(SIGNATURE_FILE),
            Self::Package { version, file } => package_url(*version, file),
        }
    }

    pub fn max_bytes(&self) -> u64 {
        match self {
            Self::Manifest => MAX_MANIFEST_BYTES,
            Self::Signature => MAX_SIGNATURE_BYTES,
            Self::Package { .. } => MAX_PACKAGE_BYTES,
        }
    }

    /// Longest time for the whole download.
    pub fn time_limit(&self) -> Duration {
        match self {
            Self::Manifest | Self::Signature => Duration::from_secs(2 * 60),
            Self::Package { .. } => Duration::from_secs(30 * 60),
        }
    }
}

pub trait Fetch: Send + Sync + 'static {
    /// Writes the whole file to `out`, or fails. Must stop at [`Download::max_bytes`] and
    /// [`Download::time_limit`].
    fn fetch(&self, what: &Download, out: &mut dyn Write) -> Outcome<()>;
}

/// The host package of a release whose signature was checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    pub package: Package,
}

/// Checks a manifest and its signature. Always [`verified`], except in tests, which have no
/// private key for the real one.
pub type Verify = fn(manifest: &[u8], signature: &[u8]) -> Outcome<Release>;

pub fn verified(manifest: &[u8], signature: &[u8]) -> Outcome<Release> {
    let manifest = verify_manifest(manifest, signature)?;
    Ok(Release {
        version: manifest.version(),
        package: manifest.package(HOST_PACKAGE)?.clone(),
    })
}

/// The result of a check that worked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    /// Nothing to install, and why.
    Nothing(String),
    /// Downloaded to [`temporary_file`], flushed and checked.
    Ready(Release),
    /// Downloaded, but its size or hash is wrong, and why. It was deleted.
    Refused(Version, String),
}

/// Where a download is written. In the admin-only program folder, so nobody can swap it, and on
/// the same disk as the version folders, so it can be renamed into one. There is only one, so
/// leftovers never pile up.
pub fn temporary_file(layout: &Layout) -> PathBuf {
    layout.program_folder.join("wr-connect-host.exe.new")
}

pub fn delete_temporary_file(layout: &Layout) {
    let _ = fs::remove_file(temporary_file(layout));
}

/// `state` is `None` when no version is usable. Then any version is accepted.
pub fn check(
    layout: &Layout,
    fetch: &dyn Fetch,
    verify: Verify,
    state: Option<&State>,
) -> Outcome<Found> {
    if Download::Manifest.url().is_none() {
        return Ok(Found::Nothing("Updates are turned off.".into()));
    }
    let mut manifest = Vec::new();
    fetch.fetch(&Download::Manifest, &mut manifest)?;
    let mut signature = Vec::new();
    fetch.fetch(&Download::Signature, &mut signature)?;
    let release = verify(&manifest, &signature)?;
    if let Some(state) = state
        && let Err(why) = state.check_newer(release.version)
    {
        return Ok(Found::Nothing(why));
    }
    let result = download(layout, fetch, &release).map(|()| {
        match verify_saved(&release.package, &temporary_file(layout)) {
            Ok(()) => Found::Ready(release),
            Err(why) => Found::Refused(release.version, why),
        }
    });
    if !matches!(result, Ok(Found::Ready(_))) {
        delete_temporary_file(layout);
    }
    result
}

fn download(layout: &Layout, fetch: &dyn Fetch, release: &Release) -> Outcome<()> {
    let mut file = File::create(temporary_file(layout)).map_err(could_not_write)?;
    // Takes the space now, so that a full disk is noticed before anything is downloaded.
    file.set_len(release.package.size)
        .map_err(could_not_write)?;
    let what = Download::Package {
        version: release.version,
        file: release.package.file.clone(),
    };
    let mut counted = Counted {
        file: &mut file,
        written: 0,
    };
    fetch.fetch(&what, &mut counted)?;
    let written = counted.written;
    file.set_len(written).map_err(could_not_write)?;
    file.sync_all().map_err(could_not_write)
}

struct Counted<'a> {
    file: &'a mut File,
    written: u64,
}

impl Write for Counted<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let count = self.file.write(bytes)?;
        self.written += count as u64;
        Ok(count)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

fn verify_saved(package: &Package, path: &Path) -> Outcome<()> {
    let file =
        File::open(path).map_err(|e| format!("The downloaded update cannot be read: {e}."))?;
    verify_package(package, file)
}

pub fn could_not_write(e: std::io::Error) -> String {
    if e.kind() == ErrorKind::StorageFull {
        "The update could not be saved, because the disk is full.".into()
    } else {
        format!("The update could not be saved: {e}.")
    }
}

type Step = fn(&Layout, &Release) -> Outcome<()>;

/// Turns the checked temporary file into a version folder, in the order that
/// [`wr_connect_update::layout`] gives. Power can fail after any of them: until the last one the
/// folder has no hash file, so it is not usable and is written again.
pub const INSTALL_STEPS: [Step; 4] = [remove_hash, move_program, verify_program, write_hash];

fn remove_hash(layout: &Layout, release: &Release) -> Outcome<()> {
    fs::create_dir_all(layout.version_folder(release.version)).map_err(could_not_write)?;
    retry(
        || match fs::remove_file(layout.host_hash(release.version)) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        },
    )
}

fn move_program(layout: &Layout, release: &Release) -> Outcome<()> {
    let from = HSTRING::from(temporary_file(layout).as_os_str());
    let to = HSTRING::from(layout.host_exe(release.version).as_os_str());
    let flags = MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH;
    // SAFETY: both strings outlive the call.
    retry(|| unsafe { MoveFileExW(&from, &to, flags) }.map_err(Into::into))
}

fn verify_program(layout: &Layout, release: &Release) -> Outcome<()> {
    verify_saved(&release.package, &layout.host_exe(release.version))
}

fn write_hash(layout: &Layout, release: &Release) -> Outcome<()> {
    retry(|| {
        let mut file = File::create(layout.host_hash(release.version))?;
        file.write_all(release.package.sha256.as_bytes())?;
        file.sync_all()
    })
}

/// Tries for about 5 seconds, because antivirus often opens a program that was just written.
fn retry(mut action: impl FnMut() -> std::io::Result<()>) -> Outcome<()> {
    let mut result = action();
    for _ in 0..20 {
        match &result {
            Err(e) if e.kind() != ErrorKind::StorageFull => {}
            _ => break,
        }
        std::thread::sleep(Duration::from_millis(250));
        result = action();
    }
    result.map_err(could_not_write)
}
