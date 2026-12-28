//! Starting and ending child programs, for the keeper and for the host.
//!
//! Each child gets a new job object from its very first instruction, and only the handles listed
//! for it, so two that start at the same moment never get each other's pipes.
#![cfg(windows)]

use std::mem::size_of_val;
use std::os::windows::io::{
    AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle, RawHandle,
};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use windows::Win32::Foundation::{
    HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation, WAIT_OBJECT_0,
};
use windows::Win32::Security::{
    CreateRestrictedToken, DISABLE_MAX_PRIVILEGE, LOGON32_LOGON_SERVICE, LOGON32_PROVIDER_DEFAULT,
    LogonUserW, PSID, SID, SID_AND_ATTRIBUTES, SID_IDENTIFIER_AUTHORITY, SetTokenInformation,
    TOKEN_MANDATORY_LABEL, TokenIntegrityLevel,
};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
};
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::SystemServices::{SE_GROUP_INTEGRITY, SECURITY_MANDATORY_LOW_RID};
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW, CreateProcessW,
    DETACHED_PROCESS, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
    GetExitCodeProcess, INFINITE, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST, PROCESS_CREATION_FLAGS,
    PROCESS_INFORMATION, ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW,
    TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
};
use windows::core::{Error, HSTRING, PCWSTR, PWSTR, w};
use wr_connect_update::Outcome;

/// The handle in the form that Windows functions take. Valid only while `owner` lives.
pub fn raw(owner: &impl AsRawHandle) -> HANDLE {
    HANDLE(owner.as_raw_handle())
}

/// Takes ownership of a handle that Windows has just made for this program.
///
/// # Safety
/// Nothing else may close it.
pub unsafe fn own(handle: HANDLE) -> OwnedHandle {
    // SAFETY: promised by the caller.
    unsafe { OwnedHandle::from_raw_handle(handle.0) }
}

/// Adds what was being done to an error of Windows.
pub fn explain(what: &str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("Failed while {what}: {e}")
}

/// A running program and its job. Dropping it ends the program and everything it started.
pub struct Child {
    process: Process,
    job: OwnedHandle,
}

/// Can be waited for on another thread.
#[derive(Clone)]
pub struct Process(Arc<OwnedHandle>);

impl From<OwnedHandle> for Process {
    fn from(handle: OwnedHandle) -> Self {
        Self(Arc::new(handle))
    }
}

impl AsRawHandle for Process {
    fn as_raw_handle(&self) -> RawHandle {
        self.0.as_raw_handle()
    }
}

impl AsHandle for Process {
    fn as_handle(&self) -> BorrowedHandle<'_> {
        self.0.as_handle()
    }
}

impl Process {
    /// The exit code, or `None` if it is still running after `limit`.
    pub fn wait(&self, limit: Option<Duration>) -> Option<u32> {
        let limit = limit.map_or(INFINITE, |limit| {
            limit.as_millis().min(u128::from(INFINITE - 1)) as u32
        });
        let mut code = 0;
        // SAFETY: the handle lives as long as `self`; valid out pointer.
        unsafe {
            if WaitForSingleObject(raw(&*self.0), limit) != WAIT_OBJECT_0 {
                return None;
            }
            let _ = GetExitCodeProcess(raw(&*self.0), &mut code);
        }
        Some(code)
    }
}

impl Child {
    /// Gives a new process that was started suspended a job of its own, and lets it run. `thread` is
    /// its only thread. The job belongs to the session of the process, so that may be another than
    /// this program's. If it fails, the process is gone.
    pub fn from_suspended(process: OwnedHandle, thread: OwnedHandle) -> Outcome<Self> {
        // SAFETY: valid handles.
        let job = job(JOB_OBJECT_LIMIT::default()).and_then(|job| unsafe {
            AssignProcessToJobObject(raw(&job), raw(&process))
                .map_err(explain("putting a program in its job"))?;
            Ok(job)
        });
        let job = job.inspect_err(|_| {
            // SAFETY: the handle is open, and the process has not run yet.
            let _ = unsafe { TerminateProcess(raw(&process), 1) };
        })?;
        let child = Self {
            process: process.into(),
            job,
        };
        // SAFETY: valid handle.
        if unsafe { ResumeThread(raw(&thread)) } == u32::MAX {
            return Err(explain("letting a program run")(Error::from_thread()));
        }
        Ok(child)
    }

    pub fn process(&self) -> &Process {
        &self.process
    }

    /// Ends every process in the job and waits for this one to be gone.
    pub fn end(self) {
        // SAFETY: the handle is owned by this struct. If it fails, closing the job does the same.
        let _ = unsafe { TerminateJobObject(raw(&self.job), 1) };
        self.process.wait(Some(Duration::from_secs(5)));
    }
}

/// The LocalService account, which has no password and few rights of its own.
/// Only SYSTEM can do this.
pub fn local_service() -> windows::core::Result<OwnedHandle> {
    let mut token = HANDLE::default();
    // This is the call that Microsoft gives for it in the documentation of LogonUserW.
    // SAFETY: constant strings and a valid out pointer; the handle is owned at once.
    unsafe {
        LogonUserW(
            w!("LocalService"),
            w!("NT AUTHORITY"),
            PCWSTR::null(),
            LOGON32_LOGON_SERVICE,
            LOGON32_PROVIDER_DEFAULT,
            &mut token,
        )?;
        Ok(own(token))
    }
}

/// A copy of a token without any privilege (except passing through folders, which everyone has)
/// and with low integrity, so it cannot change anything that belongs to ordinary programs, not
/// even to its own account.
pub fn limited(token: &OwnedHandle) -> windows::core::Result<OwnedHandle> {
    let mut copy = HANDLE::default();
    // SAFETY: valid handle and out pointer; the new handle is owned at once.
    let copy = unsafe {
        CreateRestrictedToken(
            raw(token),
            DISABLE_MAX_PRIVILEGE,
            None,
            None,
            None,
            &mut copy,
        )?;
        own(copy)
    };
    // S-1-16-4096, which is "low integrity".
    let mut low = SID {
        Revision: 1,
        SubAuthorityCount: 1,
        IdentifierAuthority: SID_IDENTIFIER_AUTHORITY {
            Value: [0, 0, 0, 0, 0, 16],
        },
        SubAuthority: [SECURITY_MANDATORY_LOW_RID as u32],
    };
    let label = TOKEN_MANDATORY_LABEL {
        Label: SID_AND_ATTRIBUTES {
            Sid: PSID(&mut low as *mut SID as *mut _),
            Attributes: SE_GROUP_INTEGRITY as u32,
        },
    };
    // SAFETY: the structure is the one this class takes, and its SID outlives the call.
    unsafe {
        SetTokenInformation(
            raw(&copy),
            TokenIntegrityLevel,
            &label as *const _ as *const _,
            size_of_val(&label) as u32,
        )
    }?;
    Ok(copy)
}

#[derive(PartialEq)]
pub enum Inherited {
    Reader,
    Writer,
}

/// Returns the reading and the writing end. Only the named one can be inherited.
pub fn pipe(inherited: Inherited) -> Outcome<(OwnedHandle, OwnedHandle)> {
    let (mut reader, mut writer) = (HANDLE::default(), HANDLE::default());
    // SAFETY: valid out pointers; both handles are owned at once.
    let (reader, writer) = unsafe {
        CreatePipe(&mut reader, &mut writer, None, 0).map_err(explain("making a pipe"))?;
        (own(reader), own(writer))
    };
    let_inherit(if inherited == Inherited::Reader {
        &reader
    } else {
        &writer
    })?;
    Ok((reader, writer))
}

pub fn let_inherit(handle: &OwnedHandle) -> Outcome<()> {
    // SAFETY: valid handle.
    unsafe { SetHandleInformation(raw(handle), HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT) }
        .map_err(explain("preparing a pipe"))
}

pub struct Start<'a> {
    pub exe: &'a Path,
    pub arguments: &'a str,
    /// `None` for this program's own rights.
    pub token: Option<&'a OwnedHandle>,
    pub input: Option<&'a OwnedHandle>,
    pub output: &'a OwnedHandle,
    pub error: Option<&'a OwnedHandle>,
    /// In addition to ending everything when the job is closed.
    pub limits: JOB_OBJECT_LIMIT,
}

pub fn start(wanted: &Start) -> Outcome<Child> {
    // Without a console, Windows does not send the child a console message when the PC shuts
    // down, which would end it before it is asked to stop.
    start_with(wanted, DETACHED_PROCESS)
}

/// The same with a console that nobody sees, for a program that expects one.
pub fn start_hidden(wanted: &Start) -> Outcome<Child> {
    start_with(wanted, CREATE_NO_WINDOW)
}

fn start_with(wanted: &Start, console: PROCESS_CREATION_FLAGS) -> Outcome<Child> {
    let job = job(wanted.limits)?;
    let jobs = [raw(&job)];
    let handles: Vec<HANDLE> = [wanted.input, Some(wanted.output), wanted.error]
        .into_iter()
        .flatten()
        .map(raw)
        .collect();
    let mut attributes = Attributes::new(2)?;
    attributes.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &handles)?;
    attributes.set(PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs)?;

    let exe = HSTRING::from(wanted.exe.as_os_str());
    let mut line: Vec<u16> = format!("\"{}\" {}", wanted.exe.display(), wanted.arguments)
        .encode_utf16()
        .chain([0])
        .collect();
    // Another account cannot use this program's desktop. Empty means Windows picks a fitting one.
    let mut no_desktop = [0u16];
    let standard = |handle: Option<&OwnedHandle>| handle.map_or(HANDLE::default(), raw);
    let startup = STARTUPINFOEXW {
        StartupInfo: STARTUPINFOW {
            cb: size_of::<STARTUPINFOEXW>() as u32,
            lpDesktop: match wanted.token {
                Some(_) => PWSTR(no_desktop.as_mut_ptr()),
                None => PWSTR::null(),
            },
            dwFlags: STARTF_USESTDHANDLES,
            hStdInput: standard(wanted.input),
            hStdOutput: standard(Some(wanted.output)),
            hStdError: standard(wanted.error),
            ..Default::default()
        },
        lpAttributeList: attributes.list(),
    };
    let mut info = PROCESS_INFORMATION::default();
    let flags = console | EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT;
    let command = Some(PWSTR(line.as_mut_ptr()));
    let startup = &startup.StartupInfo;
    // SAFETY: every string ends in zero, and they, the attributes and the handles outlive the
    // call. Both new handles are owned at once.
    unsafe {
        match wanted.token {
            Some(token) => CreateProcessAsUserW(
                Some(raw(token)),
                &exe,
                command,
                None,
                None,
                true,
                flags,
                None,
                None,
                startup,
                &mut info,
            ),
            None => CreateProcessW(
                &exe, command, None, None, true, flags, None, None, startup, &mut info,
            ),
        }
        .map_err(explain("starting a program"))?;
        drop(own(info.hThread));
        Ok(Child {
            process: Process(Arc::new(own(info.hProcess))),
            job,
        })
    }
}

/// A job whose only handle is the returned one, which cannot be inherited.
fn job(limits: JOB_OBJECT_LIMIT) -> Outcome<OwnedHandle> {
    let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | limits;
    // Used only with JOB_OBJECT_LIMIT_ACTIVE_PROCESS.
    info.BasicLimitInformation.ActiveProcessLimit = 1;
    // SAFETY: no name or attributes; the handle is owned at once; the structure is the one this
    // class takes.
    unsafe {
        let job = own(CreateJobObjectW(None, None).map_err(explain("making a job object"))?);
        SetInformationJobObject(
            raw(&job),
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const _,
            size_of_val(&info) as u32,
        )
        .map_err(explain("setting up a job object"))?;
        Ok(job)
    }
}

/// Extra settings for a new process. They refer to the values they were given.
struct Attributes<'a> {
    /// `usize` keeps it aligned.
    buffer: Vec<usize>,
    values: std::marker::PhantomData<&'a [HANDLE]>,
}

impl<'a> Attributes<'a> {
    fn new(count: u32) -> Outcome<Self> {
        let mut bytes = 0;
        // SAFETY: this call only asks for the size, so it always "fails". The second one gets a
        // buffer of at least that size.
        unsafe {
            let _ = InitializeProcThreadAttributeList(None, count, None, &mut bytes);
            let mut buffer = vec![0usize; bytes.div_ceil(size_of::<usize>())];
            let list = LPPROC_THREAD_ATTRIBUTE_LIST(buffer.as_mut_ptr() as *mut _);
            InitializeProcThreadAttributeList(Some(list), count, None, &mut bytes)
                .map_err(explain("preparing to start a program"))?;
            Ok(Self {
                buffer,
                values: std::marker::PhantomData,
            })
        }
    }

    fn list(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        LPPROC_THREAD_ATTRIBUTE_LIST(self.buffer.as_mut_ptr() as *mut _)
    }

    fn set(&mut self, attribute: u32, value: &'a [HANDLE]) -> Outcome<()> {
        // SAFETY: the list is initialised, and the value outlives it.
        unsafe {
            UpdateProcThreadAttribute(
                self.list(),
                0,
                attribute as usize,
                Some(value.as_ptr() as *const _),
                size_of_val(value),
                None,
                None,
            )
        }
        .map_err(explain("preparing to start a program"))
    }
}

impl Drop for Attributes<'_> {
    fn drop(&mut self) {
        // SAFETY: initialised in `new` and not used after this.
        unsafe { DeleteProcThreadAttributeList(self.list()) };
    }
}
