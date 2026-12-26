//! Starts and ends the network, agent and helper roles, and says which session is on the monitor
//! and whether somebody is signed in there.
//!
//! The network role and the user helper are each in a job of their own, so they never outlive main,
//! not even if they hang. A job cannot hold programs of two sessions, so the last two are not in the
//! job that the keeper has for main. The agent is in none: it has to end by itself when main does,
//! for which it waits for the end of [`LinkWords::main`].

use std::ffi::c_void;
use std::fs::File;
use std::os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, OwnedHandle};
use std::path::Path;
use std::time::Duration;
use windows::Win32::Foundation::{
    ERROR_CTX_WINSTATION_NOT_FOUND, ERROR_FILE_NOT_FOUND, ERROR_NO_TOKEN, HANDLE,
};
use windows::Win32::Security::{
    DuplicateTokenEx, GetTokenInformation, SecurityIdentification, SetTokenInformation,
    TOKEN_ADJUST_DEFAULT, TOKEN_ADJUST_SESSIONID, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE,
    TOKEN_ELEVATION_TYPE, TOKEN_QUERY, TokenElevationType, TokenElevationTypeFull, TokenPrimary,
    TokenSessionId,
};
use windows::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
use windows::Win32::System::JobObjects::JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
use windows::Win32::System::RemoteDesktop::{
    ProcessIdToSessionId, WTSGetActiveConsoleSessionId, WTSQueryUserToken,
};
use windows::Win32::System::Threading::{
    CREATE_BREAKAWAY_FROM_JOB, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW,
    DETACHED_PROCESS, GetCurrentProcess, GetProcessId, OpenProcess, OpenProcessToken,
    PROCESS_CREATION_FLAGS, PROCESS_INFORMATION, PROCESS_SYNCHRONIZE, STARTUPINFOW,
    TerminateProcess,
};
use windows::core::{HSTRING, PWSTR};
use wr_connect_update::Outcome;
use wr_connect_winproc::{
    Child, Inherited, Process, Start, explain, limited, local_service, own, pipe, raw, start,
};

/// The first word on the command line of each role.
pub const NETWORK: &str = "network";
pub const AGENT: &str = "agent";
pub const HELPER: &str = "user-helper";
/// The agent's last word when it must not touch the keyboard and mouse. Only [`Mode::Console`]
/// ever gives it.
pub const NO_INPUT: &str = "no-input";

/// What Windows gives as the session on the monitor while it switches between two.
const NO_SESSION: u32 = u32::MAX;
/// Longer than any name that main makes.
const MAX_PIPE_NAME: usize = 200;

/// How main itself was started, which decides the rights of the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// By the keeper, as SYSTEM.
    Installed,
    /// By a developer in a terminal. Every role has that person's rights. The client's keyboard and
    /// mouse input goes nowhere: with both on one PC, it would come back to the client for ever.
    Console,
    /// The same, but with input.
    ConsoleWithInput,
}

impl Mode {
    /// The session that the agent belongs in. `None` means wait: Windows is switching to another
    /// one. Cheap enough to ask many times a second.
    pub fn session(self) -> Option<u32> {
        let mut session = NO_SESSION;
        // SAFETY: a valid out pointer, which stays as it is if the call fails.
        unsafe {
            match self {
                Self::Installed => session = WTSGetActiveConsoleSessionId(),
                Self::Console | Self::ConsoleWithInput => {
                    let _ = ProcessIdToSessionId(std::process::id(), &mut session);
                }
            }
        }
        (session != NO_SESSION).then_some(session)
    }

    /// The session on the monitor if somebody is signed in there, also while it is locked. `None`
    /// is normal, for example at the login screen. Asks another process, so not for main's loop.
    pub fn signed_in(self) -> Outcome<Option<u32>> {
        let Some(session) = self.session() else {
            return Ok(None);
        };
        Ok(self.user(session)?.map(|_| session))
    }

    /// The rights that the user of this session has for ordinary programs. `None` if nobody is
    /// signed in there, or the session is gone.
    pub fn user(self, session: u32) -> Outcome<Option<OwnedHandle>> {
        if self != Self::Installed {
            return own_token().map(Some);
        }
        let mut token = HANDLE::default();
        // SAFETY: a valid out pointer; the handle is owned at once.
        let token = match unsafe { WTSQueryUserToken(session, &mut token) } {
            // SAFETY: as above.
            Ok(()) => unsafe { own(token) },
            Err(e)
                if [
                    ERROR_NO_TOKEN,
                    ERROR_FILE_NOT_FOUND,
                    ERROR_CTX_WINSTATION_NOT_FOUND,
                ]
                .iter()
                .any(|nobody| e.code() == nobody.to_hresult()) =>
            {
                return Ok(None);
            }
            Err(e) => return Err(explain("looking for the signed-in user")(e)),
        };
        // An administrator has two tokens, and Windows gives the one without the extra rights. Its
        // documentation does not promise that, and the other one must never get to the helper.
        let mut kind = TOKEN_ELEVATION_TYPE::default();
        let mut used = 0;
        // SAFETY: the buffer is exactly what this class returns.
        unsafe {
            GetTokenInformation(
                raw(&token),
                TokenElevationType,
                Some(&mut kind as *mut _ as *mut _),
                size_of_val(&kind) as u32,
                &mut used,
            )
        }
        .map_err(explain("checking the rights of the signed-in user"))?;
        if kind == TokenElevationTypeFull {
            return Err("Windows gave administrator rights for the user helper.".into());
        }
        Ok(Some(token))
    }
}

/// Starts the network role. Returns it with main's ends of its standard input and output. It
/// cannot start other programs, and it ends when the returned [`Child`] is dropped.
pub fn network(exe: &Path, mode: Mode) -> Outcome<(Child, File, File)> {
    let token = match mode {
        Mode::Installed => {
            let token =
                local_service().map_err(explain("signing in the low-privilege network account"))?;
            Some(limited(&token).map_err(explain("limiting the network account"))?)
        }
        Mode::Console | Mode::ConsoleWithInput => None,
    };
    let (their_input, our_input) = pipe(Inherited::Reader)?;
    let (our_output, their_output) = pipe(Inherited::Writer)?;
    let child = start(&Start {
        exe,
        arguments: NETWORK,
        token: token.as_ref(),
        input: Some(&their_input),
        output: &their_output,
        error: None,
        limits: JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
    })?;
    Ok((child, our_input.into(), our_output.into()))
}

/// What main tells the agent or the helper on its command line, which other programs may be able to
/// read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkWords {
    /// The name of both pipes, from `Waiting::name`.
    pub pipe: String,
    /// Process ID of main.
    pub main: u32,
}

impl LinkWords {
    /// The words after [`AGENT`] or [`HELPER`].
    pub fn parse(words: &[String]) -> Outcome<Self> {
        let [pipe, main] = words else {
            return Err("This part is started by the host, not by hand.".into());
        };
        let words = Self {
            pipe: pipe.clone(),
            main: main
                .parse()
                .map_err(|_| "The host gave a wrong process number.")?,
        };
        words.check()?;
        Ok(words)
    }

    /// Only a name that needs no quotes, so that every program splits the words the same way.
    fn check(&self) -> Outcome<()> {
        if (1..=MAX_PIPE_NAME).contains(&self.pipe.len())
            && self.pipe.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            Ok(())
        } else {
            Err("The name of the pipes has letters that are not allowed.".into())
        }
    }

    /// Main, for the agent to wait for. Open the pipes too before trusting it: if main has
    /// already ended, this fails or, rarely, finds a later program with the same number.
    pub fn open_main(&self) -> Outcome<Process> {
        // SAFETY: plain values; the handle is owned at once.
        let main = unsafe {
            own(OpenProcess(PROCESS_SYNCHRONIZE, false, self.main)
                .map_err(explain("finding the host that started this program"))?)
        };
        Ok(main.into())
    }
}

/// The running agent. Dropping it ends it, but nothing that it started.
pub struct Agent(Process);

impl Agent {
    /// Starts the agent in `session`, which is from [`Mode::session`], on the normal desktop.
    pub fn start(exe: &Path, mode: Mode, session: u32, words: &LinkWords) -> Outcome<Self> {
        words.check()?;
        let token = own_token()?;
        let mut flags = DETACHED_PROCESS | CREATE_UNICODE_ENVIRONMENT;
        if mode == Mode::Installed {
            // SAFETY: the value is the number this class takes.
            unsafe {
                SetTokenInformation(
                    raw(&token),
                    TokenSessionId,
                    &session as *const u32 as *const _,
                    size_of::<u32>() as u32,
                )
            }
            .map_err(explain("moving the agent to the session on the monitor"))?;
            flags |= CREATE_BREAKAWAY_FROM_JOB;
        }
        let LinkWords { pipe, main } = words;
        let mut line = format!("\"{}\" {AGENT} {pipe} {main}", exe.display());
        if mode == Mode::Console {
            line += &format!(" {NO_INPUT}");
        }
        let (process, _) =
            create(exe, &line, &token, flags, None).map_err(explain("starting the agent"))?;
        Ok(Self(process.into()))
    }

    pub fn process(&self) -> &Process {
        &self.0
    }

    /// To check who opened the agent's pipes.
    pub fn id(&self) -> u32 {
        // SAFETY: the handle is owned by this struct.
        unsafe { GetProcessId(raw(&self.0)) }
    }

    /// Ends it and waits for it to be gone, but not for ever: a graphics driver can hold it.
    pub fn end(self) {
        self.terminate();
        self.0.wait(Some(Duration::from_secs(5)));
    }

    fn terminate(&self) {
        // SAFETY: the handle is owned by this struct. It fails only if the agent has ended.
        let _ = unsafe { TerminateProcess(raw(&self.0), 1) };
    }
}

impl AsHandle for Agent {
    fn as_handle(&self) -> BorrowedHandle<'_> {
        // SAFETY: the handle is owned by this struct, which is borrowed for as long.
        unsafe { BorrowedHandle::borrow_raw(self.0.as_raw_handle()) }
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        self.terminate();
    }
}

/// Starts the user helper on the normal desktop, with the rights, the session and the environment of
/// `user`, which is from [`Mode::user`]. It ends when the returned [`Child`] is dropped.
pub fn helper(exe: &Path, mode: Mode, user: &OwnedHandle, words: &LinkWords) -> Outcome<Child> {
    words.check()?;
    let mut flags = DETACHED_PROCESS | CREATE_UNICODE_ENVIRONMENT | CREATE_SUSPENDED;
    let mut environment = None;
    if mode == Mode::Installed {
        flags |= CREATE_BREAKAWAY_FROM_JOB;
        // Without it, the helper would get SYSTEM's.
        environment = Some(Environment::of(user)?);
    }
    let LinkWords { pipe, main } = words;
    let line = format!("\"{}\" {HELPER} {pipe} {main}", exe.display());
    let (process, thread) = create(exe, &line, user, flags, environment.as_ref())
        .map_err(explain("starting the user helper"))?;
    Child::from_suspended(process, thread)
}

/// The environment variables of a user.
struct Environment(*mut c_void);

impl Environment {
    fn of(user: &OwnedHandle) -> Outcome<Self> {
        let mut block = std::ptr::null_mut();
        // SAFETY: a valid out pointer and handle. `drop` frees the block.
        unsafe { CreateEnvironmentBlock(&mut block, Some(raw(user)), false) }
            .map_err(explain("reading the user's environment"))?;
        Ok(Self(block))
    }
}

impl Drop for Environment {
    fn drop(&mut self) {
        // SAFETY: made in `of` and not used after this.
        let _ = unsafe { DestroyEnvironmentBlock(self.0) };
    }
}

/// A copy of this program's own rights that a new process can get.
fn own_token() -> Outcome<OwnedHandle> {
    let (mut token, mut copy) = (HANDLE::default(), HANDLE::default());
    // SAFETY: valid out pointers; both handles are owned at once.
    unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_DUPLICATE | TOKEN_QUERY,
            &mut token,
        )
        .map_err(explain("reading the host's own rights"))?;
        let token = own(token);
        DuplicateTokenEx(
            raw(&token),
            TOKEN_ASSIGN_PRIMARY
                | TOKEN_DUPLICATE
                | TOKEN_QUERY
                | TOKEN_ADJUST_DEFAULT
                | TOKEN_ADJUST_SESSIONID,
            None,
            SecurityIdentification,
            TokenPrimary,
            &mut copy,
        )
        .map_err(explain("copying the host's own rights"))?;
        Ok(own(copy))
    }
}

/// Starts a program that gets no handles. Returns its process and its first thread. Without an
/// `environment` it gets this program's.
fn create(
    exe: &Path,
    line: &str,
    token: &OwnedHandle,
    flags: PROCESS_CREATION_FLAGS,
    environment: Option<&Environment>,
) -> windows::core::Result<(OwnedHandle, OwnedHandle)> {
    let mut line: Vec<u16> = line.encode_utf16().chain([0]).collect();
    let mut desktop: Vec<u16> = "winsta0\\default\0".encode_utf16().collect();
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        lpDesktop: PWSTR(desktop.as_mut_ptr()),
        ..Default::default()
    };
    let mut info = PROCESS_INFORMATION::default();
    // SAFETY: every string ends in zero. They, the structures and the environment outlive the call,
    // and the environment has the form that the flags say. Both new handles are owned at once.
    unsafe {
        CreateProcessAsUserW(
            Some(raw(token)),
            &HSTRING::from(exe.as_os_str()),
            Some(PWSTR(line.as_mut_ptr())),
            None,
            None,
            false,
            flags,
            environment.map(|block| block.0.cast_const()),
            None,
            &startup,
            &mut info,
        )?;
        Ok((own(info.hProcess), own(info.hThread)))
    }
}
