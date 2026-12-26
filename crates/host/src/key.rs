//! The host key, in `host.key` in the data folder. Whoever has it can control this PC, so it is
//! never logged, and only SYSTEM and administrators can read the file.

/// Only SYSTEM and administrators, and nothing from the folder above.
pub const PERMISSIONS: &str = "O:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)";
pub const KEY_FILE: &str = "host.key";
/// Written first, then renamed. A leftover one was never used, and is replaced.
pub const NEW_KEY_FILE: &str = "host.key.new";

#[cfg(windows)]
pub use windows_only::{Found, data_folder, load_or_create};

#[cfg(windows)]
mod windows_only {
    use super::{KEY_FILE, NEW_KEY_FILE};
    use crate::files;
    use std::fs::{self, File};
    use std::io::{self, ErrorKind, Read, Write};
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use std::path::{Path, PathBuf};
    use windows::Win32::Foundation::{GENERIC_WRITE, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW,
        SDDL_REVISION_1, SE_FILE_OBJECT,
    };
    use windows::Win32::Security::Cryptography::{
        BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom,
    };
    use windows::Win32::Security::{
        IsWellKnownSid, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
        SECURITY_ATTRIBUTES, WinBuiltinAdministratorsSid, WinLocalSystemSid,
    };
    use windows::Win32::Storage::FileSystem::{
        CREATE_NEW, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_NONE, MOVEFILE_WRITE_THROUGH,
        MoveFileExW,
    };
    use windows::core::HSTRING;
    use wr_connect_protocol::handshake::HostKey;
    use wr_connect_update::Outcome;
    use wr_connect_update::layout::Layout;

    /// Much more than a key with any spacing.
    const MAX_KEY_BYTES: u64 = 1024;

    /// No `Debug`, like the key itself.
    pub struct Found {
        pub key: HostKey,
        /// There was none, so this one was just made.
        pub is_new: bool,
    }

    /// The folder that holds the key and the settings: the data folder, or the keeper's spare one
    /// while the data folder cannot be trusted, as [`wr_connect_update::layout`] describes.
    pub fn data_folder(layout: &Layout) -> Outcome<PathBuf> {
        if is_trusted(&layout.data_folder)? {
            return Ok(layout.data_folder.clone());
        }
        // Only administrators can write in the program folder, so this needs no other check.
        let spare = layout.program_folder.join("data");
        if files::check_folder(&spare)? {
            return Ok(spare);
        }
        Err(format!(
            "{} is missing, or somebody else made it. Install or repair WR-Connect first.",
            layout.data_folder.display()
        ))
    }

    /// A real folder of administrators or SYSTEM. The same test as the keeper's.
    fn is_trusted(folder: &Path) -> Outcome<bool> {
        if !matches!(files::check_folder(folder), Ok(true)) {
            return Ok(false);
        }
        let mut owner = PSID::default();
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: valid out pointers. The owner points into the descriptor, which is freed after
        // its last use.
        unsafe {
            GetNamedSecurityInfoW(
                &HSTRING::from(folder.as_os_str()),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION,
                Some(&mut owner),
                None,
                None,
                None,
                &mut descriptor,
            )
            .ok()
            .map_err(|e| format!("Could not check {}: {e}", folder.display()))?;
            let trusted = IsWellKnownSid(owner, WinBuiltinAdministratorsSid).as_bool()
                || IsWellKnownSid(owner, WinLocalSystemSid).as_bool();
            LocalFree(Some(HLOCAL(descriptor.0)));
            Ok(trusted)
        }
    }

    /// Reads the key, or makes one if there is none. A damaged file is an error and stays as it
    /// is, because a new key would shut out every computer that has the old one. `permissions`
    /// is [`super::PERMISSIONS`], except in tests.
    pub fn load_or_create(folder: &Path, permissions: &str) -> Outcome<Found> {
        let path = folder.join(KEY_FILE);
        if let Some(key) = load(&path)? {
            return Ok(Found { key, is_new: false });
        }
        if let Some(key) = create(folder, permissions)? {
            return Ok(Found { key, is_new: true });
        }
        // Another copy of this program was quicker, and its key counts.
        let key = load(&path)?.ok_or("The host key was deleted just now. Try again.")?;
        Ok(Found { key, is_new: false })
    }

    fn load(path: &Path) -> Outcome<Option<HostKey>> {
        let what = |e| format!("Could not read the host key in {}: {e}", path.display());
        let file = match File::open(path) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            file => file.map_err(what)?,
        };
        let mut bytes = Vec::new();
        file.take(MAX_KEY_BYTES)
            .read_to_end(&mut bytes)
            .map_err(what)?;
        // Neither error repeats any of the text.
        std::str::from_utf8(&bytes)
            .map_err(|_| "It is not text.".to_string())
            .and_then(str::parse)
            .map(Some)
            .map_err(|why| {
                format!(
                    "The host key in {} is damaged: {why} It was not replaced, because a new key \
                     shuts out every computer that has the old one. To make a new key anyway, \
                     delete that file, then show the key and enter it on each computer again.",
                    path.display()
                )
            })
    }

    /// Returns `None` if a key appeared meanwhile, which is never replaced.
    fn create(folder: &Path, permissions: &str) -> Outcome<Option<HostKey>> {
        let mut random = [0; 32];
        // SAFETY: fills exactly this array.
        unsafe { BCryptGenRandom(None, &mut random, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }
            .ok()
            .map_err(|e| format!("Windows gave no random numbers for the host key: {e}"))?;
        let key = HostKey::from_random(random);

        let (path, new) = (folder.join(KEY_FILE), folder.join(NEW_KEY_FILE));
        // Never written over, because it would keep its old permissions.
        files::remove_file_if_there(&new)?;
        let written = create_private(&new, permissions)
            .and_then(|mut file| {
                file.write_all(key.to_text().as_bytes())?;
                file.sync_all()
            })
            // SAFETY: both strings outlive the call. Without the flag to replace, it fails if
            // there is a key by now.
            .and_then(|()| unsafe {
                MoveFileExW(
                    &HSTRING::from(new.as_os_str()),
                    &HSTRING::from(path.as_os_str()),
                    MOVEFILE_WRITE_THROUGH,
                )
                .map_err(io::Error::from)
            });
        match written {
            Ok(()) => Ok(Some(key)),
            Err(e) => {
                let _ = fs::remove_file(&new);
                if path.exists() {
                    return Ok(None);
                }
                Err(format!(
                    "Could not save a new host key in {}: {e}",
                    path.display()
                ))
            }
        }
    }

    /// Makes a file that has these permissions from its first moment. Fails if it exists.
    fn create_private(path: &Path, permissions: &str) -> io::Result<File> {
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: the strings and the descriptor outlive their use, and the descriptor is freed
        // once. The new handle belongs to nobody else.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                &HSTRING::from(permissions),
                SDDL_REVISION_1,
                &mut descriptor,
                None,
            )?;
            let attributes = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor.0,
                bInheritHandle: false.into(),
            };
            let handle = CreateFileW(
                &HSTRING::from(path.as_os_str()),
                GENERIC_WRITE.0,
                FILE_SHARE_NONE,
                Some(&attributes),
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL,
                None,
            );
            LocalFree(Some(HLOCAL(descriptor.0)));
            Ok(OwnedHandle::from_raw_handle(handle?.0).into())
        }
    }
}
