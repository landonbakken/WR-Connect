//! Who may use the installed folders. Windows only; empty elsewhere.

/// Only administrators can change the programs. Everyone can read and run them, which the
/// keeper's low-privilege download helper needs.
pub const PROGRAM_FOLDER: &str = "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)";
/// Only SYSTEM and administrators.
pub const DATA_FOLDER: &str = "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";

#[cfg(windows)]
pub use windows_only::{
    enable_owner_privileges, give_new_files_to_administrators, is_of_administrators,
    make_private_folder, only_administrators_can_write, sddl_only_administrators_can_write,
    secure_tree,
};

#[cfg(windows)]
mod windows_only {
    use crate::files::{check_folder, is_link, refused};
    use std::fs;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::time::{SystemTime, UNIX_EPOCH};
    use windows::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, HANDLE, HLOCAL, LUID, LocalFree,
    };
    use windows::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        GetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT, SetSecurityInfo,
    };
    use windows::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, AdjustTokenPrivileges, DACL_SECURITY_INFORMATION,
        GetAce, GetSecurityDescriptorDacl, GetSecurityDescriptorOwner, IsWellKnownSid,
        LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, OWNER_SECURITY_INFORMATION,
        PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SE_PRIVILEGE_ENABLED,
        SE_RESTORE_NAME, SE_TAKE_OWNERSHIP_NAME, SECURITY_ATTRIBUTES, SetTokenInformation,
        TOKEN_ADJUST_DEFAULT, TOKEN_ADJUST_PRIVILEGES, TOKEN_OWNER, TOKEN_PRIVILEGES, TokenOwner,
        WinBuiltinAdministratorsSid, WinLocalSystemSid,
    };
    use windows::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateDirectoryW, CreateFileW, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileInformationByHandle,
        OPEN_EXISTING, READ_CONTROL, WRITE_DAC, WRITE_OWNER,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows::core::{HSTRING, PCWSTR, PWSTR};
    use wr_connect_update::Outcome;

    /// Lets an administrator take over a folder that somebody else made and locked. Without
    /// administrator rights this does nothing.
    pub fn enable_owner_privileges() {
        let mut token = HANDLE::default();
        // SAFETY: valid out pointer; the handle is closed below.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES, &mut token) }
            .is_err()
        {
            return;
        }
        for name in [SE_RESTORE_NAME, SE_TAKE_OWNERSHIP_NAME] {
            let mut luid = LUID::default();
            // SAFETY: a constant name and a valid out pointer.
            if unsafe { LookupPrivilegeValueW(None, name, &mut luid) }.is_ok() {
                let privileges = TOKEN_PRIVILEGES {
                    PrivilegeCount: 1,
                    Privileges: [LUID_AND_ATTRIBUTES {
                        Luid: luid,
                        Attributes: SE_PRIVILEGE_ENABLED,
                    }],
                };
                // SAFETY: the structure holds the one entry it says it does.
                let _ = unsafe {
                    AdjustTokenPrivileges(token, false, Some(&privileges), 0, None, None)
                };
            }
        }
        // SAFETY: opened above and not used again.
        let _ = unsafe { CloseHandle(token) };
    }

    /// From here on, whatever this program creates belongs to Administrators, not to the person
    /// who runs it, which some Windows settings would choose. An owner can always change the
    /// permissions, and the keeper does not trust a data folder of anybody else. Fails without
    /// administrator rights.
    pub fn give_new_files_to_administrators() -> Outcome<()> {
        let what = |e| format!("Could not choose the owner of the new files: {e}");
        let administrators = parse(super::DATA_FOLDER)?;
        let owner = TOKEN_OWNER {
            Owner: administrators.owner,
        };
        let mut token = HANDLE::default();
        // SAFETY: valid out pointer; the structure is the one this class takes, and its SID
        // outlives the call; the handle is closed and not used again.
        unsafe {
            OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_DEFAULT, &mut token)
                .map_err(what)?;
            let result = SetTokenInformation(
                token,
                TokenOwner,
                &owner as *const _ as *const _,
                size_of::<TOKEN_OWNER>() as u32,
            );
            let _ = CloseHandle(token);
            result.map_err(what)
        }
    }

    struct Descriptor {
        raw: PSECURITY_DESCRIPTOR,
        owner: PSID,
        dacl: *mut ACL,
    }

    impl Drop for Descriptor {
        fn drop(&mut self) {
            // SAFETY: allocated by the conversion in `parse` and not used after this.
            unsafe { LocalFree(Some(HLOCAL(self.raw.0))) };
        }
    }

    fn parse(sddl: &str) -> Outcome<Descriptor> {
        let text: Vec<u16> = sddl.encode_utf16().chain([0]).collect();
        let mut descriptor = Descriptor {
            raw: PSECURITY_DESCRIPTOR::default(),
            owner: PSID::default(),
            dacl: std::ptr::null_mut(),
        };
        let what = |e| format!("Could not prepare folder permissions: {e}");
        // SAFETY: the text ends in zero. Windows allocates the descriptor, which the guard
        // frees, and the owner and list point into it.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(text.as_ptr()),
                SDDL_REVISION_1,
                &mut descriptor.raw,
                None,
            )
            .map_err(what)?;
            let mut present = Default::default();
            let mut defaulted = Default::default();
            GetSecurityDescriptorOwner(descriptor.raw, &mut descriptor.owner, &mut defaulted)
                .map_err(what)?;
            GetSecurityDescriptorDacl(
                descriptor.raw,
                &mut present,
                &mut descriptor.dacl,
                &mut defaulted,
            )
            .map_err(what)?;
        }
        // No list would let everyone in.
        if descriptor.dacl.is_null() {
            return Err("The folder permissions have no access list.".into());
        }
        Ok(descriptor)
    }

    /// Whether a folder belongs to administrators or SYSTEM. The same test as the keeper's.
    pub fn is_of_administrators(folder: &Path) -> Outcome<bool> {
        let mut owner = PSID::default();
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: valid out pointers. The owner points into the descriptor, which is freed after
        // its last use.
        unsafe {
            let result = GetNamedSecurityInfoW(
                &HSTRING::from(folder.as_os_str()),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION,
                Some(&mut owner),
                None,
                None,
                None,
                &mut descriptor,
            );
            // Somebody else locked it.
            if result == ERROR_ACCESS_DENIED {
                return Ok(false);
            }
            result
                .ok()
                .map_err(|e| format!("Could not check {}: {e}", folder.display()))?;
            let trusted = IsWellKnownSid(owner, WinBuiltinAdministratorsSid).as_bool()
                || IsWellKnownSid(owner, WinLocalSystemSid).as_bool();
            LocalFree(Some(HLOCAL(descriptor.0)));
            Ok(trusted)
        }
    }

    /// Whether nobody but SYSTEM, administrators and Windows' own installer may change this file
    /// or folder, or its permissions. False for a link and whenever it cannot tell.
    pub fn only_administrators_can_write(path: &Path) -> bool {
        if !path.symlink_metadata().is_ok_and(|info| !is_link(&info)) {
            return false;
        }
        let mut owner = PSID::default();
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: valid out pointers. The owner and list point into the descriptor, which is
        // freed after their last use.
        unsafe {
            let result = GetNamedSecurityInfoW(
                &HSTRING::from(path.as_os_str()),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                Some(&mut owner),
                None,
                Some(&mut dacl),
                None,
                &mut descriptor,
            );
            if result.ok().is_err() {
                return false;
            }
            let only = only_trusted_may_write(owner, dacl);
            LocalFree(Some(HLOCAL(descriptor.0)));
            only
        }
    }

    /// The same for permissions written as SDDL.
    pub fn sddl_only_administrators_can_write(sddl: &str) -> bool {
        // SAFETY: the owner and list point into the descriptor, which lives until the end.
        parse(sddl).is_ok_and(|d| unsafe { only_trusted_may_write(d.owner, d.dacl) })
    }

    /// # Safety
    ///
    /// `owner` and `dacl` must be null or point into a valid security descriptor.
    unsafe fn only_trusted_may_write(owner: PSID, dacl: *const ACL) -> bool {
        /// Writing, adding, deleting and changing permissions, also as generic rights.
        const CHANGES: u32 = 0x500D_0156;
        const ALLOW: [u8; 2] = [0, 9];
        const DENY: [u8; 4] = [1, 6, 10, 12];
        const INHERIT_ONLY: u8 = 8;
        // No list lets everyone in.
        // SAFETY: the caller's promise.
        if dacl.is_null() || owner.is_invalid() || !unsafe { is_trusted(owner) } {
            return false;
        }
        // SAFETY: a valid list, and `GetAce` checks the number.
        for number in 0..u32::from(unsafe { (*dacl).AceCount }) {
            let mut ace = std::ptr::null_mut();
            // SAFETY: a valid list and out pointer.
            if unsafe { GetAce(dacl, number, &mut ace) }.is_err() {
                return false;
            }
            // SAFETY: every entry starts with this header.
            let header = unsafe { *ace.cast::<ACE_HEADER>() };
            // Those that only pass on to new files say nothing about this one.
            if header.AceFlags & INHERIT_ONLY != 0 || DENY.contains(&header.AceType) {
                continue;
            }
            if !ALLOW.contains(&header.AceType) {
                return false;
            }
            let allow = ace.cast::<ACCESS_ALLOWED_ACE>();
            // SAFETY: both kinds of entry that allow are laid out like this, with the SID from
            // `SidStart` on.
            let (mask, sid) = unsafe { ((*allow).Mask, &raw mut (*allow).SidStart) };
            // SAFETY: as above.
            if mask & CHANGES != 0 && !unsafe { is_trusted(PSID(sid.cast())) } {
                return false;
            }
        }
        true
    }

    /// # Safety
    ///
    /// `sid` must point to a valid SID.
    unsafe fn is_trusted(sid: PSID) -> bool {
        const TRUSTED: [&str; 3] = [
            "S-1-5-18",
            "S-1-5-32-544",
            // TrustedInstaller, which owns Windows' own folders.
            "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464",
        ];
        let mut text = PWSTR::null();
        // SAFETY: the caller's promise; Windows allocates the text, which is freed below.
        unsafe {
            if ConvertSidToStringSidW(sid, &mut text).is_err() {
                return false;
            }
            let trusted = text
                .to_string()
                .is_ok_and(|t| TRUSTED.contains(&t.as_str()));
            LocalFree(Some(HLOCAL(text.0.cast())));
            trusted
        }
    }

    /// Makes a folder with these permissions, or corrects those of one that administrators made.
    /// Any user may make folders in ProgramData. One of theirs is renamed and never used, because
    /// they know what is in it, and could still hold it open with the right to change it back.
    /// Returns its new name.
    pub fn make_private_folder(folder: &Path, sddl: &str) -> Outcome<Option<PathBuf>> {
        let mut aside = None;
        let mut there = check_folder(folder)?;
        if there && !is_of_administrators(folder)? {
            let time = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |time| time.as_secs());
            // The keeper's name for such a folder too.
            let to = folder.with_extension(format!("refused-{time}"));
            fs::rename(folder, &to).map_err(|e| {
                format!(
                    "{} does not belong to an administrator, and cannot be moved: {e}. Restart \
                     the PC, then install again.",
                    folder.display()
                )
            })?;
            aside = Some(to);
            there = false;
        }
        if there {
            secure_tree(folder, sddl)?;
        } else {
            create_private(folder, &parse(sddl)?)?;
        }
        Ok(aside)
    }

    /// The folder has its permissions from its first moment. Fails if somebody was quicker.
    fn create_private(folder: &Path, wanted: &Descriptor) -> Outcome<()> {
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: wanted.raw.0,
            bInheritHandle: false.into(),
        };
        // SAFETY: the name and the descriptor outlive the call.
        unsafe { CreateDirectoryW(&HSTRING::from(folder.as_os_str()), Some(&attributes)) }
            .map_err(|e| format!("Could not create {}: {e}", folder.display()))
    }

    /// Sets the owner (if `sddl` names one) and replaces the permissions of an existing folder
    /// and of everything in it. Refuses links and files that have a second name elsewhere.
    pub fn secure_tree(path: &Path, sddl: &str) -> Outcome<()> {
        secure(path, &parse(sddl)?)
    }

    /// Changes one item through a handle that does not follow links, so it cannot be swapped
    /// between the check and the change. Parents go first, which shuts others out.
    fn secure(path: &Path, wanted: &Descriptor) -> Outcome<()> {
        let folder = set_one(path, wanted)?;
        if !folder {
            return Ok(());
        }
        let what = |e| format!("Could not look inside {}: {e}", path.display());
        for entry in fs::read_dir(path).map_err(what)? {
            let inside = entry.map_err(what)?.path();
            if inside.symlink_metadata().is_ok_and(|info| is_link(&info)) {
                return Err(refused(&inside, "is a link"));
            }
            secure(&inside, wanted)?;
        }
        Ok(())
    }

    /// Returns whether the item is a folder.
    fn set_one(path: &Path, wanted: &Descriptor) -> Outcome<bool> {
        let what = |e| format!("Could not protect {}: {e}", path.display());
        let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut access = READ_CONTROL.0 | WRITE_DAC.0;
        let mut parts = DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION;
        let owner = (!wanted.owner.is_invalid()).then_some(wanted.owner);
        if owner.is_some() {
            access |= WRITE_OWNER.0;
            parts |= OWNER_SECURITY_INFORMATION;
        }
        // SAFETY: the name ends in zero; the handle is closed below.
        let handle = unsafe {
            CreateFileW(
                PCWSTR(name.as_ptr()),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                None,
            )
        }
        .map_err(what)?;
        let result = (|| {
            let mut info = BY_HANDLE_FILE_INFORMATION::default();
            // SAFETY: valid handle and out pointer.
            unsafe { GetFileInformationByHandle(handle, &mut info) }.map_err(what)?;
            if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
                return Err(refused(path, "is a link"));
            }
            let folder = info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
            // Changing a second name would change the file it also is, somewhere else.
            if !folder && info.nNumberOfLinks > 1 {
                return Err(refused(path, "also has a name somewhere else"));
            }
            // SAFETY: the owner and list point into the descriptor, which outlives the call.
            unsafe {
                SetSecurityInfo(
                    handle,
                    SE_FILE_OBJECT,
                    parts,
                    owner,
                    None,
                    Some(wanted.dacl),
                    None,
                )
            }
            .ok()
            .map_err(what)?;
            Ok(folder)
        })();
        // SAFETY: opened above and not used again.
        let _ = unsafe { CloseHandle(handle) };
        result
    }
}
