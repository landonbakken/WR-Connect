//! The parts of Windows that installing needs: its folders, the shortcut, the list of apps and
//! messages.

use crate::files::{remove_file_if_there, replace};
use crate::install::{Places, new_file};
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, WIN32_ERROR};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, IPersistFile, STGM_READ,
};
use windows::Win32::System::LibraryLoader::{
    LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
    REG_VALUE_TYPE, RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegSetValueExW,
};
use windows::Win32::System::SystemServices::{SS_CENTER, SS_CENTERIMAGE};
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Shell::{
    FOLDERID_LocalAppData, FOLDERID_Programs, FOLDERID_System, IShellLinkW, KF_FLAG_DEFAULT,
    SHGetKnownFolderPath, ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, GetSystemMetrics, IDNO, IDYES, MB_DEFBUTTON2,
    MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_SETFOREGROUND, MB_YESNOCANCEL,
    MESSAGEBOX_RESULT, MESSAGEBOX_STYLE, MSG, MessageBoxW, PM_REMOVE, PeekMessageW, SM_CXSCREEN,
    SM_CYSCREEN, WINDOW_STYLE, WS_BORDER, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};
use windows::core::{GUID, HSTRING, Interface, w};
use wr_connect_update::layout::ClientLayout;
use wr_connect_update::{Outcome, PRODUCT, Version};

/// Makes Windows load DLLs only from System32 from here on, also those that its own parts ask for.
/// Call it first.
pub fn only_system_libraries() -> Outcome<()> {
    // SAFETY: it only changes where this program looks for libraries.
    unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) }
        .map_err(|e| format!("Windows refused to protect this program: {e}"))
}

impl Places {
    /// The real ones, for the user who is signed in.
    pub fn real() -> Outcome<Self> {
        let local = known_folder(&FOLDERID_LocalAppData)?;
        Ok(Self {
            layout: ClientLayout::new(&local),
            data_folder: local.join(PRODUCT),
            shortcut: known_folder(&FOLDERID_Programs)?.join(format!("{PRODUCT}.lnk")),
            entry: format!("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\{PRODUCT}"),
        })
    }
}

pub fn system32() -> Outcome<PathBuf> {
    known_folder(&FOLDERID_System)
}

/// Asked of Windows, not of environment variables.
fn known_folder(id: &GUID) -> Outcome<PathBuf> {
    // SAFETY: Windows allocates the string, which is copied and then freed.
    unsafe {
        let text = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None)
            .map_err(|e| format!("Windows did not say where a folder is: {e}"))?;
        let path = OsString::from_wide(text.as_wide());
        CoTaskMemFree(Some(text.0 as *const _));
        Ok(path.into())
    }
}

/// A link object, which reads and writes shortcuts.
fn shell_link() -> windows::core::Result<IShellLinkW> {
    // SAFETY: plain calls. If this thread already uses COM in another way, that works as well.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
    }
}

/// Makes a shortcut to a program, and replaces one of the same name as a whole.
pub fn save_shortcut(shortcut: &Path, exe: &Path) -> Outcome<()> {
    let new = new_file(shortcut);
    remove_file_if_there(&new)?;
    let save = || {
        let link = shell_link()?;
        // SAFETY: the strings outlive the calls.
        unsafe {
            link.SetPath(&HSTRING::from(exe.as_os_str()))?;
            link.cast::<IPersistFile>()?
                .Save(&HSTRING::from(new.as_os_str()), true)
        }
    };
    save().map_err(|e| format!("Could not make the shortcut {}: {e}", shortcut.display()))?;
    replace(&new, shortcut)
}

/// The program that a shortcut starts.
pub fn shortcut_target(shortcut: &Path) -> Option<PathBuf> {
    let link = shell_link().ok()?;
    let mut path = [0; 1024];
    // SAFETY: the string outlives the call, and the buffer is passed with its size.
    unsafe {
        let file = link.cast::<IPersistFile>().ok()?;
        file.Load(&HSTRING::from(shortcut.as_os_str()), STGM_READ)
            .ok()?;
        link.GetPath(&mut path, std::ptr::null_mut(), 0).ok()?;
    }
    let end = path.iter().position(|unit| *unit == 0)?;
    Some(OsString::from_wide(&path[..end]).into())
}

/// Deletes a shortcut only if it starts this program.
pub fn remove_shortcut(shortcut: &Path, exe: &Path) -> Outcome<()> {
    let lower = |path: &Path| path.to_string_lossy().to_lowercase();
    // Windows may write it in another way in the shortcut, such as with long names.
    let real = |path: &Path| std::fs::canonicalize(path).ok();
    let is_it = |target: &Path| {
        lower(target) == lower(exe) || real(target).is_some_and(|found| real(exe) == Some(found))
    };
    match shortcut_target(shortcut) {
        Some(target) if is_it(&target) => remove_file_if_there(shortcut),
        _ => Ok(()),
    }
}

/// What Windows shows in its list of installed apps.
pub struct Entry<'a> {
    pub version: Version,
    pub folder: &'a Path,
    pub starter: &'a Path,
    /// In bytes.
    pub size: u64,
}

pub fn write_entry(key: &str, entry: &Entry) -> Outcome<()> {
    let what = |error: WIN32_ERROR| {
        error
            .ok()
            .map_err(|e| format!("Could not add {PRODUCT} to Windows' list of apps: {e}"))
    };
    let starter = entry.starter.display().to_string();
    let version = entry.version.to_string();
    let folder = entry.folder.display().to_string();
    let remove = format!("\"{starter}\" {}", crate::uninstall::WORD);
    let mut handle = HKEY::default();
    // SAFETY: the strings outlive the calls, and the key is closed.
    unsafe {
        what(RegCreateKeyExW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            None,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut handle,
            None,
        ))?;
        let set = |name: &str, kind: REG_VALUE_TYPE, bytes: &[u8]| {
            what(RegSetValueExW(
                handle,
                &HSTRING::from(name),
                None,
                kind,
                Some(bytes),
            ))
        };
        let text = |name: &str, value: &str| {
            let wide = value.encode_utf16().chain([0]);
            set(
                name,
                REG_SZ,
                &wide.flat_map(u16::to_le_bytes).collect::<Vec<_>>(),
            )
        };
        let number = |name: &str, value: u32| set(name, REG_DWORD, &value.to_le_bytes());
        let done = text("DisplayName", PRODUCT)
            .and_then(|()| text("DisplayVersion", &version))
            .and_then(|()| text("Publisher", PRODUCT))
            .and_then(|()| text("DisplayIcon", &starter))
            .and_then(|()| text("InstallLocation", &folder))
            .and_then(|()| text("UninstallString", &remove))
            .and_then(|()| number("EstimatedSize", (entry.size / 1024) as u32))
            .and_then(|()| number("NoModify", 1))
            .and_then(|()| number("NoRepair", 1));
        let _ = RegCloseKey(handle);
        done
    }
}

pub fn remove_entry(key: &str) -> Outcome<()> {
    // SAFETY: the string outlives the call.
    let error = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, &HSTRING::from(key)) };
    if error == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    error
        .ok()
        .map_err(|e| format!("Could not remove {PRODUCT} from Windows' list of apps: {e}"))
}

fn show(text: &str, style: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    // SAFETY: the strings outlive the call.
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(text),
            w!("WR-Connect"),
            style | MB_SETFOREGROUND,
        )
    }
}

pub fn show_error(text: &str) {
    show(text, MB_ICONERROR);
}

pub fn show_done(text: &str) {
    show(text, MB_ICONINFORMATION);
}

/// `None` is Cancel. The answer that is ready to be pressed is No.
pub fn ask(question: &str) -> Option<bool> {
    match show(question, MB_ICONQUESTION | MB_YESNOCANCEL | MB_DEFBUTTON2) {
        IDYES => Some(true),
        IDNO => Some(false),
        _ => None,
    }
}

struct Done<'a>(&'a AtomicBool);

impl Drop for Done<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// Shows a small window with this text while `work` runs, so that nobody starts it a second time.
pub fn while_showing<T>(text: &str, work: impl FnOnce() -> T) -> T {
    let text = HSTRING::from(text);
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        // The window belongs to a thread of its own, which keeps it alive for Windows.
        scope.spawn(|| show_until(&text, &done));
        // Also if `work` panics, or the window would stay for ever.
        let _done = Done(&done);
        work()
    })
}

/// Without the window if Windows does not make one: it is not needed for the work.
fn show_until(text: &HSTRING, done: &AtomicBool) {
    // One of Windows' own kinds of window, which only shows its text.
    let style = WS_POPUP | WS_BORDER | WS_VISIBLE | WINDOW_STYLE(SS_CENTER.0 | SS_CENTERIMAGE.0);
    // SAFETY: plain calls on a window that this thread makes, uses and destroys. The strings outlive
    // them.
    unsafe {
        let scale = |size: i32| size * GetDpiForSystem() as i32 / 96;
        let (width, height) = (scale(360), scale(110));
        let Ok(window) = CreateWindowExW(
            WS_EX_TOPMOST,
            w!("STATIC"),
            text,
            style,
            (GetSystemMetrics(SM_CXSCREEN) - width) / 2,
            (GetSystemMetrics(SM_CYSCREEN) - height) / 2,
            width,
            height,
            None,
            None,
            None,
            None,
        ) else {
            return;
        };
        while !done.load(Ordering::Acquire) {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        let _ = DestroyWindow(window);
    }
}
