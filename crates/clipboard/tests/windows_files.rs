//! What other programs get when they paste files on Windows. The object is used directly, and never put
//! on the real clipboard.
#![cfg(windows)]

mod common;

use std::ffi::c_void;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use common::{Pair, folder, large};
use windows::Win32::Foundation::{ERROR_CONNECTION_ABORTED, HGLOBAL, POINTL, S_OK};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::Marshal::CoMarshalInterThreadInterfaceInStream;
use windows::Win32::System::Com::StructuredStorage::CoGetInterfaceAndReleaseStream;
use windows::Win32::System::Com::{
    DVASPECT_CONTENT, FORMATETC, IDataObject, IStream, STGMEDIUM, TYMED_HGLOBAL, TYMED_ISTREAM,
};
use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows::Win32::System::Memory::{GlobalLock, GlobalSize};
use windows::Win32::System::Ole::{
    DROPEFFECT_COPY, IDropTarget, OleGetClipboard, OleInitialize, ReleaseStgMedium,
};
use windows::Win32::System::SystemServices::MK_LBUTTON;
use windows::Win32::UI::Shell::{
    BHID_SFUIObject, CFSTR_FILECONTENTS, CFSTR_FILEDESCRIPTORW, FILEDESCRIPTORW,
    IDataObjectAsyncCapability, IShellItem, SHCreateItemFromParsingName,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, EnumWindows, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible, MSG,
    PM_REMOVE, PeekMessageW, PostMessageW, TranslateMessage, WM_CLOSE,
};
use windows::core::{BOOL, HRESULT, HSTRING, Interface, PCWSTR};
use wr_connect_clipboard::files::Remote;
use wr_connect_clipboard::question::Question;
use wr_connect_clipboard::{Clipboard, Content, Found, SystemClipboard, data_object};

/// Gives the object to a thread like that of a window, as COM gives it to another program.
fn with_object(remote: Remote, work: impl FnOnce(IDataObject) + Send + 'static) {
    let object = data_object(remote).unwrap();
    // SAFETY: the object is valid, and the thread takes it out of the stream once.
    let moving = unsafe { CoMarshalInterThreadInterfaceInStream(&IDataObject::IID, &object) };
    let moving = moving.unwrap().into_raw() as usize;
    // SAFETY: as above, and the thread uses COM for nothing else.
    let thread = thread::spawn(move || unsafe {
        OleInitialize(None).unwrap();
        let stream = std::mem::ManuallyDrop::new(IStream::from_raw(moving as *mut c_void));
        work(CoGetInterfaceAndReleaseStream(&*stream).unwrap());
    });
    thread.join().unwrap();
}

/// # Safety
/// The object must be valid.
unsafe fn get(object: &IDataObject, format: PCWSTR, tymed: i32, index: i32) -> STGMEDIUM {
    let wanted = FORMATETC {
        // SAFETY: the name is a constant that ends in zero.
        cfFormat: unsafe { RegisterClipboardFormatW(format) } as u16,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: index,
        tymed: tymed as u32,
    };
    // SAFETY: promised by the caller.
    unsafe {
        assert_eq!(object.QueryGetData(&wanted), S_OK);
        object.GetData(&wanted).unwrap()
    }
}

/// # Safety
/// The object must be valid.
unsafe fn contents(object: &IDataObject, index: i32) -> IStream {
    // SAFETY: the medium holds a stream, because nothing else was asked for.
    unsafe {
        let mut medium = get(object, CFSTR_FILECONTENTS, TYMED_ISTREAM.0, index);
        let stream = (*medium.u.pstm).clone().unwrap();
        ReleaseStgMedium(&mut medium);
        stream
    }
}

fn read(stream: &IStream, room: &mut [u8]) -> (HRESULT, usize) {
    let mut count = 0;
    let length = room.len() as u32;
    // SAFETY: the room has this length.
    let result = unsafe { stream.Read(room.as_mut_ptr().cast(), length, Some(&mut count)) };
    (result, count as usize)
}

#[test]
fn another_program_reads_names_and_contents() {
    let from = folder("object");
    fs::create_dir(from.join("folder")).unwrap();
    fs::write(from.join("folder/large"), large()).unwrap();
    let pair = Pair::new();
    let remote = pair.offer(&[from.join("folder")]);
    // SAFETY: the object is valid, and the memory is as large as Windows says.
    with_object(remote, |object| unsafe {
        let is_async: IDataObjectAsyncCapability = object.cast().unwrap();
        assert!(is_async.GetAsyncMode().unwrap().as_bool());

        let mut medium = get(&object, CFSTR_FILEDESCRIPTORW, TYMED_HGLOBAL.0, -1);
        let memory: HGLOBAL = medium.u.hGlobal;
        let start = GlobalLock(memory).cast::<u8>();
        assert!(GlobalSize(memory) >= 4 + 2 * size_of::<FILEDESCRIPTORW>());
        assert_eq!(start.cast::<u32>().read_unaligned(), 2);
        let name = |index| {
            let file = start.add(4).cast::<FILEDESCRIPTORW>().add(index);
            let file = file.read_unaligned();
            let name = file.cFileName;
            let end = name.iter().position(|unit| *unit == 0).unwrap();
            (String::from_utf16_lossy(&name[..end]), file.nFileSizeLow)
        };
        assert_eq!(name(0), ("folder".into(), 0));
        assert_eq!(name(1), (r"folder\large".into(), large().len() as u32));
        ReleaseStgMedium(&mut medium);

        let stream = contents(&object, 1);
        let mut all = vec![0; large().len() + 1];
        let (result, count) = read(&stream, &mut all);
        assert!(result.is_ok() && all[..count] == large());
    });
}

#[test]
fn another_program_is_told_of_a_lost_connection() {
    let from = folder("object-lost").join("large");
    fs::write(&from, large()).unwrap();
    let pair = Pair::new();
    let remote = pair.offer(&[from]);
    with_object(remote, move |object| {
        // SAFETY: the object is valid.
        let stream = unsafe { contents(&object, 0) };
        assert_eq!(read(&stream, &mut [0; 1000]), (S_OK, 1000));
        pair.disconnect();
        let (result, count) = read(&stream, &mut vec![0; large().len()]);
        assert_eq!((result, count), (ERROR_CONNECTION_ABORTED.to_hresult(), 0));
    });
}

#[test]
#[ignore = "replaces what is on the clipboard of whoever runs it"]
fn files_go_on_the_real_clipboard_and_off_again() {
    let from = folder("real-clipboard").join("file");
    fs::write(&from, large()).unwrap();
    let remote = Pair::new().offer(&[from]);
    let clipboard = &mut SystemClipboard::new();
    let seen = clipboard.number();
    let number = clipboard.write(&Content::Files(remote), seen).ok().unwrap();
    assert!(matches!(clipboard.read(), Ok((Found::Ours, same)) if same == number));
    let thread = thread::spawn(|| {
        // SAFETY: the thread uses COM for nothing else.
        let stream = unsafe {
            OleInitialize(None).unwrap();
            contents(&OleGetClipboard().unwrap(), 0)
        };
        assert_eq!(read(&stream, &mut [0; 1000]), (S_OK, 1000));
    });
    thread.join().unwrap();
    assert!(clipboard.clear(number).is_some());
    assert!(matches!(clipboard.read(), Ok((Found::Nothing, _))));
}

/// Drops the files on a folder as if with the mouse, which is what Explorer does for a paste too, and
/// handles messages until `done`. The titles of windows that showed up are closed and returned.
fn drop_on(object: &IDataObject, to: &Path, mut done: impl FnMut() -> bool) -> Vec<String> {
    let mut titles = Vec::new();
    // SAFETY: this thread has called `OleInitialize`, and every object is valid.
    unsafe {
        let to = HSTRING::from(to.to_str().unwrap());
        let to: IShellItem = SHCreateItemFromParsingName(&to, None).unwrap();
        let target: IDropTarget = to.BindToHandler(None, &BHID_SFUIObject).unwrap();
        let mut effect = DROPEFFECT_COPY;
        let at = POINTL::default();
        target
            .DragEnter(object, MK_LBUTTON, at, &mut effect)
            .unwrap();
        assert_eq!(effect, DROPEFFECT_COPY, "the folder does not take them");
        target.Drop(object, MK_LBUTTON, at, &mut effect).unwrap();
        let end = Instant::now() + Duration::from_secs(30);
        while !done() {
            assert!(Instant::now() < end, "it did not end: {titles:?}");
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            let _ = EnumWindows(Some(close_own), LPARAM(&raw mut titles as isize));
            thread::sleep(Duration::from_millis(10));
        }
    }
    titles
}

/// Only an error stays open long enough to need it.
unsafe extern "system" fn close_own(window: HWND, titles: LPARAM) -> BOOL {
    // SAFETY: `drop_on` passes its own list, and the rest takes any window.
    unsafe {
        let mut process = 0;
        GetWindowThreadProcessId(window, Some(&mut process));
        let mut title = [0; 200];
        let length = GetWindowTextW(window, &mut title) as usize;
        if process == std::process::id() && IsWindowVisible(window).as_bool() && length > 0 {
            let titles = &mut *(titles.0 as *mut Vec<String>);
            let title = String::from_utf16_lossy(&title[..length]);
            if title.contains("Interrupted") || title.contains("Error") {
                let _ = PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            if !titles.contains(&title) {
                titles.push(title);
            }
        }
    }
    true.into()
}

#[test]
#[ignore = "shows Explorer's progress window for a moment"]
fn explorer_pastes_into_a_folder() {
    let (from, to) = (folder("explorer-from"), folder("explorer-to"));
    fs::create_dir_all(from.join("folder/inside")).unwrap();
    fs::write(from.join("folder/inside/large"), large()).unwrap();
    fs::write(from.join("folder/nothing"), "").unwrap();
    fs::write(from.join("small.txt"), "small").unwrap();
    let pair = Pair::new();
    let remote = pair.offer(&[from.join("small.txt"), from.join("folder")]);
    with_object(remote, move |object| {
        let is_async: IDataObjectAsyncCapability = object.cast().unwrap();
        let mut began = false;
        // SAFETY: the object is valid.
        let titles = drop_on(&object, &to, || unsafe {
            let busy = is_async.InOperation().unwrap().as_bool();
            began |= busy;
            began && !busy
        });
        println!("{titles:?}");
        for path in ["folder/inside/large", "folder/nothing", "small.txt"] {
            let (sent, got) = (fs::read(from.join(path)), fs::read(to.join(path)));
            assert!(sent.unwrap() == got.unwrap(), "{path}");
            let time = |folder: &Path| fs::metadata(folder.join(path)).unwrap().modified().unwrap();
            let apart = time(&from).duration_since(time(&to)).unwrap_or_default();
            assert!(apart < Duration::from_secs(1), "{path}");
        }
    });
}

#[test]
#[ignore = "shows Explorer's progress window and an error for a moment"]
fn explorer_leaves_no_half_file() {
    let (from, to) = (folder("explorer-lost-from"), folder("explorer-lost-to"));
    let file = fs::File::create(from.join("huge")).unwrap();
    // Long enough to lose the connection in the middle.
    file.set_len(3_000_000_000).unwrap();
    let pair = Pair::new();
    let remote = pair.offer(&[from.join("huge")]);
    with_object(remote, move |object| {
        let is_async: IDataObjectAsyncCapability = object.cast().unwrap();
        let mut left = Vec::new();
        let begun = Instant::now();
        let mut lost = false;
        let mut began = false;
        // SAFETY: the object is valid.
        let titles = drop_on(&object, &to, || unsafe {
            if !lost && begun.elapsed() > Duration::from_millis(700) {
                lost = true;
                left.push(to.read_dir().unwrap().count());
                pair.disconnect();
            }
            let busy = is_async.InOperation().unwrap().as_bool();
            began |= busy;
            lost && began && !busy
        });
        println!("{titles:?}, files in the middle: {left:?}");
        assert_eq!(to.read_dir().unwrap().count(), 0);
        fs::remove_file(from.join("huge")).unwrap();
    });
}

/// Takes a while to answer, as a person does.
struct Pretend {
    asked: Arc<AtomicUsize>,
    answer: bool,
}

impl Question for Pretend {
    fn ask(&self, _: &str, _: Box<dyn Fn() -> bool>) -> bool {
        self.asked.fetch_add(1, Ordering::Relaxed);
        thread::sleep(Duration::from_secs(1));
        self.answer
    }
}

#[test]
#[ignore = "shows Explorer's progress window for a moment"]
fn explorer_makes_nothing_before_the_answer() {
    let (from, to) = (folder("explorer-asks-from"), folder("explorer-asks-to"));
    fs::create_dir_all(from.join("folder/inside")).unwrap();
    for name in ["folder/one", "folder/inside/two"] {
        let file = fs::File::create(from.join(name)).unwrap();
        file.set_len(3_000_000).unwrap();
    }
    let pair = Pair::new();
    let remote = pair.offer(&[from.join("folder")]);
    for answer in [false, true] {
        let asked = Arc::new(AtomicUsize::new(0));
        let question = Pretend {
            asked: asked.clone(),
            answer,
        };
        let to = to.clone();
        with_object(remote.clone().with_question(question), move |object| {
            let is_async: IDataObjectAsyncCapability = object.cast().unwrap();
            let (mut began, mut last, mut longest) = (false, Instant::now(), Duration::ZERO);
            // SAFETY: the object is valid.
            let titles = drop_on(&object, &to, || unsafe {
                longest = longest.max(last.elapsed());
                last = Instant::now();
                let busy = is_async.InOperation().unwrap().as_bool();
                began |= busy;
                began && !busy
            });
            println!("{titles:?}, the window stood still for {longest:?}");
            assert!(longest < Duration::from_millis(700));
            assert_eq!(asked.load(Ordering::Relaxed), 1);
            assert_eq!(to.join("folder/inside/two").exists(), answer);
            assert_eq!(to.read_dir().unwrap().count(), usize::from(answer));
        });
    }
}
