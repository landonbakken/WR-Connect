//! The two named pipes between main and the session agent. They need names, because Windows cannot
//! hand handles to a process in another session.
//!
//! Only the account that runs main can open them, which is SYSTEM when the keeper started it. Each
//! side also checks that the other end is the process it expects.

use std::io::{self, ErrorKind, Read, Write};
use std::os::windows::io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_OPERATION_ABORTED,
    ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE, HANDLE, HLOCAL, LocalFree, WAIT_OBJECT_0,
};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::Cryptography::ProcessPrng;
use windows::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, SECURITY_MAX_SID_SIZE,
    TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_FLAGS_AND_ATTRIBUTES,
    FILE_SHARE_NONE, OPEN_EXISTING, PIPE_ACCESS_INBOUND, PIPE_ACCESS_OUTBOUND, ReadFile,
    SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, WriteFile,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, GetNamedPipeServerProcessId,
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, GetProcessId, INFINITE, OpenProcess, OpenProcessToken,
    PROCESS_SYNCHRONIZE, WaitForMultipleObjects,
};
use windows::core::{Error, HSTRING, PWSTR};
use wr_connect_update::Outcome;

use super::messages::{AgentToMain, MainToAgent};
use super::{Receiver, Sender};

/// How much Windows holds for a reader that is behind.
const BUFFER: u32 = 64 * 1024;

fn explain(what: &str) -> impl Fn(Error) -> String {
    move |e| format!("Failed while {what}: {e}")
}

fn raw(handle: &OwnedHandle) -> HANDLE {
    HANDLE(handle.as_raw_handle())
}

/// Takes ownership of a handle that Windows has just made for this program.
///
/// # Safety
/// Nothing else may close it.
unsafe fn own(handle: HANDLE) -> OwnedHandle {
    // SAFETY: promised by the caller.
    unsafe { OwnedHandle::from_raw_handle(handle.0) }
}

/// Main's ends of the pipes, before the agent has opened them.
pub struct Waiting {
    name: String,
    to_agent: OwnedHandle,
    from_agent: OwnedHandle,
}

impl Waiting {
    /// Makes both pipes. Do it before starting the agent.
    pub fn new() -> Outcome<Self> {
        let mut random = [0; 16];
        // SAFETY: only fills the array.
        unsafe { ProcessPrng(&mut random) }
            .ok()
            .map_err(explain("making a random name"))?;
        let name = format!("{:032x}", u128::from_ne_bytes(random));
        let access = OnlyThisAccount::new()?;
        Ok(Self {
            to_agent: create(&to_agent(&name), PIPE_ACCESS_OUTBOUND, &access)?,
            from_agent: create(&from_agent(&name), PIPE_ACCESS_INBOUND, &access)?,
            name,
        })
    }

    /// What the agent needs for [`connect`].
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Waits for `agent`, the process that was just started, to open both pipes. Refuses any other
    /// process.
    pub fn accept(
        self,
        agent: impl AsHandle,
        limit: Duration,
    ) -> Outcome<(Sender<Pipe, MainToAgent>, Receiver<Pipe, AgentToMain>)> {
        let end = Instant::now() + limit;
        let agent = agent
            .as_handle()
            .try_clone_to_owned()
            .map_err(|e| format!("Failed while watching the session agent: {e}"))?;
        // SAFETY: valid handle.
        let expected = unsafe { GetProcessId(raw(&agent)) };
        let agent = Arc::new(agent);
        let accept = |handle| {
            let pipe = Pipe::new(handle, agent.clone())?;
            let left = end.saturating_duration_since(Instant::now());
            // SAFETY: connecting uses no buffer.
            let connected = unsafe {
                pipe.wait_for(Some(left), |operation| {
                    ConnectNamedPipe(raw(&pipe.handle), Some(operation))
                })
            };
            match connected {
                // The agent was faster.
                Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => {}
                Err(e) if e.code() == ERROR_OPERATION_ABORTED.to_hresult() => {
                    return Err("The session agent ended or did not connect in time.".into());
                }
                result => {
                    result.map_err(explain("waiting for the session agent"))?;
                }
            }
            let mut client = 0;
            // SAFETY: valid handle and out pointer.
            unsafe { GetNamedPipeClientProcessId(raw(&pipe.handle), &mut client) }
                .map_err(explain("checking the session agent"))?;
            if client == 0 || client != expected {
                return Err("Another program opened the session agent's pipe.".to_string());
            }
            Ok(pipe)
        };
        Ok((
            Sender::new(accept(self.to_agent)?),
            Receiver::new(accept(self.from_agent)?),
        ))
    }
}

/// The agent's side: opens the pipes of the process `main`, which is [`parent`].
pub fn connect(
    name: &str,
    main: u32,
) -> Outcome<(Sender<Pipe, AgentToMain>, Receiver<Pipe, MainToAgent>)> {
    // SAFETY: the handle is owned at once.
    let process = unsafe {
        own(OpenProcess(PROCESS_SYNCHRONIZE, false, main)
            .map_err(explain("watching the main process"))?)
    };
    let process = Arc::new(process);
    let open = |path: HSTRING, access| {
        // The last flags keep a false server from acting with this process's rights.
        let flags = FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION;
        // SAFETY: the name outlives the call, and the handle is owned at once.
        let handle = unsafe {
            own(CreateFileW(
                &path,
                access,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                flags,
                None,
            )
            .map_err(explain("opening the main process's pipe"))?)
        };
        let mut server = 0;
        // SAFETY: valid handle and out pointer.
        unsafe { GetNamedPipeServerProcessId(raw(&handle), &mut server) }
            .map_err(explain("checking the main process"))?;
        if server != main {
            return Err("The pipe does not belong to the main process.".to_string());
        }
        Pipe::new(handle, process.clone())
    };
    let receiver = open(to_agent(name), GENERIC_READ.0)?;
    let sender = open(from_agent(name), GENERIC_WRITE.0)?;
    Ok((Sender::new(sender), Receiver::new(receiver)))
}

/// The process that started this one.
pub fn parent() -> Outcome<u32> {
    let what = explain("finding the main process");
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: the snapshot is owned at once, and the structure's size is set.
    unsafe {
        let snapshot = own(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).map_err(&what)?);
        Process32FirstW(raw(&snapshot), &mut entry).map_err(&what)?;
        while entry.th32ProcessID != std::process::id() {
            Process32NextW(raw(&snapshot), &mut entry).map_err(&what)?;
        }
    }
    Ok(entry.th32ParentProcessID)
}

fn to_agent(name: &str) -> HSTRING {
    format!(r"\\.\pipe\wr-connect-{name}-to-agent").into()
}

fn from_agent(name: &str) -> HSTRING {
    format!(r"\\.\pipe\wr-connect-{name}-from-agent").into()
}

/// Makes a pipe that one program on this PC can open once. Fails if the name is taken.
fn create(
    path: &HSTRING,
    direction: FILE_FLAGS_AND_ATTRIBUTES,
    access: &OnlyThisAccount,
) -> Outcome<OwnedHandle> {
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: access.0.0,
        bInheritHandle: false.into(),
    };
    // SAFETY: the name and attributes outlive the call, and the handle is owned at once.
    unsafe {
        let handle = CreateNamedPipeW(
            path,
            direction | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            BUFFER,
            BUFFER,
            0,
            Some(&attributes),
        );
        if handle.is_invalid() {
            return Err(explain("making a named pipe")(Error::from_thread()));
        }
        Ok(own(handle))
    }
}

/// Permissions that let in only the account this process runs as.
struct OnlyThisAccount(PSECURITY_DESCRIPTOR);

impl OnlyThisAccount {
    fn new() -> Outcome<Self> {
        let what = explain("preparing a pipe's permissions");
        // `usize` keeps it aligned for the structure that Windows puts at its start.
        const ROOM: usize = size_of::<TOKEN_USER>() + SECURITY_MAX_SID_SIZE as usize;
        let mut user = [0usize; ROOM.div_ceil(size_of::<usize>())];
        let mut token = HANDLE::default();
        let mut used = 0;
        let mut text = PWSTR::null();
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: valid out pointers, and the buffer's real size. The token is owned at once. On
        // success the buffer holds the structure, whose SID points into it. Windows allocates the
        // text, which is freed here, and the descriptor, which `drop` frees.
        unsafe {
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).map_err(&what)?;
            let token = own(token);
            GetTokenInformation(
                raw(&token),
                TokenUser,
                Some(user.as_mut_ptr().cast()),
                size_of_val(&user) as u32,
                &mut used,
            )
            .map_err(&what)?;
            let sid = (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid;
            ConvertSidToStringSidW(sid, &mut text).map_err(&what)?;
            let account = String::from_utf16_lossy(text.as_wide());
            LocalFree(Some(HLOCAL(text.0.cast())));
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                &HSTRING::from(format!("O:{account}D:P(A;;GA;;;{account})")),
                SDDL_REVISION_1,
                &mut descriptor,
                None,
            )
            .map_err(&what)?;
        }
        Ok(Self(descriptor))
    }
}

impl Drop for OnlyThisAccount {
    fn drop(&mut self) {
        // SAFETY: allocated in `new` and not used after this.
        unsafe { LocalFree(Some(HLOCAL(self.0.0))) };
    }
}

/// One end of a connected pipe. Waiting on it also ends when the other process does.
pub struct Pipe {
    handle: OwnedHandle,
    /// Set by Windows when the operation that was started is complete.
    done: OwnedHandle,
    other: Arc<OwnedHandle>,
}

impl Pipe {
    fn new(handle: OwnedHandle, other: Arc<OwnedHandle>) -> Outcome<Self> {
        // SAFETY: no name or attributes; the handle is owned at once.
        let done = unsafe {
            own(CreateEventW(None, true, false, None).map_err(explain("preparing a pipe"))?)
        };
        Ok(Self {
            handle,
            done,
            other,
        })
    }

    /// Waits for what `start` starts, and returns how many bytes it moved. It is cancelled if
    /// `limit` passes or the other process ends.
    ///
    /// # Safety
    /// `start` must start one operation on this pipe with the structure it is given, and the
    /// operation's buffer must stay valid until this returns. Only one may run at a time.
    unsafe fn wait_for(
        &self,
        limit: Option<Duration>,
        start: impl FnOnce(*mut OVERLAPPED) -> windows::core::Result<()>,
    ) -> windows::core::Result<u32> {
        let mut operation = OVERLAPPED {
            hEvent: raw(&self.done),
            ..Default::default()
        };
        let operation = &raw mut operation;
        if let Err(e) = start(operation)
            && e.code() != ERROR_IO_PENDING.to_hresult()
        {
            return Err(e);
        }
        let limit = limit.map_or(INFINITE, |limit| {
            limit.as_millis().min(u128::from(INFINITE - 1)) as u32
        });
        let mut moved = 0;
        // SAFETY: valid handles. The structure lives until the last call returns, which waits
        // until Windows is done with it.
        unsafe {
            let ends = [raw(&self.done), raw(&self.other)];
            if WaitForMultipleObjects(&ends, false, limit) != WAIT_OBJECT_0 {
                // Fails if it was completed just now, which is fine.
                let _ = CancelIoEx(raw(&self.handle), Some(operation));
            }
            GetOverlappedResult(raw(&self.handle), operation, &mut moved, true)?;
        }
        Ok(moved)
    }
}

/// Whether the other end is closed or its process has ended.
fn is_gone(error: &Error) -> bool {
    [ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_OPERATION_ABORTED]
        .iter()
        .any(|gone| error.code() == gone.to_hresult())
}

impl Read for Pipe {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        // SAFETY: the buffer is borrowed until this returns, and `&mut self` allows only one
        // operation.
        let result = unsafe {
            self.wait_for(None, |operation| {
                ReadFile(raw(&self.handle), Some(buffer), None, Some(operation))
            })
        };
        match result {
            Ok(count) => Ok(count as usize),
            Err(e) if is_gone(&e) => Ok(0),
            Err(e) => Err(e.into()),
        }
    }
}

impl Write for Pipe {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        // SAFETY: as for reading.
        let result = unsafe {
            self.wait_for(None, |operation| {
                WriteFile(raw(&self.handle), Some(buffer), None, Some(operation))
            })
        };
        match result {
            Ok(count) => Ok(count as usize),
            Err(e) if is_gone(&e) => Err(ErrorKind::BrokenPipe.into()),
            Err(e) => Err(e.into()),
        }
    }

    /// Nothing is held back here. Waiting for the reader instead would only cost time.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
