//! Rights checks and the locked-down results folder.

use super::{Explain, Handle, Outcome, wide};
use std::path::Path;
use windows::Win32::Foundation::{HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW, SDDL_REVISION_1,
    SE_FILE_OBJECT,
};
use windows::Win32::Security::{
    DACL_SECURITY_INFORMATION, GetTokenInformation, IsWellKnownSid, OWNER_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
    SetFileSecurityW, TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER, TokenElevation, TokenUser,
    WinBuiltinAdministratorsSid, WinLocalSystemSid,
};
use windows::Win32::Storage::FileSystem::{CreateDirectoryW, FILE_ATTRIBUTE_REPARSE_POINT};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::w;

fn own_token() -> Outcome<Handle> {
    let mut token = HANDLE::default();
    // SAFETY: valid out pointer; the handle is owned by the returned guard.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }
        .explain("reading this program's own rights")?;
    Ok(Handle(token))
}

pub fn is_elevated() -> Outcome<bool> {
    let token = own_token()?;
    let mut info = TOKEN_ELEVATION::default();
    let mut used = 0;
    // SAFETY: the buffer is exactly the structure this class returns.
    unsafe {
        GetTokenInformation(
            token.0,
            TokenElevation,
            Some(&mut info as *mut _ as *mut _),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut used,
        )
    }
    .explain("reading this program's own rights")?;
    Ok(info.TokenIsElevated != 0)
}

pub fn is_system() -> Outcome<bool> {
    let token = own_token()?;
    // u64 keeps the buffer aligned for TOKEN_USER. 256 bytes fit the structure and any SID.
    let mut buffer = [0u64; 32];
    let mut used = 0;
    // SAFETY: the size passed is the size of the buffer; TOKEN_USER is read only on success.
    unsafe {
        GetTokenInformation(
            token.0,
            TokenUser,
            Some(buffer.as_mut_ptr() as *mut _),
            size_of_val(&buffer) as u32,
            &mut used,
        )
        .explain("reading this program's own account")?;
        let user = &*(buffer.as_ptr() as *const TOKEN_USER);
        Ok(IsWellKnownSid(user.User.Sid, WinLocalSystemSid).as_bool())
    }
}

/// Creates a folder that only SYSTEM and administrators can open.
/// ProgramData lets any user create folders, so one that somebody else made is refused.
pub fn create_private_folder(path: &Path) -> Outcome<()> {
    let name = wide(path);
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: Windows allocates the descriptor; it is freed below, after its last use.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            w!("O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"),
            SDDL_REVISION_1,
            &mut descriptor,
            None,
        )
    }
    .explain("preparing folder permissions")?;
    let result = (|| {
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: false.into(),
        };
        if path.symlink_metadata().is_err() {
            // SAFETY: the name and attributes outlive the call.
            unsafe { CreateDirectoryW(&name, Some(&attributes)) }
                .explain(&format!("creating {}", path.display()))?;
        }
        check_trusted_folder(path)?;
        // SAFETY: the descriptor is valid until freed below.
        unsafe {
            SetFileSecurityW(
                &name,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                descriptor,
            )
        }
        .ok()
        .explain(&format!("protecting {}", path.display()))
    })();
    // SAFETY: allocated by the conversion above and not used again.
    unsafe { LocalFree(Some(HLOCAL(descriptor.0))) };
    result
}

/// Refuses links, and folders not owned by administrators or SYSTEM.
pub fn check_trusted_folder(path: &Path) -> Outcome<()> {
    use std::os::windows::fs::MetadataExt;
    let info = path
        .symlink_metadata()
        .explain(&format!("checking {}", path.display()))?;
    let refuse = |why: &str| {
        Err(format!(
            "{} {why}. Look at what it is, then rename or remove it and try again.",
            path.display()
        ))
    };
    if !info.is_dir() || info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return refuse("already exists and is not a normal folder");
    }
    let mut owner = PSID::default();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: owner points into the descriptor, which is freed after the last use of owner.
    let trusted = unsafe {
        GetNamedSecurityInfoW(
            &wide(path),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            None,
            None,
            &mut descriptor,
        )
        .ok()
        .explain(&format!("checking who owns {}", path.display()))?;
        let trusted = IsWellKnownSid(owner, WinBuiltinAdministratorsSid).as_bool()
            || IsWellKnownSid(owner, WinLocalSystemSid).as_bool();
        LocalFree(Some(HLOCAL(descriptor.0)));
        trusted
    };
    if trusted {
        Ok(())
    } else {
        refuse("already exists and was not made by an administrator")
    }
}
