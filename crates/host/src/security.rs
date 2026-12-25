//! Who may use the installed folders. Windows only; empty elsewhere.

/// Only administrators can change the programs. Everyone can read and run them, which the
/// keeper's low-privilege download helper needs.
pub const PROGRAM_FOLDER: &str = "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)";
/// Only SYSTEM and administrators.
pub const DATA_FOLDER: &str = "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";

#[cfg(windows)]
pub use windows_only::{enable_owner_privileges, give_new_files_to_administrators, secure_tree};

#[cfg(windows)]
mod windows_only {
    use crate::files::{is_link, refused};
    use std::fs;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LUID, LocalFree};
    use windows::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1, SE_FILE_OBJECT,
        SetSecurityInfo,
    };
    use windows::Win32::Security::{
        ACL, AdjustTokenPrivileges, DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl,
        GetSecurityDescriptorOwner, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW,
        OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
        PSID, SE_PRIVILEGE_ENABLED, SE_RESTORE_NAME, SE_TAKE_OWNERSHIP_NAME, SetTokenInformation,
        TOKEN_ADJUST_DEFAULT, TOKEN_ADJUST_PRIVILEGES, TOKEN_OWNER, TOKEN_PRIVILEGES, TokenOwner,
    };
    use windows::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileInformationByHandle,
        OPEN_EXISTING, READ_CONTROL, WRITE_DAC, WRITE_OWNER,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows::core::PCWSTR;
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
