//! The temporary Windows service: keeps one agent running in the session on the monitor, and
//! switches itself off after the safety limit.

use super::agent::EXIT_HUNG;
use super::store::{self, Run};
use super::{Explain, Handle, Outcome, security, session, unix_time, wide};
use crate::cli::{Previous, agent_args};
use crate::limits;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{ERROR_CALL_NOT_IMPLEMENTED, HANDLE, NO_ERROR, WAIT_OBJECT_0};
use windows::Win32::Security::{
    DuplicateTokenEx, SecurityIdentification, SetTokenInformation, TOKEN_ACCESS_MASK,
    TOKEN_ADJUST_DEFAULT, TOKEN_ADJUST_SESSIONID, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE,
    TOKEN_QUERY, TokenPrimary, TokenSessionId,
};
use windows::Win32::System::RemoteDesktop::WTSGetActiveConsoleSessionId;
use windows::Win32::System::Services::*;
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, CreateProcessAsUserW, GetCurrentProcess, GetCurrentProcessId,
    GetExitCodeProcess, OpenProcessToken, PROCESS_INFORMATION, STARTUPINFOW, TerminateProcess,
    WaitForSingleObject,
};
use windows::core::{HSTRING, PCWSTR, PWSTR};

static STOP: AtomicBool = AtomicBool::new(false);
const NO_SESSION: u32 = u32::MAX;
const MAX_BACKOFF: Duration = Duration::from_secs(30);

/// Hands this process to Windows' service manager. Returns when the service has stopped.
pub fn run() -> Outcome<()> {
    let mut name: Vec<u16> = crate::service_name().encode_utf16().chain([0]).collect();
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: PWSTR(name.as_mut_ptr()),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW::default(),
    ];
    // SAFETY: the table ends with an empty entry and outlives the call.
    unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) }
        .map_err(|_| "\"service\" is started by Windows, not by hand.".to_string())
}

unsafe extern "system" fn on_control(
    control: u32,
    _: u32,
    _: *mut core::ffi::c_void,
    _: *mut core::ffi::c_void,
) -> u32 {
    match control {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            STOP.store(true, Ordering::SeqCst);
            NO_ERROR.0
        }
        SERVICE_CONTROL_INTERROGATE => NO_ERROR.0,
        _ => ERROR_CALL_NOT_IMPLEMENTED.0,
    }
}

unsafe extern "system" fn service_main(_: u32, _: *mut PWSTR) {
    // SAFETY: the handler is a plain function that lives as long as the process.
    let Ok(status) = (unsafe {
        RegisterServiceCtrlHandlerExW(
            &HSTRING::from(crate::service_name()),
            Some(on_control),
            None,
        )
    }) else {
        return;
    };
    let report = |state, code| {
        let accepted = if state == SERVICE_RUNNING {
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN
        } else {
            0
        };
        let info = SERVICE_STATUS {
            dwServiceType: SERVICE_WIN32_OWN_PROCESS,
            dwCurrentState: state,
            dwControlsAccepted: accepted,
            dwWin32ExitCode: code,
            ..Default::default()
        };
        // SAFETY: valid status handle and structure. There is nobody to tell if this fails.
        let _ = unsafe { SetServiceStatus(status, &info) };
    };
    report(SERVICE_RUNNING, 0);
    let result = std::panic::catch_unwind(supervise)
        .unwrap_or_else(|_| Err("internal error in the service".into()));
    if let Err(why) = &result {
        if let Ok(run) = Run::current() {
            run.log("service", &format!("stopped: {why}"));
        }
        // Without a readable state file the safety limit cannot be checked, so do not come back.
        let _ = disable();
    }
    report(SERVICE_STOPPED, u32::from(result.is_err()));
}

/// Makes sure Windows never starts this service again.
fn disable() -> Outcome<()> {
    let service = Service::open(SERVICE_CHANGE_CONFIG)?;
    // SAFETY: only the start type changes; everything else is left as it is.
    unsafe {
        ChangeServiceConfigW(
            service.0,
            ENUM_SERVICE_TYPE(SERVICE_NO_CHANGE),
            SERVICE_DISABLED,
            SERVICE_ERROR(SERVICE_NO_CHANGE),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
    }
    .explain("switching the service off")
}

fn supervise() -> Outcome<()> {
    if !security::is_system()? {
        return Err("the service is not running as SYSTEM".into());
    }
    let started = Instant::now();
    let mut state = store::load_state()?;
    state.starts = state.starts.saturating_add(1);
    store::save_state(&state)?;
    let run = Run::current()?;
    let log = |text: &str| run.log("service", text);
    log(&format!("started, start number {}", state.starts));
    let exe = std::env::current_exe().explain("finding this program")?;

    let mut anyone_yet = false;
    let mut previous = Previous::Stopped;
    let mut agent: Option<Agent> = None;
    let mut wait_until = Instant::now();
    let mut backoff = Duration::from_secs(1);
    while !STOP.load(Ordering::SeqCst) {
        if let Some(why) = limits::expired(&state, unix_time(), started.elapsed().as_secs()) {
            log(&format!("switching off for good: {why}"));
            if let Some(agent) = agent.take() {
                agent.stop();
            }
            return disable();
        }
        anyone_yet |= session::anyone_signed_in();
        // SAFETY: no arguments.
        let console = unsafe { WTSGetActiveConsoleSessionId() };

        if let Some(running) = agent.take() {
            if let Some(code) = running.exit_code() {
                log(&format!("the agent ended with code {code}"));
                previous = match code {
                    EXIT_HUNG => Previous::Hung,
                    0 => Previous::Stopped,
                    _ => Previous::Crashed,
                };
                backoff = if running.started.elapsed() > Duration::from_secs(60) {
                    Duration::from_secs(1)
                } else {
                    (backoff * 2).min(MAX_BACKOFF)
                };
                wait_until = Instant::now() + backoff;
            } else if running.session != console {
                log(&format!("the monitor moved to session {console}"));
                running.stop();
                previous = Previous::Stopped;
            } else {
                agent = Some(running);
            }
        }
        if agent.is_none() && console != NO_SESSION && Instant::now() >= wait_until {
            match Agent::start(&exe, console, !anyone_yet, previous) {
                Ok(new) => {
                    log(&format!("agent started in session {console}"));
                    agent = Some(new);
                }
                Err(why) => {
                    log(&why);
                    backoff = (backoff * 2).min(MAX_BACKOFF);
                    wait_until = Instant::now() + backoff;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    if let Some(agent) = agent {
        agent.stop();
    }
    log("stopped");
    Ok(())
}

struct Agent {
    process: Handle,
    session: u32,
    started: Instant,
}

impl Agent {
    /// Starts this same .exe as SYSTEM, but in the session that is on the monitor.
    fn start(exe: &Path, session: u32, fresh_boot: bool, previous: Previous) -> Outcome<Self> {
        // SAFETY: handles are owned by guards; strings and structures outlive the calls.
        unsafe {
            let mut own = HANDLE::default();
            OpenProcessToken(GetCurrentProcess(), TOKEN_DUPLICATE | TOKEN_QUERY, &mut own)
                .explain("opening the service's own rights")?;
            let own = Handle(own);
            let access: TOKEN_ACCESS_MASK = TOKEN_ASSIGN_PRIMARY
                | TOKEN_DUPLICATE
                | TOKEN_QUERY
                | TOKEN_ADJUST_DEFAULT
                | TOKEN_ADJUST_SESSIONID;
            let mut token = HANDLE::default();
            DuplicateTokenEx(
                own.0,
                access,
                None,
                SecurityIdentification,
                TokenPrimary,
                &mut token,
            )
            .explain("copying the service's rights")?;
            let token = Handle(token);
            SetTokenInformation(
                token.0,
                TokenSessionId,
                &session as *const u32 as *const _,
                size_of::<u32>() as u32,
            )
            .explain("moving the rights to the session on the monitor")?;

            let arguments = agent_args(GetCurrentProcessId(), fresh_boot, previous);
            let mut line: Vec<u16> = format!("\"{}\" {arguments}", exe.display())
                .encode_utf16()
                .chain([0])
                .collect();
            let mut desktop: Vec<u16> = "winsta0\\default\0".encode_utf16().collect();
            let startup = STARTUPINFOW {
                cb: size_of::<STARTUPINFOW>() as u32,
                lpDesktop: PWSTR(desktop.as_mut_ptr()),
                ..Default::default()
            };
            let mut info = PROCESS_INFORMATION::default();
            CreateProcessAsUserW(
                Some(token.0),
                &wide(exe),
                Some(PWSTR(line.as_mut_ptr())),
                None,
                None,
                false,
                CREATE_NO_WINDOW,
                None,
                None,
                &startup,
                &mut info,
            )
            .explain("starting the agent")?;
            drop(Handle(info.hThread));
            Ok(Self {
                process: Handle(info.hProcess),
                session,
                started: Instant::now(),
            })
        }
    }

    fn exit_code(&self) -> Option<u32> {
        let mut code = 0;
        // SAFETY: the handle is owned by this struct.
        unsafe {
            if WaitForSingleObject(self.process.0, 0) != WAIT_OBJECT_0 {
                return None;
            }
            let _ = GetExitCodeProcess(self.process.0, &mut code);
        }
        Some(code)
    }

    fn stop(self) {
        // SAFETY: the handle is owned by this struct. It fails only if already ended.
        unsafe {
            let _ = TerminateProcess(self.process.0, 0);
            WaitForSingleObject(self.process.0, 5000);
        }
    }
}

/// An open connection to this program's entry in the service manager.
pub struct Service(pub SC_HANDLE);

struct Manager(SC_HANDLE);

impl Drop for Manager {
    fn drop(&mut self) {
        // SAFETY: this guard owns the handle.
        let _ = unsafe { CloseServiceHandle(self.0) };
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        // SAFETY: this guard owns the handle.
        let _ = unsafe { CloseServiceHandle(self.0) };
    }
}

fn manager(access: u32) -> Outcome<Manager> {
    // SAFETY: plain values; the guard owns the handle.
    unsafe { OpenSCManagerW(None, None, access) }
        .explain("opening the Windows service manager")
        .map(Manager)
}

impl Service {
    pub fn open(access: u32) -> Outcome<Self> {
        let manager = manager(SC_MANAGER_CONNECT)?;
        // SAFETY: the name outlives the call; the guard owns the handle.
        unsafe { OpenServiceW(manager.0, &HSTRING::from(crate::service_name()), access) }
            .explain("opening the service")
            .map(Self)
    }

    /// `false` only when Windows says the service does not exist.
    pub fn exists() -> Outcome<bool> {
        use windows::Win32::Foundation::ERROR_SERVICE_DOES_NOT_EXIST;
        let manager = manager(SC_MANAGER_CONNECT)?;
        let name = HSTRING::from(crate::service_name());
        // SAFETY: as in `open`.
        match unsafe { OpenServiceW(manager.0, &name, SERVICE_QUERY_STATUS) } {
            Ok(handle) => {
                drop(Self(handle));
                Ok(true)
            }
            Err(e) if e.code() == ERROR_SERVICE_DOES_NOT_EXIST.to_hresult() => Ok(false),
            Err(e) => Err(e).explain("looking for the service"),
        }
    }

    /// Creates the service to start by itself with Windows, as SYSTEM.
    pub fn create(exe: &Path) -> Outcome<Self> {
        let manager = manager(SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE)?;
        let line = HSTRING::from(format!("\"{}\" service", exe.display()));
        // SAFETY: strings outlive the call; no account name means LocalSystem.
        let service = unsafe {
            CreateServiceW(
                manager.0,
                &HSTRING::from(crate::service_name()),
                &HSTRING::from(crate::proof_name()),
                SERVICE_ALL_ACCESS,
                SERVICE_WIN32_OWN_PROCESS,
                SERVICE_AUTO_START,
                SERVICE_ERROR_NORMAL,
                &line,
                None,
                None,
                None,
                None,
                None,
            )
        }
        .explain("creating the service")
        .map(Self)?;
        let mut text: Vec<u16> = format!(
            "Temporary test of the UAC, lock and login screens. Switches itself off after {} hours.\0",
            limits::MAX_HOURS
        )
        .encode_utf16()
        .collect();
        let description = SERVICE_DESCRIPTIONW {
            lpDescription: PWSTR(text.as_mut_ptr()),
        };
        // SAFETY: the structure outlives the call. The description is only a courtesy.
        let _ = unsafe {
            ChangeServiceConfig2W(
                service.0,
                SERVICE_CONFIG_DESCRIPTION,
                Some(&description as *const _ as *const _),
            )
        };
        Ok(service)
    }

    pub fn start(&self) -> Outcome<()> {
        // SAFETY: valid handle, no arguments.
        unsafe { StartServiceW(self.0, None::<&[PCWSTR]>) }.explain("starting the service")?;
        self.wait_for(SERVICE_RUNNING, "start")
    }

    pub fn state(&self) -> Outcome<SERVICE_STATUS_CURRENT_STATE> {
        let mut status = SERVICE_STATUS::default();
        // SAFETY: valid handle and out pointer.
        unsafe { QueryServiceStatus(self.0, &mut status) }.explain("asking about the service")?;
        Ok(status.dwCurrentState)
    }

    pub fn stop(&self) -> Outcome<()> {
        if self.state()? != SERVICE_STOPPED {
            let mut status = SERVICE_STATUS::default();
            // SAFETY: valid handle and out pointer.
            unsafe { ControlService(self.0, SERVICE_CONTROL_STOP, &mut status) }
                .explain("stopping the service")?;
        }
        self.wait_for(SERVICE_STOPPED, "stop")
    }

    fn wait_for(&self, wanted: SERVICE_STATUS_CURRENT_STATE, verb: &str) -> Outcome<()> {
        for _ in 0..100 {
            if self.state()? == wanted {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        Err(format!("the service did not {verb} within 20 seconds"))
    }

    pub fn delete(self) -> Outcome<()> {
        // SAFETY: valid handle.
        unsafe { DeleteService(self.0) }.explain("removing the service")
    }

    /// True if Windows will not start it again.
    pub fn is_disabled(&self) -> Outcome<bool> {
        // u64 keeps the buffer aligned. 8 KB is the documented maximum.
        let mut buffer = [0u64; 1024];
        let mut needed = 0;
        // SAFETY: the size passed is the size of the buffer; it is read only on success.
        unsafe {
            let config = buffer.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW;
            QueryServiceConfigW(
                self.0,
                Some(config),
                size_of_val(&buffer) as u32,
                &mut needed,
            )
            .explain("reading the service's settings")?;
            Ok((*config).dwStartType == SERVICE_DISABLED)
        }
    }
}
