//! The Windows clipboard. Any call here can wait for a program that hangs, because a program may
//! promise text and make it only when somebody asks. So use it on a thread of its own, which has not
//! set up COM.

mod files;
mod folders;
mod question;
mod snip;

use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use std::ptr::copy_nonoverlapping;
use std::thread::sleep;
use std::time::Duration;

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData, GetClipboardOwner,
    GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::{
    CF_BITMAP, CF_DIB, CF_DIBV5, CF_HDROP, CF_UNICODETEXT, DROPEFFECT_COPY,
};
use windows::Win32::UI::Shell::{CFSTR_PREFERREDDROPEFFECT, DROPFILES, DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, HWND_MESSAGE, IsHungAppWindow, WINDOW_EX_STYLE, WINDOW_STYLE,
};
use windows::core::{Error, PCWSTR, w};
use wr_connect_protocol::clipboard::Kind;
use wr_connect_protocol::files::MAX_ENTRIES;

use self::files::Ole;
use crate::picture::Raw;
use crate::saved::{Folder, Saved};
use crate::{Busy, Clipboard, Content, Found, from_utf16};

pub use self::files::data_object;
pub use self::folders::new_private_file;
pub(crate) use self::folders::new_private_folder;

const TEXT: u32 = CF_UNICODETEXT.0 as u32;
const BITMAP: u32 = CF_BITMAP.0 as u32;
const DIB: u32 = CF_DIB.0 as u32;
const DIBV5: u32 = CF_DIBV5.0 as u32;
const FILES: u32 = CF_HDROP.0 as u32;

/// The name of our own mark.
const OURS: PCWSTR = w!("WR-Connect");

/// These keep what is with them out of the clipboard's history, of other computers, and of programs
/// that look at everything, such as [`SystemClipboard`]. The last two need a zero.
const EXCLUDE: PCWSTR = w!("ExcludeClipboardContentFromMonitorProcessing");
const HISTORY: PCWSTR = w!("CanIncludeInClipboardHistory");
const CLOUD: PCWSTR = w!("CanUploadToCloudClipboard");

/// Puts a secret on the clipboard, or nothing if it cannot be marked as one. False if it is not there.
/// It waits a moment for a program that uses the clipboard.
pub fn copy_secret(text: &str) -> bool {
    let Ok(owner) = Owner::new() else {
        return false;
    };
    for _ in 0..10 {
        let Ok(open) = Open::new(Some(owner.0)) else {
            sleep(Duration::from_millis(30));
            continue;
        };
        let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
        // SAFETY: the clipboard is open, and the names are constants that end in zero.
        let copied = unsafe { EmptyClipboard() }.and_then(|()| {
            for name in [EXCLUDE, HISTORY, CLOUD] {
                // SAFETY: the same.
                open.write(unsafe { RegisterClipboardFormatW(name) }, &[0u32])?;
            }
            open.write(TEXT, &text)
        });
        return copied.is_ok();
    }
    false
}

/// The numbers of the formats that Windows knows by name.
pub struct SystemClipboard {
    /// Our own mark.
    ours: u32,
    /// What most programs for pictures use for a PNG file.
    png: u32,
    /// Whether files are to be copied or moved.
    effect: u32,
    /// Whoever adds one of these does not want other programs to look, whatever is in it. Windows
    /// documents the first. The second is an older agreement between programs.
    private: [u32; 2],
    /// The same if there is a zero in it. Strictly, the first is only about the history on this PC,
    /// but password managers use it as a sign for a secret.
    allowed: [u32; 2],
    /// Puts files there, once there have been any.
    ole: Option<Ole>,
    /// Pictures of the Snipping Tool here are screenshots for the other computer, and none become
    /// files here.
    host: bool,
}

impl SystemClipboard {
    pub fn new() -> Self {
        // SAFETY: the names are constants that end in zero.
        let format = |name: PCWSTR| unsafe { RegisterClipboardFormatW(name) };
        Self {
            ours: format(OURS),
            png: format(w!("PNG")),
            effect: format(CFSTR_PREFERREDDROPEFFECT),
            private: [format(EXCLUDE), format(w!("Clipboard Viewer Ignore"))],
            allowed: [format(HISTORY), format(CLOUD)],
            ole: None,
            host: false,
        }
    }

    /// The host's, whose screenshots the client gets as picture and file.
    pub fn of_host() -> Self {
        Self {
            host: true,
            ..Self::new()
        }
    }

    fn is_private(&self, open: &Open) -> bool {
        self.private.iter().any(|format| has(*format))
            || self.allowed.iter().any(|format| {
                has(*format)
                    // One that cannot be read is no permission.
                    && open.read(*format, |bytes: &[u8]| {
                        bytes.iter().take(4).all(|byte| *byte == 0)
                    }).unwrap_or(true)
            })
    }

    fn write_files(&self, open: &Open, saved: &Saved) -> Result<(), Error> {
        open.write(FILES, &list(&saved.paths()))
            .and_then(|()| open.write(self.effect, &[DROPEFFECT_COPY.0]))
    }

    fn picture(&self, open: &Open) -> Found {
        let png = has(self.png).then(|| open.read(self.png, Raw::from_png));
        let png = png.flatten().unwrap_or(Found::Nothing);
        if matches!(png, Found::Picture(_)) {
            return png;
        }
        // Windows makes each of these from the others. Only one that a program made itself says for
        // sure what is transparent.
        let format = match open.first([BITMAP, DIB, DIBV5]) {
            None => return png,
            Some(DIBV5) => DIBV5,
            Some(_) => DIB,
        };
        open.read(format, Raw::from_dib).unwrap_or(png)
    }
}

impl Default for SystemClipboard {
    fn default() -> Self {
        Self::new()
    }
}

fn has(format: u32) -> bool {
    // SAFETY: it only takes a number.
    unsafe { IsClipboardFormatAvailable(format) }.is_ok()
}

fn number() -> u32 {
    // SAFETY: it takes nothing.
    unsafe { GetClipboardSequenceNumber() }
}

/// A program that hangs would make us wait with the clipboard open, so that nobody could copy anything.
fn owner_hangs() -> bool {
    // SAFETY: a window that is gone is no problem for either call.
    unsafe { GetClipboardOwner().is_ok_and(|owner| IsHungAppWindow(owner).as_bool()) }
}

/// While it exists, no other program can use the clipboard.
struct Open;

impl Open {
    fn new(window: Option<HWND>) -> Result<Self, Busy> {
        if owner_hangs() {
            return Err(Busy);
        }
        // SAFETY: the window is alive, and `drop` closes the clipboard.
        unsafe { OpenClipboard(window) }.map_err(|_| Busy)?;
        Ok(Self)
    }

    /// Which of these formats comes first. Those that Windows makes itself are at the end.
    fn first<const N: usize>(&self, formats: [u32; N]) -> Option<u32> {
        let mut format = 0;
        loop {
            // SAFETY: the clipboard is open.
            format = unsafe { EnumClipboardFormats(format) };
            if format == 0 || formats.contains(&format) {
                return (format != 0).then_some(format);
            }
        }
    }

    /// Calls `look` with the contents in this format. `None` if there are none after all. `T` must be
    /// a plain number.
    fn read<T: Copy, R>(&self, format: u32, look: impl FnOnce(&[T]) -> R) -> Option<R> {
        // SAFETY: the memory belongs to the clipboard, which stays open. It is locked while it is
        // used and as large as Windows says, and any bytes are a number.
        unsafe {
            let memory = HGLOBAL(GetClipboardData(format).ok()?.0);
            let start = GlobalLock(memory).cast::<T>();
            if start.is_null() {
                return None;
            }
            let count = GlobalSize(memory) / size_of::<T>();
            let result = look(std::slice::from_raw_parts(start, count));
            // It says "no error" as an error when nobody else has it locked.
            let _ = GlobalUnlock(memory);
            Some(result)
        }
    }

    /// Files that a program has copied, by their paths.
    fn files(&self) -> Found {
        // SAFETY: the clipboard is open and keeps the memory. Windows never writes past the end of the
        // room that it is given.
        unsafe {
            let Ok(memory) = GetClipboardData(FILES) else {
                return Found::Nothing;
            };
            let files = HDROP(memory.0);
            let count = DragQueryFileW(files, u32::MAX, None);
            match count as usize {
                0 => return Found::Nothing,
                1..=MAX_ENTRIES => {}
                _ => return Found::TooLarge(Kind::Files),
            }
            let path = |index| {
                let mut path = vec![0; DragQueryFileW(files, index, None) as usize + 1];
                let length = DragQueryFileW(files, index, Some(&mut path));
                OsString::from_wide(&path[..length as usize]).into()
            };
            Found::Files((0..count).map(path).collect())
        }
    }

    fn write<T: Copy>(&self, format: u32, contents: &[T]) -> Result<(), Error> {
        let bytes = size_of_val(contents);
        // SAFETY: the new memory has this size. The clipboard takes it, unless that fails.
        unsafe {
            let memory = GlobalAlloc(GMEM_MOVEABLE, bytes)?;
            let start = GlobalLock(memory).cast::<T>();
            if !start.is_null() {
                copy_nonoverlapping(contents.as_ptr(), start, contents.len());
                let _ = GlobalUnlock(memory);
                if SetClipboardData(format, Some(HANDLE(memory.0))).is_ok() {
                    return Ok(());
                }
            }
            let error = Error::from_thread();
            let _ = GlobalFree(Some(memory));
            Err(error)
        }
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: it was opened by this thread.
        let _ = unsafe { CloseClipboard() };
    }
}

/// A window that nobody sees, because only a window can put something on the clipboard. It exists only
/// for that moment: Windows would send it messages, and other programs would wait for the answers.
struct Owner(HWND);

impl Owner {
    fn new() -> Result<Self, Error> {
        // SAFETY: the class is one of Windows' own.
        unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                PCWSTR::null(),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
        }
        .map(Self)
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        // SAFETY: this thread made it. What it put on the clipboard stays there.
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

/// Files as [`Open::files`] finds them.
fn list(paths: &[PathBuf]) -> Vec<u8> {
    let start = size_of::<DROPFILES>();
    // The end of the list is an empty path. The fields between are for the mouse, and the last one says
    // that the paths are UTF-16.
    let head = [start as u32, 0, 0, 0, 1];
    let mut bytes: Vec<u8> = head.iter().flat_map(|part| part.to_ne_bytes()).collect();
    debug_assert_eq!(bytes.len(), start);
    let units = paths
        .iter()
        .flat_map(|path| path.as_os_str().encode_wide().chain([0]));
    bytes.extend(units.chain([0]).flat_map(u16::to_ne_bytes));
    bytes
}

impl Clipboard for SystemClipboard {
    fn number(&mut self) -> u32 {
        number()
    }

    fn read(&mut self) -> Result<(Found, u32), Busy> {
        let open = Open::new(None)?;
        let found = if has(self.ours) {
            Found::Ours
        } else if self.is_private(&open) {
            Found::Nothing
        } else {
            let text = has(TEXT).then(|| open.read(TEXT, from_utf16));
            match text.flatten().unwrap_or(Found::Nothing) {
                Found::Nothing => {
                    // Its picture goes, also if it has put the file that it saved there too.
                    let is_snip = self.host && snip::owns_clipboard();
                    match has(FILES) && !is_snip {
                        true => open.files(),
                        false => match self.picture(&open) {
                            Found::Picture(raw) if is_snip => Found::Screenshot(raw),
                            Found::Nothing if has(FILES) => open.files(),
                            picture => picture,
                        },
                    }
                }
                text => text,
            }
        };
        // Only now, because what is made on demand changes it.
        Ok((found, number()))
    }

    fn write(&mut self, content: &Content, seen: u32) -> Result<u32, Busy> {
        if let Content::Files(remote) = content {
            let ole = match &mut self.ole {
                Some(ole) => ole,
                None => self.ole.insert(Ole::start().map_err(|_| Busy)?),
            };
            return ole.put(remote, seen);
        }
        let owner = Owner::new().map_err(|_| Busy)?;
        let open = Open::new(Some(owner.0))?;
        if number() != seen {
            return Err(Busy);
        }
        // SAFETY: the clipboard is open.
        unsafe { EmptyClipboard() }.map_err(|_| Busy)?;
        // The mark first, so that the rest is never there without it.
        open.write(self.ours, &[1u8])
            .and_then(|()| match content {
                Content::Text(text) => {
                    let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
                    open.write(TEXT, &text)
                }
                // In this order, because some programs take the first one that they know. Windows
                // makes the other kinds of bitmap from this one.
                Content::Picture(picture) => open
                    .write(self.png, &picture.png)
                    .and_then(|()| open.write(DIB, &picture.dib)),
                // The picture first, for programs that take either.
                Content::Screenshot(picture, saved) => open
                    .write(self.png, &picture.png)
                    .and_then(|()| open.write(DIB, &picture.dib))
                    .and_then(|()| self.write_files(&open, saved)),
                Content::Saved(saved) => self.write_files(&open, saved),
                Content::Files(_) => Ok(()),
            })
            .map_err(|_| Busy)?;
        // Before it is closed, so that whatever somebody copies right after this is noticed.
        Ok(number())
    }

    fn clear(&mut self, seen: u32) -> Option<u32> {
        self.ole.as_mut()?.clear(seen)
    }

    fn folder(&mut self) -> Option<Folder> {
        folders::local().map(|local| Folder::new(&local))
    }

    fn screenshot_name(&mut self) -> Option<fn() -> String> {
        (!self.host).then_some(snip::file_name)
    }

    fn files(&mut self) -> Result<Vec<PathBuf>, Busy> {
        let open = Open::new(None)?;
        match has(FILES).then(|| open.files()) {
            Some(Found::Files(paths)) => Ok(paths),
            None => Ok(Vec::new()),
            // There are some, but nobody can say which.
            Some(_) => Err(Busy),
        }
    }
}
