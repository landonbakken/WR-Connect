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

    let mut text: Vec<u16> = "Keeps WR-Connect running and up to date.\0"
        .encode_utf16()
        .collect();
    change(
        &service,
        SERVICE_CONFIG_DESCRIPTION,
        &SERVICE_DESCRIPTIONW {
            lpDescription: PWSTR(text.as_mut_ptr()),
        },
    )?;
    // At boot, not some minutes after it.
    change(
        &service,
        SERVICE_CONFIG_DELAYED_AUTO_START_INFO,
        &SERVICE_DELAYED_AUTO_START_INFO {
            fDelayedAutostart: false.into(),
        },
    )?;

    // The last action repeats for every later failure, so it is restarted every time.
    let mut actions = [5, 10, 30].map(|seconds| SC_ACTION {
        Type: SC_ACTION_RESTART,
        Delay: seconds * 1000,
    });
    // Empty, not null, so that any message or command set earlier is removed.
    let mut empty = [0u16];
    change(
        &service,
        SERVICE_CONFIG_FAILURE_ACTIONS,
        &SERVICE_FAILURE_ACTIONSW {
            dwResetPeriod: 24 * 60 * 60,
            lpRebootMsg: PWSTR(empty.as_mut_ptr()),
            lpCommand: PWSTR(empty.as_mut_ptr()),
            cActions: actions.len() as u32,
            lpsaActions: actions.as_mut_ptr(),
        },
    )?;
    // Also restart it if it stops itself and reports an error, not only if it crashes.
    change(
        &service,
        SERVICE_CONFIG_FAILURE_ACTIONS_FLAG,
        &SERVICE_FAILURE_ACTIONS_FLAG {
            fFailureActionsOnNonCrashFailures: true.into(),
        },
    )
}

/// `value` must be the structure that `level` asks for.
fn change<T>(service: &Handle, level: SERVICE_CONFIG, value: &T) -> Outcome<()> {
    // SAFETY: every caller passes the structure for its level, and what it points to lives
    // until the call returns.
    unsafe { ChangeServiceConfig2W(service.0, level, Some(value as *const T as *const _)) }
        .map_err(explain("setting up the service"))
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
