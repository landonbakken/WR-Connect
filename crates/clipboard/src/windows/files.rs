//! Files of the other computer on the Windows clipboard. Windows calls them virtual: programs see names
//! and sizes, and read what is in the files from a stream, while Explorer shows its progress window. So
//! nothing goes to a temporary folder first, but programs that need real files cannot paste them.
//!
//! The clipboard must be given such an object by a thread that never stops handling messages, or every
//! program that copies something would wait for it. But reading from the object waits for the network. So
//! the object lives where COM calls it on threads of its own (the multithreaded apartment), and the
//! thread of [`Ole`] only has a reference to it.

use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::copy_nonoverlapping;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard, Once, PoisonError};
use std::thread;

use windows::Win32::Foundation::{
    DATA_S_SAMEFORMATETC, DV_E_FORMATETC, DV_E_LINDEX, DV_E_TYMED, E_INVALIDARG, E_NOTIMPL,
    E_POINTER, ERROR_BUSY, ERROR_CANCELLED, ERROR_CONNECTION_ABORTED, ERROR_FILE_INVALID,
    ERROR_FILE_NOT_FOUND, ERROR_INVALID_DATA, ERROR_READ_FAULT, ERROR_SEM_TIMEOUT, FILETIME,
    HANDLE, HGLOBAL, OLE_E_ADVISENOTSUPPORTED, S_FALSE, S_OK, STG_E_ACCESSDENIED,
    STG_E_INVALIDFUNCTION, STG_E_MEDIUMFULL, WIN32_ERROR,
};
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL};
use windows::Win32::System::Com::Marshal::CoMarshalInterThreadInterfaceInStream;
use windows::Win32::System::Com::StructuredStorage::CoGetInterfaceAndReleaseStream;
use windows::Win32::System::Com::{
    CoGetCallerTID, CoIncrementMTAUsage, DATADIR_GET, DVASPECT_CONTENT, FORMATETC, IAdviseSink,
    IBindCtx, IDataObject, IDataObject_Impl, IEnumFORMATETC, IEnumSTATDATA, ISequentialStream_Impl,
    IStream, IStream_Impl, LOCKTYPE, STATFLAG, STATFLAG_NONAME, STATSTG, STGC, STGMEDIUM,
    STGMEDIUM_0, STGTY_STREAM, STREAM_SEEK, STREAM_SEEK_CUR, STREAM_SEEK_END, STREAM_SEEK_SET,
    TYMED_HGLOBAL, TYMED_ISTREAM,
};
use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::{
    DROPEFFECT_COPY, OleInitialize, OleSetClipboard, OleUninitialize,
};
use windows::Win32::System::Threading::{CreateEventW, GetCurrentThreadId, INFINITE, SetEvent};
use windows::Win32::UI::Shell::{
    CFSTR_FILECONTENTS, CFSTR_FILEDESCRIPTORW, CFSTR_PREFERREDDROPEFFECT, FD_ATTRIBUTES,
    FD_FILESIZE, FD_PROGRESSUI, FD_UNICODE, FD_WRITESTIME, FILEDESCRIPTORW,
    IDataObjectAsyncCapability, IDataObjectAsyncCapability_Impl, SHCreateStdEnumFmtEtc, SHStrDupW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_REMOVE,
    PeekMessageW, QS_ALLINPUT,
};
use windows::core::{BOOL, Error, HRESULT, HSTRING, Interface, PCWSTR, Ref, Result, implement};
use wr_connect_protocol::files::{Entry, Why};

use super::{OURS, number, owner_hangs, question};
use crate::Busy;
use crate::files::{Remote, RemoteFile, Trouble};

/// Milliseconds from 1601, where Windows' time begins, to 1970.
const TO_1970_MS: u64 = 11_644_473_600_000;
/// How much [`IStream::CopyTo`] reads at a time.
const BLOCK: usize = 256 * 1024;

#[link(name = "ole32")]
unsafe extern "system" {
    // The one in `windows` does not tell yes (`S_OK`) from no (`S_FALSE`).
    fn OleIsCurrentClipboard(object: *mut c_void) -> HRESULT;
}

/// The thread of [`Ole`]. Windows lets it ask for what a program wants that does not use COM.
static CLIPBOARD: AtomicU32 = AtomicU32::new(0);

/// Whether a wait now would hold up every program that uses the clipboard.
fn for_clipboard() -> bool {
    // SAFETY: it takes nothing.
    let caller = unsafe { CoGetCallerTID() };
    caller.is_ok_and(|caller| caller == CLIPBOARD.load(Ordering::Relaxed))
}

/// The files as an object that Explorer and other programs can paste. It must be made on a thread that
/// has not set up COM, or COM would make every call wait for that thread.
pub fn data_object(remote: Remote) -> Result<IDataObject> {
    static READY: Once = Once::new();
    READY.call_once(|| {
        // SAFETY: it takes nothing. It is never given back, which keeps COM ready until this program
        // ends. An error shows again in what follows.
        let _ = unsafe { CoIncrementMTAUsage() };
    });
    // SAFETY: the names are constants that end in zero.
    let format = |name: PCWSTR| unsafe { RegisterClipboardFormatW(name) as u16 };
    Ok(Files {
        remote,
        names: format(CFSTR_FILEDESCRIPTORW),
        contents: format(CFSTR_FILECONTENTS),
        effect: format(CFSTR_PREFERREDDROPEFFECT),
        ours: format(OURS),
        pasting: AtomicBool::new(false),
    }
    .into())
}

#[implement(IDataObject, IDataObjectAsyncCapability, Agile = false)]
struct Files {
    remote: Remote,
    names: u16,
    contents: u16,
    effect: u16,
    ours: u16,
    pasting: AtomicBool,
}

impl Files {
    fn formats(&self) -> [FORMATETC; 4] {
        // The mark first, as with everything else.
        [self.ours, self.names, self.contents, self.effect].map(|format| FORMATETC {
            cfFormat: format,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: match format == self.contents {
                true => TYMED_ISTREAM.0 as u32,
                false => TYMED_HGLOBAL.0 as u32,
            },
        })
    }

    fn has(&self, wanted: *const FORMATETC) -> Result<FORMATETC> {
        // SAFETY: COM promises that it is valid, if it is there at all.
        let wanted = *unsafe { wanted.as_ref() }.ok_or(E_POINTER)?;
        let formats = self.formats();
        let ours = formats.iter().find(|f| f.cfFormat == wanted.cfFormat);
        let ours = ours.ok_or(DV_E_FORMATETC)?;
        match wanted.tymed & ours.tymed {
            0 => Err(DV_E_TYMED.into()),
            _ => Ok(wanted),
        }
    }

    fn descriptors(&self) -> Vec<u8> {
        let entries = self.remote.entries();
        let mut bytes = Vec::with_capacity(4 + size_of_val(entries));
        bytes.extend((entries.len() as u32).to_ne_bytes());
        for entry in entries {
            let entry = descriptor(entry);
            // SAFETY: the structure is only numbers without gaps, because it is packed.
            bytes.extend(unsafe {
                std::slice::from_raw_parts((&raw const entry).cast::<u8>(), size_of_val(&entry))
            });
        }
        bytes
    }

    fn stream(&self, number: i32) -> Result<IStream> {
        // Some programs leave the number out if there is only one.
        let number = if number == -1 && self.remote.entries().len() == 1 {
            0
        } else {
            usize::try_from(number).map_err(|_| DV_E_LINDEX)?
        };
        let file = self.remote.open(number).ok_or(DV_E_LINDEX)?;
        let entry = &self.remote.entries()[number];
        Ok(Stream {
            name: entry.path.rsplit('/').next().unwrap_or_default().into(),
            modified: time(entry),
            file: Mutex::new(file),
        }
        .into())
    }
}

fn time(entry: &Entry) -> FILETIME {
    let time = entry.modified_ms.map_or(0, |ms| (ms + TO_1970_MS) * 10_000);
    FILETIME {
        dwLowDateTime: time as u32,
        dwHighDateTime: (time >> 32) as u32,
    }
}

fn descriptor(entry: &Entry) -> FILEDESCRIPTORW {
    let mut flags = FD_UNICODE.0 | FD_ATTRIBUTES.0 | FD_PROGRESSUI.0;
    if entry.modified_ms.is_some() {
        flags |= FD_WRITESTIME.0;
    }
    let mut attributes = FILE_ATTRIBUTE_DIRECTORY;
    if !entry.folder {
        flags |= FD_FILESIZE.0;
        attributes = FILE_ATTRIBUTE_NORMAL;
    }
    let mut name = [0; 260];
    // An offer with a longer one was refused, so there is always a zero at the end.
    let path = entry.path.replace('/', "\\");
    for (to, from) in name.iter_mut().take(259).zip(path.encode_utf16()) {
        *to = from;
    }
    FILEDESCRIPTORW {
        dwFlags: flags as u32,
        dwFileAttributes: attributes.0,
        ftLastWriteTime: time(entry),
        nFileSizeHigh: (entry.size >> 32) as u32,
        nFileSizeLow: entry.size as u32,
        cFileName: name,
        ..Default::default()
    }
}

/// Memory as the clipboard wants it, which belongs to whoever gets it.
fn global(bytes: &[u8]) -> Result<HGLOBAL> {
    // SAFETY: the new memory has this size, and nobody else knows it yet. Without `GMEM_MOVEABLE`
    // failing, locking it does not fail either.
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len())?;
        let start = GlobalLock(memory).cast::<u8>();
        if start.is_null() {
            return Err(Error::from_thread());
        }
        copy_nonoverlapping(bytes.as_ptr(), start, bytes.len());
        let _ = GlobalUnlock(memory);
        Ok(memory)
    }
}

impl IDataObject_Impl for Files_Impl {
    fn GetData(&self, wanted: *const FORMATETC) -> Result<STGMEDIUM> {
        let wanted = self.has(wanted)?;
        let (tymed, u) = if wanted.cfFormat == self.contents {
            if for_clipboard() {
                return Err(DV_E_FORMATETC.into());
            }
            let pstm = ManuallyDrop::new(Some(self.stream(wanted.lindex)?));
            (TYMED_ISTREAM, STGMEDIUM_0 { pstm })
        } else {
            let memory = if wanted.cfFormat == self.names {
                // Next, Explorer makes the folders, which a paste that is not wanted would leave there. It
                // asks on a thread of its own, so its windows go on working.
                if self.pasting.load(Ordering::Relaxed) && !for_clipboard() {
                    self.remote.allowed().map_err(explain)?;
                }
                global(&self.descriptors())?
            } else if wanted.cfFormat == self.effect {
                global(&DROPEFFECT_COPY.0.to_ne_bytes())?
            } else {
                global(&[1])?
            };
            (TYMED_HGLOBAL, STGMEDIUM_0 { hGlobal: memory })
        };
        Ok(STGMEDIUM {
            tymed: tymed.0 as u32,
            u,
            pUnkForRelease: ManuallyDrop::new(None),
        })
    }

    fn GetDataHere(&self, _: *const FORMATETC, _: *mut STGMEDIUM) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn QueryGetData(&self, wanted: *const FORMATETC) -> HRESULT {
        self.has(wanted).map_or_else(|e| e.code(), |_| S_OK)
    }

    fn GetCanonicalFormatEtc(&self, wanted: *const FORMATETC, same: *mut FORMATETC) -> HRESULT {
        if wanted.is_null() || same.is_null() {
            return E_POINTER;
        }
        // SAFETY: COM promises that both are valid, if they are there at all.
        unsafe {
            *same = *wanted;
            (*same).ptd = std::ptr::null_mut();
        }
        DATA_S_SAMEFORMATETC
    }

    /// Explorer says here how the paste went, which changes nothing.
    fn SetData(&self, _: *const FORMATETC, _: *const STGMEDIUM, _: BOOL) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn EnumFormatEtc(&self, direction: u32) -> Result<IEnumFORMATETC> {
        if direction != DATADIR_GET.0 as u32 {
            return Err(E_NOTIMPL.into());
        }
        // SAFETY: it copies the list.
        unsafe { SHCreateStdEnumFmtEtc(&self.formats()) }
    }

    fn DAdvise(&self, _: *const FORMATETC, _: u32, _: Ref<IAdviseSink>) -> Result<u32> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn DUnadvise(&self, _: u32) -> Result<()> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }

    fn EnumDAdvise(&self) -> Result<IEnumSTATDATA> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
}

/// Lets Explorer read the files on a thread of its own, so that its windows go on working.
impl IDataObjectAsyncCapability_Impl for Files_Impl {
    fn SetAsyncMode(&self, _: BOOL) -> Result<()> {
        Ok(())
    }

    fn GetAsyncMode(&self) -> Result<BOOL> {
        Ok(true.into())
    }

    fn StartOperation(&self, _: Ref<IBindCtx>) -> Result<()> {
        self.pasting.store(true, Ordering::Relaxed);
        self.remote.pasting(true);
        Ok(())
    }

    fn InOperation(&self) -> Result<BOOL> {
        Ok(self.pasting.load(Ordering::Relaxed).into())
    }

    fn EndOperation(&self, _: HRESULT, _: Ref<IBindCtx>, _: u32) -> Result<()> {
        self.pasting.store(false, Ordering::Relaxed);
        self.remote.pasting(false);
        Ok(())
    }
}

/// What is in one file.
#[implement(IStream, Agile = false)]
struct Stream {
    name: String,
    modified: FILETIME,
    file: Mutex<RemoteFile>,
}

impl Stream {
    fn file(&self) -> MutexGuard<'_, RemoteFile> {
        self.file.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Explorer shows Windows' own text for these, but should take the last one for a paste that the user ended.
fn explain(trouble: Trouble) -> HRESULT {
    let error: WIN32_ERROR = match trouble {
        Trouble::There(Why::NotOffered) => ERROR_FILE_NOT_FOUND,
        Trouble::There(Why::Changed) => ERROR_FILE_INVALID,
        Trouble::There(Why::Unreadable) => ERROR_READ_FAULT,
        Trouble::There(Why::Busy) | Trouble::Busy => ERROR_BUSY,
        Trouble::Lost => ERROR_CONNECTION_ABORTED,
        Trouble::Stalled => ERROR_SEM_TIMEOUT,
        Trouble::Wrong => ERROR_INVALID_DATA,
        Trouble::Cancelled => ERROR_CANCELLED,
    };
    error.to_hresult()
}

/// # Safety
/// `to` must be null or valid.
unsafe fn tell<T>(to: *mut T, value: T) {
    if !to.is_null() {
        // SAFETY: promised by the caller.
        unsafe { to.write(value) };
    }
}

impl ISequentialStream_Impl for Stream_Impl {
    fn Read(&self, room: *mut c_void, length: u32, read: *mut u32) -> HRESULT {
        if room.is_null() {
            return E_POINTER;
        }
        // SAFETY: COM promises that there is this much room, which is only written to.
        let room = unsafe { std::slice::from_raw_parts_mut(room.cast::<u8>(), length as usize) };
        let result = self.file().read(room);
        // SAFETY: COM promises that it is valid, if it is there at all.
        unsafe { tell(read, result.unwrap_or(0) as u32) };
        match result {
            Ok(count) if count == length as usize => S_OK,
            Ok(_) => S_FALSE,
            Err(trouble) => explain(trouble),
        }
    }

    fn Write(&self, _: *const c_void, _: u32, _: *mut u32) -> HRESULT {
        STG_E_ACCESSDENIED
    }
}

impl IStream_Impl for Stream_Impl {
    fn Seek(&self, by: i64, origin: STREAM_SEEK, position: *mut u64) -> Result<()> {
        let mut file = self.file();
        let start = match origin {
            STREAM_SEEK_SET => 0,
            STREAM_SEEK_CUR => file.position(),
            STREAM_SEEK_END => file.size(),
            _ => return Err(E_INVALIDARG.into()),
        };
        let to = start.checked_add_signed(by);
        let to = to.filter(|to| *to <= file.size()).ok_or(E_INVALIDARG)?;
        file.seek(to);
        // SAFETY: COM promises that it is valid, if it is there at all.
        unsafe { tell(position, to) };
        Ok(())
    }

    fn SetSize(&self, _: u64) -> Result<()> {
        Err(STG_E_ACCESSDENIED.into())
    }

    fn CopyTo(
        &self,
        other: Ref<IStream>,
        length: u64,
        read: *mut u64,
        written: *mut u64,
    ) -> Result<()> {
        let other = other.ok()?;
        let mut file = self.file();
        let mut block = vec![0; BLOCK.min(file.size() as usize)];
        let mut done = 0;
        let result = loop {
            let most = (length - done).min(block.len() as u64) as usize;
            let count = match file.read(&mut block[..most]) {
                Ok(0) => break Ok(()),
                Ok(count) => count,
                Err(trouble) => break Err(explain(trouble).into()),
            };
            let mut taken = 0;
            // SAFETY: the block has this many bytes.
            let result =
                unsafe { other.Write(block.as_ptr().cast(), count as u32, Some(&raw mut taken)) };
            done += u64::from(taken);
            if let Err(why) = result.ok() {
                break Err(why);
            }
            if taken as usize != count {
                break Err(STG_E_MEDIUMFULL.into());
            }
        };
        // SAFETY: COM promises that they are valid, if they are there at all.
        unsafe {
            tell(read, done);
            tell(written, done);
        }
        result
    }

    fn Commit(&self, _: &STGC) -> Result<()> {
        Ok(())
    }

    fn Revert(&self) -> Result<()> {
        Ok(())
    }

    fn LockRegion(&self, _: u64, _: u64, _: &LOCKTYPE) -> Result<()> {
        Err(STG_E_INVALIDFUNCTION.into())
    }

    fn UnlockRegion(&self, _: u64, _: u64, _: u32) -> Result<()> {
        Err(STG_E_INVALIDFUNCTION.into())
    }

    fn Stat(&self, about: *mut STATSTG, flags: &STATFLAG) -> Result<()> {
        if about.is_null() {
            return Err(E_POINTER.into());
        }
        let mut stat = STATSTG {
            r#type: STGTY_STREAM.0 as u32,
            cbSize: self.file().size(),
            mtime: self.modified,
            ..Default::default()
        };
        // SAFETY: the name ends in zero and the caller frees the copy. COM promises that `about` is
        // valid.
        unsafe {
            if flags.0 & STATFLAG_NONAME.0 == 0 {
                stat.pwcsName = SHStrDupW(&HSTRING::from(&self.name))?;
            }
            about.write(stat);
        }
        Ok(())
    }

    fn Clone(&self) -> Result<IStream> {
        Err(E_NOTIMPL.into())
    }
}

/// A reference to an object on its way to another thread, which must take it out.
struct Moving(*mut c_void);

// SAFETY: the stream of `CoMarshalInterThreadInterfaceInStream` is made for that.
unsafe impl Send for Moving {}

enum Task {
    Put(Moving),
    Clear,
}

/// The thread that gives files to the clipboard. When it ends it takes them away again.
pub struct Ole {
    /// Each with the number of the clipboard that it is for.
    tasks: Option<Sender<(Task, u32)>>,
    numbers: Receiver<Option<u32>>,
    /// Set when there is a task or no more of them.
    news: Arc<OwnedHandle>,
}

impl Ole {
    pub fn start() -> Result<Self> {
        // SAFETY: no name or attributes; the handle is owned at once.
        let news =
            unsafe { OwnedHandle::from_raw_handle(CreateEventW(None, false, false, None)?.0) };
        let news = Arc::new(news);
        let (tasks, for_thread) = mpsc::channel();
        let (tell, numbers) = mpsc::channel();
        let wakes = news.clone();
        thread::Builder::new()
            .spawn(move || serve(&for_thread, &tell, &wakes))
            .map_err(|_| Error::from_thread())?;
        Ok(Self {
            tasks: Some(tasks),
            numbers,
            news,
        })
    }

    pub fn put(&mut self, remote: &Remote, seen: u32) -> std::result::Result<u32, Busy> {
        let moving = data_object(remote.clone().with_question(question::Window));
        let moving = moving.and_then(|object| {
            // SAFETY: the object is valid, and the other thread takes it out of the stream.
            unsafe { CoMarshalInterThreadInterfaceInStream(&IDataObject::IID, &object) }
        });
        let moving = Moving(IStream::into_raw(moving.map_err(|_| Busy)?));
        self.ask(Task::Put(moving), seen).ok_or(Busy)
    }

    pub fn clear(&mut self, seen: u32) -> Option<u32> {
        self.ask(Task::Clear, seen)
    }

    fn ask(&mut self, task: Task, seen: u32) -> Option<u32> {
        self.tasks.as_ref()?.send((task, seen)).ok()?;
        self.wake();
        self.numbers.recv().ok()?
    }

    fn wake(&self) {
        // SAFETY: a valid handle.
        let _ = unsafe { SetEvent(HANDLE(self.news.as_raw_handle())) };
    }
}

impl Drop for Ole {
    fn drop(&mut self) {
        self.tasks = None;
        self.wake();
    }
}

fn serve(tasks: &Receiver<(Task, u32)>, tell: &Sender<Option<u32>>, news: &OwnedHandle) {
    // SAFETY: it takes nothing.
    CLIPBOARD.store(unsafe { GetCurrentThreadId() }, Ordering::Relaxed);
    // SAFETY: it is this thread's first use of COM, and undone at the end.
    if unsafe { OleInitialize(None) }.is_err() {
        // The channels close, which whoever asks takes for a clipboard that is busy.
        return;
    }
    let mut current = None;
    loop {
        match tasks.try_recv() {
            Ok((task, seen)) => {
                // An error means that the other thread is gone, which shows next time.
                let _ = tell.send(perform(task, seen, &mut current));
                continue;
            }
            Err(TryRecvError::Disconnected) => break,
            Err(TryRecvError::Empty) => {}
        }
        // SAFETY: valid handle, and a message that only these calls use.
        unsafe {
            let news = [HANDLE(news.as_raw_handle())];
            MsgWaitForMultipleObjectsEx(Some(&news), INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
        }
    }
    perform(Task::Clear, number(), &mut current);
    drop(current);
    // SAFETY: it belongs to the call above.
    unsafe { OleUninitialize() };
}

/// Returns the new number of the clipboard, or `None` if it was left as it is.
fn perform(task: Task, seen: u32, current: &mut Option<IDataObject>) -> Option<u32> {
    let new = match task {
        // SAFETY: it is a stream with this object, and taken out only once.
        Task::Put(Moving(stream)) => Some(unsafe {
            CoGetInterfaceAndReleaseStream::<_, IDataObject>(&*ManuallyDrop::new(
                IStream::from_raw(stream),
            ))
            .ok()?
        }),
        // Whatever somebody else has put there stays.
        Task::Clear if current.as_ref().is_some_and(is_current) => None,
        Task::Clear => return None,
    };
    // For taking ours away it is enough that they are still there.
    if owner_hangs() || (new.is_some() && number() != seen) {
        return None;
    }
    // SAFETY: this thread has called `OleInitialize` and handles messages.
    unsafe { OleSetClipboard(new.as_ref()) }.ok()?;
    *current = new;
    let new_number = number();
    // If somebody was faster, their number must not pass for ours.
    match current.as_ref().is_none_or(is_current) {
        true => Some(new_number),
        false => Some(seen),
    }
}

fn is_current(object: &IDataObject) -> bool {
    // SAFETY: a valid object. The call only compares it.
    unsafe { OleIsCurrentClipboard(object.as_raw()) == S_OK }
}
