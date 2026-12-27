//! Folders and files that only the signed-in user can read.

use std::ffi::{OsString, c_void};
use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{HANDLE, HLOCAL, LocalFree, WIN32_ERROR};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, SECURITY_MAX_SID_SIZE,
    TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows::Win32::Storage::FileSystem::{
    CREATE_NEW, CreateDirectoryW, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_WRITE,
    FILE_SHARE_NONE,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
use windows::core::{HSTRING, PWSTR, Result};

/// Where programs keep what belongs to the user on this computer.
pub fn local() -> Option<PathBuf> {
    // SAFETY: Windows allocates the text, which is copied and then freed.
    unsafe {
        let text = SHGetKnownFolderPath(&FOLDERID_LocalAppData, KF_FLAG_DEFAULT, None).ok()?;
        let path = OsString::from_wide(text.as_wide());
        CoTaskMemFree(Some(text.0.cast()));
        Some(path.into())
    }
}

/// Makes it for this user and Windows itself alone, with everything that will be in it. What is above it
/// can let others in: some programs add themselves there.
pub fn new_private_folder(path: &Path) -> io::Result<()> {
    let path = HSTRING::from(path);
    // SAFETY: the text and the attributes live until after the call.
    private("OICI", |access| unsafe {
        CreateDirectoryW(&path, Some(access))
    })
}

/// Makes a file to write to, for the same two alone from its first moment. Fails if it exists.
pub fn new_private_file(path: &Path) -> io::Result<File> {
    let path = HSTRING::from(path);
    // SAFETY: the text and the attributes live until after the call.
    let handle = private("", |access| unsafe {
        CreateFileW(
            &path,
            FILE_GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            Some(access),
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    })?;
    // SAFETY: it was just opened, and nothing else owns it.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle.0) }.into())
}

/// Calls `make` with the access of this user and Windows itself alone. `inherit` says what gets the
/// same.
fn private<T>(
    inherit: &str,
    make: impl FnOnce(&SECURITY_ATTRIBUTES) -> Result<T>,
) -> io::Result<T> {
    let access = format!("D:P(A;{inherit};FA;;;SY)(A;{inherit};FA;;;{})", user()?);
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: valid out pointer. Windows allocates the descriptor, which is freed at the end.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            &HSTRING::from(access),
            SDDL_REVISION_1,
            &mut descriptor,
            None,
        )?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: false.into(),
        };
        let made = make(&attributes).map_err(|why| match WIN32_ERROR::from_error(&why) {
            Some(code) => io::Error::from_raw_os_error(code.0 as i32),
            None => why.into(),
        });
        LocalFree(Some(HLOCAL(descriptor.0)));
        made
    }
}

/// The number that Windows knows this user by.
fn user() -> Result<String> {
    let mut user = [0u64; (size_of::<TOKEN_USER>() + SECURITY_MAX_SID_SIZE as usize).div_ceil(8)];
    let mut token = HANDLE::default();
    let mut used = 0;
    let mut text = PWSTR::null();
    // SAFETY: the room is large enough for any user and aligned for the structure. The token is owned at
    // once, and Windows allocates the text, which is copied and then freed.
    unsafe {
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let token = OwnedHandle::from_raw_handle(token.0);
        GetTokenInformation(
            HANDLE(token.as_raw_handle()),
            TokenUser,
            Some(user.as_mut_ptr().cast::<c_void>()),
            size_of_val(&user) as u32,
            &mut used,
        )?;
        ConvertSidToStringSidW((*user.as_ptr().cast::<TOKEN_USER>()).User.Sid, &mut text)?;
        let user = String::from_utf16_lossy(text.as_wide());
        LocalFree(Some(HLOCAL(text.0.cast())));
        Ok(user)
    }
}
