//! Where everything is, and whether the data folder can be trusted.

use std::fs;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW, SDDL_REVISION_1,
    SE_FILE_OBJECT,
};
use windows::Win32::Security::{
    IsWellKnownSid, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
    WinBuiltinAdministratorsSid, WinLocalSystemSid,
};
use windows::Win32::Storage::FileSystem::{CreateDirectoryW, FILE_ATTRIBUTE_REPARSE_POINT};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{
    FOLDERID_ProgramData, FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
};
use windows::core::{GUID, HSTRING, w};
use wr_connect_update::Outcome;
use wr_connect_update::layout::Layout;

pub fn layout() -> Outcome<Layout> {
    Ok(Layout::new(
        &known_folder(&FOLDERID_ProgramFiles)?,
        &known_folder(&FOLDERID_ProgramData)?,
    ))
}

fn known_folder(id: &GUID) -> Outcome<PathBuf> {
    // SAFETY: Windows allocates the string, which is copied and then freed.
    unsafe {
        let text = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None)
            .map_err(|e| format!("Windows did not say where a system folder is: {e}"))?;
        let path = std::ffi::OsString::from_wide(text.as_wide());
        CoTaskMemFree(Some(text.0 as *const _));
        Ok(path.into())
    }
}

/// Makes sure that the data folder and its logs folder are real folders that belong to
/// administrators or SYSTEM. Returns what was changed, for the log.
///
/// The installer makes them, but any user may create folders in ProgramData, so one that was
/// removed could come back as somebody else's. Like the installer, this never uses such a
/// folder. It renames it, so nothing in it is lost, and makes a new one. Without the old
/// `state.json` the keeper scans the installed versions.
pub fn check_data_folder(layout: &Layout) -> Outcome<Vec<String>> {
    let mut changes = Vec::new();
    for folder in [&layout.data_folder, &layout.logs_folder()] {
        if let Some(why) = untrusted(folder)? {
            let time = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |time| time.as_secs());
            let aside = folder.with_extension(format!("refused-{time}"));
            // Renames a link itself, not what it points to.
            fs::rename(folder, &aside)
                .map_err(|e| format!("{} {why}, and cannot be moved: {e}", folder.display()))?;
            changes.push(format!(
                "{} {why}. It was renamed to {} and is not used.",
                folder.display(),
                aside.display()
            ));
        }
        if !folder.exists() {
            create_private(folder)?;
            changes.push(format!("{} was missing and was made.", folder.display()));
        }
        // Somebody may have been quicker, so what is there now decides.
        if let Some(why) = untrusted(folder)? {
            return Err(format!("{} {why}.", folder.display()));
        }
    }
    Ok(changes)
}

/// Why this folder must not be used, or `None` if it is fine or missing.
pub fn untrusted(folder: &Path) -> Outcome<Option<&'static str>> {
    let what = |e| format!("{} could not be checked: {e}", folder.display());
    let info = match folder.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        info => info.map_err(what)?,
    };
    if !info.is_dir() || info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Ok(Some("is a link or is not a normal folder"));
    }
    let mut owner = PSID::default();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: the owner points into the descriptor, which is freed after its last use.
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
        .map_err(|e| what(e.into()))?;
        let trusted = IsWellKnownSid(owner, WinBuiltinAdministratorsSid).as_bool()
            || IsWellKnownSid(owner, WinLocalSystemSid).as_bool();
        LocalFree(Some(HLOCAL(descriptor.0)));
        Ok((!trusted).then_some("does not belong to an administrator"))
    }
}

/// Makes a folder that only SYSTEM and administrators can open, from its first moment, with the
/// same permissions as the installer's.
fn create_private(folder: &Path) -> Outcome<()> {
    let what = |e| format!("{} could not be made: {e}", folder.display());
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: Windows allocates the descriptor, which is freed after its last use.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            w!("O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"),
            SDDL_REVISION_1,
            &mut descriptor,
            None,
        )
        .map_err(what)?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: false.into(),
        };
        let made = CreateDirectoryW(&HSTRING::from(folder.as_os_str()), Some(&attributes));
        LocalFree(Some(HLOCAL(descriptor.0)));
        made.map_err(what)
    }
}
