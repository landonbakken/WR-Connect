//! The host key, in `host.key` in the data folder. Whoever has it can control this PC, so it is
//! never logged, and only SYSTEM and administrators can read the file.

/// Only SYSTEM and administrators, and nothing from the folder above.
pub const PERMISSIONS: &str = "O:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)";
pub const KEY_FILE: &str = "host.key";
/// Written first, then renamed. A leftover one was never used, and is replaced.
pub const NEW_KEY_FILE: &str = "host.key.new";
/// In the program folder: the SHA-256 of every key that this installation made, one per line.
pub const MADE_FILE: &str = "host.key.sha256";
/// In the program folder, only while a key is made.
const LOCK_FILE: &str = "host.key.lock";

#[cfg(windows)]
pub use windows_only::{Found, data_folder, load_or_create};

#[cfg(windows)]
mod windows_only {
    use super::{KEY_FILE, LOCK_FILE, MADE_FILE, NEW_KEY_FILE};
    use crate::{files, security};
    use std::fs::{self, File};
    use std::io::{self, ErrorKind, Read, Write};
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use std::path::{Path, PathBuf};
    use windows::Win32::Foundation::{GENERIC_WRITE, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows::Win32::Security::Cryptography::{
        BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom,
    };
    use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
    use windows::Win32::Storage::FileSystem::{
        CREATE_NEW, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_DELETE_ON_CLOSE, FILE_SHARE_NONE,
        MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };
    use windows::core::HSTRING;
    use wr_connect_protocol::handshake::HostKey;
    use wr_connect_update::Outcome;
    use wr_connect_update::layout::Layout;
    use wr_connect_update::manifest::sha256;

    /// Much more than a key with any spacing.
    const MAX_KEY_BYTES: u64 = 1024;

    /// No `Debug`, like the key itself.
    pub struct Found {
        pub key: HostKey,
        /// There was none, so this one was just made.
        pub is_new: bool,
    }

    /// The folder that holds the key and the settings. Unlike the keeper, the host has no spare
    /// one: no other computer knows a key made there, and a repair would let every user read it.
    pub fn data_folder(layout: &Layout) -> Outcome<PathBuf> {
        let folder = &layout.data_folder;
        if files::check_folder(folder)? && security::is_of_administrators(folder)? {
            return Ok(folder.clone());
        }
        Err(format!(
            "{} is missing, or somebody else made it. Install or repair WR-Connect first.",
            folder.display()
        ))
    }

    /// Reads the key, or makes one if there is none. A damaged file is an error and stays as it
    /// is, because a new key would shut out every computer that has the old one.
    ///
    /// Any user may make the data folder before the first install, with a key of their own in it.
    /// So the hash of every key made here is kept in the program folder, `programs`, where only
    /// administrators can ever write, and no other key is used. `permissions` is
    /// [`super::PERMISSIONS`], except in tests.
    pub fn load_or_create(folder: &Path, programs: &Path, permissions: &str) -> Outcome<Found> {
        let (path, made) = (folder.join(KEY_FILE), programs.join(MADE_FILE));
        if let Some(key) = load(&path, &made)? {
            return Ok(Found { key, is_new: false });
        }
        // One copy of this program at a time. Otherwise one that clears away the other's
        // `NEW_KEY_FILE` can delete it just after it became the key. Windows removes the lock,
        // also when this program is killed.
        let _lock = files::retry(|| {
            File::options()
                .write(true)
                .create(true)
                .truncate(false)
                .share_mode(FILE_SHARE_NONE.0)
                .custom_flags(FILE_FLAG_DELETE_ON_CLOSE.0)
                .open(programs.join(LOCK_FILE))
        })
        .map_err(|e| format!("Could not start to make a host key: {e}"))?;
        // Another copy may have been quicker, and its key counts.
        if let Some(key) = load(&path, &made)? {
            return Ok(Found { key, is_new: false });
        }
        create(folder, &made, permissions)?;
        match load(&path, &made)? {
            Some(key) => Ok(Found { key, is_new: true }),
            None => Err("The host key was deleted just now. Try again.".into()),
        }
    }

    /// Every other user can see this hash. It gives nothing away, because the key is random.
    fn hash(key: &HostKey) -> Outcome<String> {
        sha256(key.to_text().as_bytes()).map_err(|e| format!("Could not check the host key: {e}"))
    }

    fn load(path: &Path, made: &Path) -> Outcome<Option<HostKey>> {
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
        let key: HostKey = std::str::from_utf8(&bytes)
            .map_err(|_| "It is not text.".to_string())
            .and_then(str::parse)
            .map_err(|why| {
                format!(
                    "The host key in {} is damaged: {why} It was not replaced, because a new key \
                     shuts out every computer that has the old one. To make a new key anyway, \
                     delete that file and restart the PC, then show the key and enter it on each \
                     computer again.",
                    path.display()
                )
            })?;
        // After the key, because a new one's hash is written before it.
        let known = match fs::read_to_string(made) {
            Err(e) if e.kind() == ErrorKind::NotFound => String::new(),
            known => known.map_err(|e| format!("Could not read {}: {e}", made.display()))?,
        };
        if !known.contains(&hash(&key)?) {
            return Err(format!(
                "The host key in {} is not used, because this installation did not make it, so \
                 somebody else may know it. To make a new key, delete that file and restart \
                 the PC, then show the key and enter it on each computer.",
                path.display()
            ));
        }
        Ok(Some(key))
    }

    /// Fails if a key appeared meanwhile, which is never replaced.
    fn create(folder: &Path, made: &Path, permissions: &str) -> Outcome<()> {
        let mut random = [0; 32];
        // SAFETY: fills exactly this array.
        unsafe { BCryptGenRandom(None, &mut random, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }
            .ok()
            .map_err(|e| format!("Windows gave no random numbers for the host key: {e}"))?;
        let key = HostKey::from_random(random);

        let (path, new) = (folder.join(KEY_FILE), folder.join(NEW_KEY_FILE));
        // First, so that no key of ours is ever without it. Added to the others, so that two copies
        // of this program cannot undo each other.
        let line = format!("{}\n", hash(&key)?);
        File::options()
            .append(true)
            .create(true)
            .open(made)
            .and_then(|mut file| {
                file.write_all(line.as_bytes())?;
                file.sync_all()
            })
            .map_err(|e| format!("Could not write {}: {e}", made.display()))?;
        // Never written over, because it would keep its old permissions.
        files::remove_file_if_there(&new)?;
        create_private(&new, permissions)
            .and_then(|mut file| {
                file.write_all(key.to_text().as_bytes())?;
                file.sync_all()
            })
            .map_err(|e| format!("Could not write {}: {e}", new.display()))?;
        // SAFETY: both strings outlive the call. Without the flag to replace, it fails if there
        // is a key by now.
        unsafe {
            MoveFileExW(
                &HSTRING::from(new.as_os_str()),
                &HSTRING::from(path.as_os_str()),
                MOVEFILE_WRITE_THROUGH,
            )
        }
        .map_err(|e| format!("Could not save a new host key in {}: {e}", path.display()))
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
