//! The Windows service around the supervisor.
//!
//! **Failing:** Windows restarts a service whose process ends without having said that it
//! stopped. It also can for one that stops with an error code, but a change to that setting is
//! documented to count only after the next start of Windows. So every failure, a panic on any
//! thread included, ends this process at once and says nothing. Its jobs close with it, which
//! ends the host and any download.
//!
//! **Restarting the PC:** with Fast Startup, which is normally on, *Shut down* saves the running
//! services to the disk and turning the PC on brings them back, so this service does not start
//! again. Only *Restart* starts it afresh.

use super::fetch::Helper;
use super::folders::{self, Places};
use super::world::{Stopper, Windows};
use crate::log::Log;
use crate::supervisor::Supervisor;
use crate::update;
use std::ffi::c_void;
use std::sync::mpsc::channel;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use windows::Win32::Foundation::{ERROR_CALL_NOT_IMPLEMENTED, NO_ERROR};
use windows::Win32::System::EventLog::{
    DeregisterEventSource, EVENTLOG_ERROR_TYPE, RegisterEventSourceW, ReportEventW,
};
use windows::Win32::System::Services::*;
use windows::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
use windows::core::{HSTRING, PCWSTR, PWSTR};
use wr_connect_update::layout::SERVICE_NAME;
use wr_connect_update::{Outcome, title};

/// Seconds before Windows restarts a keeper that failed once, twice, and every time after that.
/// The same as the installer's. The last is long, because every start of a keeper counts as a try of
/// the host, and the fourth one goes back a version.
const RESTART_DELAYS: [u32; 3] = [5, 5, 30];
/// How long stopping may take, told to Windows.
const STOP_HINT: Duration = Duration::from_secs(30);

static LOG: OnceLock<Log> = OnceLock::new();
static STOPPER: OnceLock<Stopper> = OnceLock::new();
/// The status handle, as a number because it is a pointer.
static STATUS: OnceLock<usize> = OnceLock::new();

/// Hands this process to the service manager. Returns true when the service has stopped, or
/// false if Windows did not start this program as a service.
pub fn run() -> bool {
    let mut name: Vec<u16> = SERVICE_NAME.encode_utf16().chain([0]).collect();
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: PWSTR(name.as_mut_ptr()),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW::default(),
    ];
    // SAFETY: the table ends with an empty entry, and it and the name outlive the call.
    unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) }.is_ok()
}

unsafe extern "system" fn service_main(_: u32, _: *mut PWSTR) {
    std::panic::set_hook(Box::new(|info| fail(&format!("Internal error: {info}"))));
    // SAFETY: the handler is a plain function that lives as long as the process.
    let status = unsafe {
        RegisterServiceCtrlHandlerExW(&HSTRING::from(SERVICE_NAME), Some(on_control), None)
    };
    match status {
        Ok(status) => {
            let _ = STATUS.set(status.0 as usize);
        }
        Err(e) => fail(&format!("Windows did not accept the service: {e}")),
    }
    repair_restarts_now();
    match prepare() {
        Ok(supervisor) => {
            // Said only now, because from here on a stop is heard. It takes a few
            // seconds at most.
            report(SERVICE_RUNNING);
            if let Err(why) = supervisor.run().1 {
                fail(&why);
            }
        }
        Err(why) => {
            // Time for the restart settings, or Windows might not start it again.
            std::thread::sleep(Duration::from_secs(2));
            fail(&why)
        }
    }
    report(SERVICE_STOPPED);
}

fn prepare() -> Outcome<Supervisor<Windows>> {
    let Places {
        layout,
        logs,
        notes,
    } = folders::places(folders::layout()?);
    let log = LOG.get_or_init(|| Log::new(&logs));
    log.write(&format!("{} started.", title("keeper")));
    for note in notes {
        log.write(&note);
    }
    let exe = std::env::current_exe().map_err(|e| format!("Could not find this program: {e}"))?;
    let fetch = Arc::new(Helper { exe });
    let world = Windows::new(layout.clone(), log.clone(), fetch, update::verified);
    let _ = STOPPER.set(world.stopper());
    Ok(Supervisor::new(world, layout))
}

unsafe extern "system" fn on_control(control: u32, _: u32, _: *mut c_void, _: *mut c_void) -> u32 {
    match control {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            report(SERVICE_STOP_PENDING);
            if let Some(stopper) = STOPPER.get() {
                stopper.stop();
            }
            NO_ERROR.0
        }
        SERVICE_CONTROL_INTERROGATE => NO_ERROR.0,
        _ => ERROR_CALL_NOT_IMPLEMENTED.0,
    }
}

fn report(state: SERVICE_STATUS_CURRENT_STATE) {
    let Some(status) = STATUS.get() else {
        return;
    };
    let info = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: if state == SERVICE_RUNNING {
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN
        } else {
            0
        },
        // Only a clean stop is ever reported.
        dwWin32ExitCode: NO_ERROR.0,
        dwWaitHint: if state == SERVICE_STOP_PENDING {
            STOP_HINT.as_millis() as u32
        } else {
            0
        },
        ..Default::default()
    };
    // SAFETY: the handle came from Windows and stays valid; the structure outlives the call.
    // There is nobody to tell if this fails.
    let _ = unsafe { SetServiceStatus(SERVICE_STATUS_HANDLE(*status as *mut c_void), &info) };
}

/// Ends the process so that Windows restarts it. Also the panic hook, so it must not panic.
fn fail(why: &str) -> ! {
    let text = format!("The keeper failed and will be restarted. {why}");
    if let Some(log) = LOG.get() {
        log.write(&text);
    }
    // The log may not be open yet, or not work. On a thread of its own, because the event log is
    // another service, and waiting for it must not prevent the restart.
    let (done, wait) = channel();
    let started = std::thread::Builder::new().spawn(move || {
        write_event(&text);
        let _ = done.send(());
    });
    if started.is_ok() {
        let _ = wait.recv_timeout(Duration::from_secs(2));
    }
    // SAFETY: ends this process at once, without running anything else in it.
    let _ = unsafe { TerminateProcess(GetCurrentProcess(), 1) };
    std::process::abort()
}

/// Adds an error to the Application log, which Event Viewer shows. The source is not registered,
/// so Event Viewer says that it has no description, and then shows this text.
fn write_event(text: &str) {
    let text = HSTRING::from(text);
    // SAFETY: the strings outlive the calls, and the handle is closed after its last use.
    unsafe {
        if let Ok(events) = RegisterEventSourceW(None, &HSTRING::from(SERVICE_NAME)) {
            let texts = [PCWSTR(text.as_ptr())];
            let _ = ReportEventW(
                events,
                EVENTLOG_ERROR_TYPE,
                0,
                1,
                None,
                0,
                Some(&texts),
                None,
            );
            let _ = DeregisterEventSource(events);
        }
    }
}

/// The installer turns restarts off while it works, and a power cut then would leave them off.
/// So they are turned on again at every start, and at no other time.
///
/// This can happen while the installer waits to stop the service again, and then does no harm:
/// Windows restarts only after a failure, and stopping when asked is not one. On a thread of its
/// own, because the service manager may answer only once the service has finished starting.
fn repair_restarts_now() {
    let started = std::thread::Builder::new().spawn(|| {
        if let Err(e) = repair_restarts() {
            // The log is opened meanwhile.
            std::thread::sleep(Duration::from_secs(1));
            if let Some(log) = LOG.get() {
                log.write(&format!(
                    "Windows may not restart the keeper if it fails: {e}"
                ));
            }
        }
    });
    if let Err(e) = started {
        fail(&format!("A thread could not be started: {e}"));
    }
}

struct Service(SC_HANDLE);

impl Drop for Service {
    fn drop(&mut self) {
        // SAFETY: this guard owns the handle.
        let _ = unsafe { CloseServiceHandle(self.0) };
    }
}

/// Makes Windows restart this service after every failure, the same way as the installer.
fn repair_restarts() -> windows::core::Result<()> {
    let mut actions = RESTART_DELAYS.map(|seconds| SC_ACTION {
        Type: SC_ACTION_RESTART,
        Delay: seconds * 1000,
    });
    let restarts = SERVICE_FAILURE_ACTIONSW {
        dwResetPeriod: 24 * 60 * 60,
        cActions: actions.len() as u32,
        lpsaActions: actions.as_mut_ptr(),
        ..Default::default()
    };
    let on_errors = SERVICE_FAILURE_ACTIONS_FLAG {
        fFailureActionsOnNonCrashFailures: true.into(),
    };
    // SAFETY: each guard owns its handle. Each structure is the one its level takes, and it and
    // what it points to outlive the call. Restart actions need the right to start the service.
    unsafe {
        let manager = Service(OpenSCManagerW(None, None, SC_MANAGER_CONNECT)?);
        let service = Service(OpenServiceW(
            manager.0,
            &HSTRING::from(SERVICE_NAME),
            SERVICE_CHANGE_CONFIG | SERVICE_START,
        )?);
        ChangeServiceConfig2W(
            service.0,
            SERVICE_CONFIG_FAILURE_ACTIONS,
            Some(&restarts as *const _ as *const _),
        )?;
        ChangeServiceConfig2W(
            service.0,
            SERVICE_CONFIG_FAILURE_ACTIONS_FLAG,
            Some(&on_errors as *const _ as *const _),
        )
    }
}
