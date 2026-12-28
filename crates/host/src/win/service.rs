//! The keeper's Windows service, through the service manager.

use std::path::Path;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{
    ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SERVICE_MARKED_FOR_DELETE,
    ERROR_SERVICE_NOT_ACTIVE,
};
use windows::Win32::System::Services::*;
use windows::core::{HSTRING, PCWSTR, PWSTR, w};
use wr_connect_update::Outcome;
use wr_connect_update::layout::{KEEPER_SERVICE_ARGUMENT, SERVICE_NAME};

/// How long to wait for the service to stop or start. The keeper gives its host 10 seconds.
const WAIT: Duration = Duration::from_secs(30);
/// A service that is still running this long after starting did not fail at once.
const SETTLE: Duration = Duration::from_secs(5);
/// Seconds before Windows restarts a keeper that failed once, twice, and every time after that.
const RESTART_DELAYS: [u32; 3] = [5, 5, 5];
/// A restart that was already waiting has happened by now. Keepers up to 0.1.6 can wait 30 seconds
/// for one.
const RESTART_OVER: Duration = Duration::from_secs(35);

struct Handle(SC_HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: this guard owns the handle.
        let _ = unsafe { CloseServiceHandle(self.0) };
    }
}

fn explain(what: &str) -> impl Fn(windows::core::Error) -> String {
    move |e| {
        if e.code() == ERROR_SERVICE_MARKED_FOR_DELETE.to_hresult() {
            "Windows has not finished removing the old service. Close the Services window and \
             Task Manager, or restart the PC, then try again."
                .into()
        } else {
            format!("Failed while {what}: {e}")
        }
    }
}

fn manager(access: u32) -> Outcome<Handle> {
    // SAFETY: plain values; the guard owns the handle.
    unsafe { OpenSCManagerW(None, None, access) }
        .map(Handle)
        .map_err(explain("opening the Windows service manager"))
}

/// `None` if there is no such service.
fn open(name: &str, access: u32) -> Outcome<Option<Handle>> {
    let manager = manager(SC_MANAGER_CONNECT)?;
    // SAFETY: the name outlives the call; the guard owns the handle.
    match unsafe { OpenServiceW(manager.0, &HSTRING::from(name), access) } {
        Ok(handle) => Ok(Some(Handle(handle))),
        Err(e) if e.code() == ERROR_SERVICE_DOES_NOT_EXIST.to_hresult() => Ok(None),
        Err(e) => Err(explain("opening the service")(e)),
    }
}

pub fn exists(name: &str) -> Outcome<bool> {
    Ok(open(name, SERVICE_QUERY_STATUS)?.is_some())
}

fn state(service: &Handle) -> Outcome<SERVICE_STATUS_CURRENT_STATE> {
    let mut status = SERVICE_STATUS::default();
    // SAFETY: valid handle and out pointer.
    unsafe { QueryServiceStatus(service.0, &mut status) }
        .map_err(explain("asking about the service"))?;
    Ok(status.dwCurrentState)
}

/// A plain sentence about the service, for the status command. Needs no special rights.
pub fn describe() -> Outcome<String> {
    let Some(service) = open(SERVICE_NAME, SERVICE_QUERY_STATUS)? else {
        return Ok("The service is not installed.".into());
    };
    Ok(match state(&service)? {
        SERVICE_RUNNING => "The service is installed and running.",
        SERVICE_START_PENDING => "The service is installed and still starting.",
        SERVICE_STOPPED => "The service is installed but NOT running.",
        _ => "The service is installed, and changing state.",
    }
    .into())
}

/// Stops the service so that it stays stopped until [`restore_restarts`] or [`set_up`]. Does
/// nothing if there is no service.
///
/// Windows cannot cancel a restart that is already waiting (see `ChangeServiceConfig2W`) unless
/// the service is disabled, and a power cut would leave it disabled. So this turns off further
/// restarts, then lets a waiting one happen before it stops the service.
pub fn stop_for_changes() -> Outcome<()> {
    let access = SERVICE_QUERY_STATUS | SERVICE_CHANGE_CONFIG;
    let Some(service) = open(SERVICE_NAME, access)? else {
        return Ok(());
    };
    match set_restarts(&service, false) {
        // Already being removed, so its settings no longer matter.
        Err(e) if e.code() == ERROR_SERVICE_MARKED_FOR_DELETE.to_hresult() => {}
        result => {
            result.map_err(explain("turning off the service's restarts"))?;
            // Only a service that is not running can have a restart waiting.
            let end = Instant::now() + RESTART_OVER;
            while state(&service)? == SERVICE_STOPPED && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(250));
            }
        }
    }
    stop()
}

/// Makes Windows restart the service after a failure again.
pub fn restore_restarts() -> Outcome<()> {
    // Restart actions need the right to start the service.
    let access = SERVICE_CHANGE_CONFIG | SERVICE_START;
    let service = open(SERVICE_NAME, access)?.ok_or("The service is not installed.")?;
    set_restarts(&service, true).map_err(explain("turning the service's restarts back on"))
}

fn set_restarts(service: &Handle, on: bool) -> windows::core::Result<()> {
    // The last action repeats for every later failure, so it is restarted every time.
    let mut actions = RESTART_DELAYS.map(|seconds| SC_ACTION {
        Type: SC_ACTION_RESTART,
        Delay: seconds * 1000,
    });
    // Empty, not null, so that any message or command set earlier is removed.
    let mut empty = [0u16];
    change(
        service,
        SERVICE_CONFIG_FAILURE_ACTIONS,
        &SERVICE_FAILURE_ACTIONSW {
            dwResetPeriod: 24 * 60 * 60,
            lpRebootMsg: PWSTR(empty.as_mut_ptr()),
            lpCommand: PWSTR(empty.as_mut_ptr()),
            // None, with a list that is not null, deletes the actions.
            cActions: if on { actions.len() as u32 } else { 0 },
            lpsaActions: actions.as_mut_ptr(),
        },
    )
}

/// Does nothing if there is no service.
pub fn stop() -> Outcome<()> {
    let access = SERVICE_QUERY_STATUS | SERVICE_STOP;
    let Some(service) = open(SERVICE_NAME, access)? else {
        return Ok(());
    };
    let end = Instant::now() + WAIT;
    loop {
        let now = state(&service)?;
        if now == SERVICE_STOPPED {
            return Ok(());
        }
        let mut refused = None;
        if now != SERVICE_STOP_PENDING {
            let mut status = SERVICE_STATUS::default();
            // SAFETY: valid handle and out pointer.
            if let Err(e) = unsafe { ControlService(service.0, SERVICE_CONTROL_STOP, &mut status) }
                && e.code() != ERROR_SERVICE_NOT_ACTIVE.to_hresult()
            {
                // A service that is still starting refuses, so keep asking.
                refused = Some(explain("stopping the service")(e));
            }
        }
        if Instant::now() >= end {
            return Err(refused.unwrap_or_else(|| "The service did not stop.".into()));
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Starts the service and checks that it is still running a little later.
pub fn start() -> Outcome<()> {
    let access = SERVICE_QUERY_STATUS | SERVICE_START;
    let service = open(SERVICE_NAME, access)?.ok_or("The service is not installed.")?;
    // SAFETY: valid handle, no arguments.
    if let Err(e) = unsafe { StartServiceW(service.0, None::<&[PCWSTR]>) }
        && e.code() != ERROR_SERVICE_ALREADY_RUNNING.to_hresult()
    {
        return Err(explain("starting the service")(e));
    }
    let end = Instant::now() + WAIT;
    loop {
        match state(&service)? {
            SERVICE_RUNNING => break,
            SERVICE_STOPPED => return Err("It stopped as soon as it was started.".into()),
            _ if Instant::now() >= end => return Err("It did not finish starting.".into()),
            _ => std::thread::sleep(Duration::from_millis(250)),
        }
    }
    std::thread::sleep(SETTLE);
    if state(&service)? == SERVICE_RUNNING {
        Ok(())
    } else {
        Err("It started, then stopped.".into())
    }
}

/// Creates the service, or corrects the one that is there.
pub fn set_up(keeper: &Path) -> Outcome<()> {
    // Quoted, or Windows might run "C:\Program.exe".
    let line = HSTRING::from(format!(
        "\"{}\" {KEEPER_SERVICE_ARGUMENT}",
        keeper.display()
    ));
    let name = HSTRING::from(SERVICE_NAME);
    // Restart actions need the right to start the service.
    let service = match open(SERVICE_NAME, SERVICE_ALL_ACCESS)? {
        Some(service) => {
            // SAFETY: strings outlive the call. LocalSystem has an empty password.
            unsafe {
                ChangeServiceConfigW(
                    service.0,
                    SERVICE_WIN32_OWN_PROCESS,
                    SERVICE_AUTO_START,
                    SERVICE_ERROR_NORMAL,
                    &line,
                    None,
                    None,
                    None,
                    w!("LocalSystem"),
                    w!(""),
                    &name,
                )
            }
            .map_err(explain("correcting the service"))?;
            service
        }
        None => {
            let manager = manager(SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE)?;
            // SAFETY: strings outlive the call; no account name means LocalSystem.
            unsafe {
                CreateServiceW(
                    manager.0,
                    &name,
                    &name,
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
            .map(Handle)
            .map_err(explain("creating the service"))?
        }
    };

    let what = "setting up the service";
    let mut text: Vec<u16> = "Keeps WR-Connect running and up to date.\0"
        .encode_utf16()
        .collect();
    change(
        &service,
        SERVICE_CONFIG_DESCRIPTION,
        &SERVICE_DESCRIPTIONW {
            lpDescription: PWSTR(text.as_mut_ptr()),
        },
    )
    .map_err(explain(what))?;
    // At boot, not some minutes after it.
    change(
        &service,
        SERVICE_CONFIG_DELAYED_AUTO_START_INFO,
        &SERVICE_DELAYED_AUTO_START_INFO {
            fDelayedAutostart: false.into(),
        },
    )
    .map_err(explain(what))?;

    set_restarts(&service, true).map_err(explain(what))?;
    // Also restart it if it stops itself and reports an error, not only if it crashes.
    change(
        &service,
        SERVICE_CONFIG_FAILURE_ACTIONS_FLAG,
        &SERVICE_FAILURE_ACTIONS_FLAG {
            fFailureActionsOnNonCrashFailures: true.into(),
        },
    )
    .map_err(explain(what))
}

/// `value` must be the structure that `level` asks for.
fn change<T>(service: &Handle, level: SERVICE_CONFIG, value: &T) -> windows::core::Result<()> {
    // SAFETY: every caller passes the structure for its level, and what it points to lives
    // until the call returns.
    unsafe { ChangeServiceConfig2W(service.0, level, Some(value as *const T as *const _)) }
}

/// Deletes a stopped service and waits until Windows has really removed it.
pub fn delete() -> Outcome<()> {
    // The delete right, from the standard access rights.
    const DELETE: u32 = 0x0001_0000;
    let Some(service) = open(SERVICE_NAME, DELETE)? else {
        return Ok(());
    };
    // SAFETY: valid handle.
    if let Err(e) = unsafe { DeleteService(service.0) }
        && e.code() != ERROR_SERVICE_MARKED_FOR_DELETE.to_hresult()
    {
        return Err(explain("removing the service")(e));
    }
    drop(service);
    let end = Instant::now() + WAIT;
    while !matches!(exists(SERVICE_NAME), Ok(false)) {
        if Instant::now() >= end {
            return Err(
                "Windows has not finished removing the service. Close the Services window and \
                 Task Manager, or restart the PC, then uninstall again."
                    .into(),
            );
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Ok(())
}
