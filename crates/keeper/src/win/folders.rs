//! Where everything is, and whether the data folder can be trusted.

use super::raw;
use std::fs::{self, File};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW, SDDL_REVISION_1,
    SE_FILE_OBJECT, SetSecurityInfo,
};
use windows::Win32::Security::{
    DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, GetSecurityDescriptorOwner,
    IsWellKnownSid, OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, WinBuiltinAdministratorsSid,
    WinLocalSystemSid,
};
use windows::Win32::Storage::FileSystem::{
    CreateDirectoryW, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, READ_CONTROL, WRITE_DAC, WRITE_OWNER,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{
    FOLDERID_ProgramData, FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
};
use windows::core::{GUID, HSTRING, PCWSTR, w};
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

/// Where this keeper keeps its files, decided once at every start.
pub struct Places {
    pub layout: Layout,
    pub logs: PathBuf,
    /// What was changed or is wrong, for the log.
    pub notes: Vec<String>,
}

/// Makes sure that the data folder and its logs folder are real folders that belong to
/// administrators or SYSTEM.
///
/// The installer makes them, but any user may create folders in ProgramData, so one that was
/// removed could come back as somebody else's. Like the installer, this never uses such a
/// folder. It renames it, so nothing in it is lost, and makes a new one. Without the old
/// `state.json` the keeper scans the installed versions.
///
/// This never fails, because a keeper that gave up here could never be updated again. A folder
/// that cannot be put right is left alone, and until the next start a spare one in the program
/// folder is used instead. Only administrators can write there, so it needs no check. If even
/// that cannot be made, the keeper still runs the host, but can save nothing.
pub fn places(mut layout: Layout) -> Places {
    let mut notes = Vec::new();
    let spare = layout.program_folder.join("data");
    let spare_logs = spare.join("logs");
    let mut logs = layout.logs_folder();
    if let Err(why) = put_right(&layout.data_folder, false, &mut notes) {
        notes.push(format!("{why} {} is used for now.", spare.display()));
        layout.data_folder = spare;
        logs = spare_logs.clone();
    } else {
        // Out of date by the next time the spare folder is needed.
        let _ = fs::remove_file(spare.join("state.json"));
        if let Err(why) = put_right(&logs, true, &mut notes) {
            notes.push(format!("{why} {} is used for now.", spare_logs.display()));
            logs = spare_logs.clone();
        }
    }
    if logs == spare_logs
        && let Err(e) = fs::create_dir_all(&spare_logs)
    {
        notes.push(format!("{} could not be made: {e}", spare_logs.display()));
    }
    Places {
        layout,
        logs,
        notes,
    }
}

/// Tries for about a second, in case another program has the folder open for a moment.
fn put_right(folder: &Path, private_parent: bool, notes: &mut Vec<String>) -> Outcome<()> {
    let mut result = try_to_put_right(folder, private_parent, notes);
    for _ in 0..4 {
        if result.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
        result = try_to_put_right(folder, private_parent, notes);
    }
    result
}

/// With `private_parent`, only administrators can have put the folder there. Then a wrong owner
/// is just the administrator who installed it, and is corrected in place. Anywhere else, whoever
/// made the folder could still hold it open with the right to change it back.
fn try_to_put_right(folder: &Path, private_parent: bool, notes: &mut Vec<String>) -> Outcome<()> {
    let name = folder.display();
    if let Some(why) = untrusted(folder)? {
        if private_parent && why == WRONG_OWNER && take_over(folder).is_ok() {
            notes.push(format!("{name} {why}. That was corrected."));
        } else {
            let time = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |time| time.as_secs());
            let aside = folder.with_extension(format!("refused-{time}"));
            // Renames a link itself, not what it points to.
            fs::rename(folder, &aside)
                .map_err(|e| format!("{name} {why}, and cannot be moved: {e}."))?;
            notes.push(format!(
                "{name} {why}. It was renamed to {} and is not used.",
                aside.display()
            ));
        }
    }
    if !folder.exists() {
        create_private(folder)?;
        notes.push(format!("{name} was missing and was made."));
    }
    // Somebody may have been quicker, so what is there now decides.
    match untrusted(folder)? {
        Some(why) => Err(format!("{name} {why}.")),
        None => Ok(()),
    }
}

const WRONG_OWNER: &str = "does not belong to an administrator";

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
        Ok((!trusted).then_some(WRONG_OWNER))
    }
}

/// Only SYSTEM and administrators, the same as the installer's.
const PRIVATE: PCWSTR = w!("O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)");

struct Descriptor(PSECURITY_DESCRIPTOR);

impl Descriptor {
    fn private() -> windows::core::Result<Self> {
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: a constant string and a valid out pointer. Windows allocates the descriptor,
        // which the guard frees.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PRIVATE,
                SDDL_REVISION_1,
                &mut descriptor,
                None,
            )?;
        }
        Ok(Self(descriptor))
    }
}

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: allocated in `private` and not used after this.
        unsafe { LocalFree(Some(HLOCAL(self.0.0))) };
    }
}

/// Makes a folder that is private from its first moment.
fn create_private(folder: &Path) -> Outcome<()> {
    let what = |e| format!("{} could not be made: {e}", folder.display());
    let descriptor = Descriptor::private().map_err(what)?;
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0.0,
        bInheritHandle: false.into(),
    };
    // SAFETY: the name and the descriptor outlive the call.
    unsafe { CreateDirectoryW(&HSTRING::from(folder.as_os_str()), Some(&attributes)) }.map_err(what)
}

/// Makes an existing folder private, through a handle that does not follow links.
fn take_over(folder: &Path) -> std::io::Result<()> {
    let handle = File::options()
        .access_mode(READ_CONTROL.0 | WRITE_DAC.0 | WRITE_OWNER.0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(folder)?;
    let descriptor = Descriptor::private()?;
    let mut owner = PSID::default();
    let mut list = std::ptr::null_mut();
    let (mut present, mut defaulted) = Default::default();
    // SAFETY: valid handle and out pointers. The owner and list point into the descriptor, which
    // outlives their use, and it always has both.
    unsafe {
        GetSecurityDescriptorOwner(descriptor.0, &mut owner, &mut defaulted)?;
        GetSecurityDescriptorDacl(descriptor.0, &mut present, &mut list, &mut defaulted)?;
        SetSecurityInfo(
            raw(&handle),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION
                | DACL_SECURITY_INFORMATION
                | PROTECTED_DACL_SECURITY_INFORMATION,
            Some(owner),
            None,
            Some(list),
            None,
        )
        .ok()?;
    }
    Ok(())
}
